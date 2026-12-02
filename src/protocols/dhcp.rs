use crate::config::{AppConfig, NetBootMode};
use crate::net_utils::{bind_udp_socket, format_mac_bytes, parse_mac_bytes};
use crate::state::AppState;
use crate::supervisor::ServiceKind;
use anyhow::{anyhow, Result};
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{watch, Notify};

pub const DHCP_MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];

pub const DHCP_DISCOVER: u8 = 1;
pub const DHCP_OFFER: u8 = 2;
pub const DHCP_REQUEST: u8 = 3;
pub const DHCP_DECLINE: u8 = 4;
pub const DHCP_ACK: u8 = 5;
pub const DHCP_NAK: u8 = 6;
pub const DHCP_RELEASE: u8 = 7;
pub const DHCP_INFORM: u8 = 8;

/// How long an OFFERed address stays reserved for the client before it must REQUEST it.
pub const OFFER_HOLD_SECS: i64 = 60;

#[inline(always)]
fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DhcpLease {
    pub mac: String,
    pub ip: String,
    pub hostname: String,
    pub expires_at: DateTime<Utc>,
    pub is_static: bool,
    pub vendor_class: Option<String>,
    pub client_arch: Option<String>,
    pub last_seen: DateTime<Utc>,
}

/// Compact cache-friendly in-memory lease record (zero String formatting on hot path).
#[derive(Debug, Clone)]
struct FastLease {
    mac: [u8; 6],
    ip_u32: u32,
    hostname: String,
    expires_epoch: i64,
    is_static: bool,
    vendor_class: Option<String>,
    client_arch_code: Option<u16>,
    last_seen_epoch: i64,
}

impl FastLease {
    fn to_dto(&self) -> DhcpLease {
        DhcpLease {
            mac: format_mac_bytes(&self.mac),
            ip: Ipv4Addr::from(self.ip_u32).to_string(),
            hostname: self.hostname.clone(),
            expires_at: Utc
                .timestamp_opt(self.expires_epoch, 0)
                .single()
                .unwrap_or_else(Utc::now),
            is_static: self.is_static,
            vendor_class: self.vendor_class.clone(),
            client_arch: self.client_arch_code.map(|a| arch_label(Some(a))),
            last_seen: Utc
                .timestamp_opt(self.last_seen_epoch, 0)
                .single()
                .unwrap_or_else(Utc::now),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StaticReservationFast {
    pub ip: Ipv4Addr,
    pub hostname: String,
}

/// Immutable, pre-compiled DHCP configuration snapshot for zero-allocation sub-microsecond hot-path reads.
#[derive(Debug, Clone)]
pub struct FastDhcpSnapshot {
    pub server_ip: Ipv4Addr,
    pub server_ip_str: String,
    pub pool_start_u32: u32,
    pub pool_end_u32: u32,
    pub lease_time_secs: u32,
    pub pxe_enabled: bool,
    pub netboot_mode: NetBootMode,
    pub uefi_http_boot_enabled: bool,
    pub bios_bootfile: String,
    pub uefi_x64_bootfile: String,
    pub uefi_ia32_bootfile: String,
    pub uefi_arm64_bootfile: String,
    pub classic_bios_bootfile: String,
    pub classic_uefi_x64_bootfile: String,
    pub classic_uefi_ia32_bootfile: String,
    pub classic_uefi_arm64_bootfile: String,
    pub classic_pxelinux_configfile: String,
    pub classic_pxelinux_pathprefix: String,
    /// Pre-expanded Option 210 for `server_ip` (zero-alloc on Full DHCP hot path).
    pub classic_pxelinux_pathprefix_default: String,
    pub classic_pxelinux_reboottime: Option<u32>,
    pub http_base_url: String,
    /// True when the admin pinned `netboot.http_base_url`; otherwise the base follows the adapter
    /// the client talked to (multi-homed hosts).
    pub http_base_explicit: bool,
    pub http_port: u16,
    pub common_opts_with_lease: Vec<u8>,
    pub common_opts_no_lease: Vec<u8>,
    pub res_by_mac: HashMap<[u8; 6], StaticReservationFast>,
    pub reserved_ips: HashSet<u32>,
}

impl FastDhcpSnapshot {
    pub fn from_config(cfg: &AppConfig) -> Self {
        let server_ip: Ipv4Addr = cfg
            .dhcp
            .server_ip
            .parse()
            .or_else(|_| cfg.general.advertise_ip.parse())
            .unwrap_or(Ipv4Addr::LOCALHOST);
        let pool_start_u32 = cfg
            .dhcp
            .pool_start
            .parse::<Ipv4Addr>()
            .map(u32::from)
            .unwrap_or(0);
        let pool_end_u32 = cfg
            .dhcp
            .pool_end
            .parse::<Ipv4Addr>()
            .map(u32::from)
            .unwrap_or(0);

        let mut common_with_lease = Vec::with_capacity(96);
        let mut common_no_lease = Vec::with_capacity(64);

        let push_opt = |buf: &mut Vec<u8>, code: u8, val: &[u8]| {
            if val.len() <= 255 {
                buf.push(code);
                buf.push(val.len() as u8);
                buf.extend_from_slice(val);
            }
        };

        // Option 54: Server Identifier
        push_opt(&mut common_with_lease, 54, &server_ip.octets());
        push_opt(&mut common_no_lease, 54, &server_ip.octets());

        // Options 51, 58, 59: Lease, T1, T2
        push_opt(&mut common_with_lease, 51, &cfg.dhcp.lease_time_secs.to_be_bytes());
        push_opt(
            &mut common_with_lease,
            58,
            &(cfg.dhcp.lease_time_secs / 2).to_be_bytes(),
        );
        push_opt(
            &mut common_with_lease,
            59,
            &((cfg.dhcp.lease_time_secs * 7) / 8).to_be_bytes(),
        );

        // Option 1: Subnet Mask
        if let Ok(mask) = cfg.dhcp.subnet_mask.parse::<Ipv4Addr>() {
            push_opt(&mut common_with_lease, 1, &mask.octets());
            push_opt(&mut common_no_lease, 1, &mask.octets());
        }
        // Option 3: Router
        if let Ok(gw) = cfg.dhcp.router.parse::<Ipv4Addr>() {
            push_opt(&mut common_with_lease, 3, &gw.octets());
            push_opt(&mut common_no_lease, 3, &gw.octets());
        }
        // Option 6: DNS Servers
        let mut dns_bytes = Vec::new();
        for s in &cfg.dhcp.dns_servers {
            if let Ok(ip) = s.parse::<Ipv4Addr>() {
                dns_bytes.extend_from_slice(&ip.octets());
            }
        }
        if !dns_bytes.is_empty() {
            push_opt(&mut common_with_lease, 6, &dns_bytes);
            push_opt(&mut common_no_lease, 6, &dns_bytes);
        }
        // Option 15: Domain Name
        let dom = cfg.dhcp.domain_name.trim();
        if !dom.is_empty() {
            push_opt(&mut common_with_lease, 15, dom.as_bytes());
            push_opt(&mut common_no_lease, 15, dom.as_bytes());
        }

        let mut res_by_mac = HashMap::with_capacity(cfg.dhcp.reservations.len());
        let mut reserved_ips = HashSet::with_capacity(cfg.dhcp.reservations.len());
        for r in &cfg.dhcp.reservations {
            if let (Some(mac_b), Ok(ip)) = (parse_mac_bytes(&r.mac), r.ip.parse::<Ipv4Addr>()) {
                res_by_mac.insert(
                    mac_b,
                    StaticReservationFast {
                        ip,
                        hostname: r.hostname.clone(),
                    },
                );
                reserved_ips.insert(u32::from(ip));
            }
        }

        let http_base_url = cfg.effective_http_base_url();
        let http_base_explicit = !cfg.netboot.http_base_url.trim().is_empty();
        let server_ip_str = server_ip.to_string();
        let default_http_base = if http_base_explicit {
            http_base_url.clone()
        } else if cfg.http_files.port == 80 {
            format!("http://{}", server_ip)
        } else {
            format!("http://{}:{}", server_ip, cfg.http_files.port)
        };
        let classic_pxelinux_pathprefix_default = cfg
            .netboot
            .classic_pxelinux_pathprefix
            .trim()
            .replace("${server_ip}", &server_ip_str)
            .replace("${http_base}", &default_http_base);

        Self {
            server_ip,
            server_ip_str,
            pool_start_u32,
            pool_end_u32,
            lease_time_secs: cfg.dhcp.lease_time_secs,
            pxe_enabled: cfg.dhcp.pxe_enabled,
            netboot_mode: cfg.netboot.mode,
            uefi_http_boot_enabled: cfg.netboot.uefi_http_boot_enabled,
            bios_bootfile: cfg.netboot.bios_bootfile.clone(),
            uefi_x64_bootfile: cfg.netboot.uefi_x64_bootfile.clone(),
            uefi_ia32_bootfile: cfg.netboot.uefi_ia32_bootfile.clone(),
            uefi_arm64_bootfile: cfg.netboot.uefi_arm64_bootfile.clone(),
            classic_bios_bootfile: cfg.netboot.classic_bios_bootfile.clone(),
            classic_uefi_x64_bootfile: cfg.netboot.classic_uefi_x64_bootfile.clone(),
            classic_uefi_ia32_bootfile: cfg.netboot.classic_uefi_ia32_bootfile.clone(),
            classic_uefi_arm64_bootfile: cfg.netboot.classic_uefi_arm64_bootfile.clone(),
            classic_pxelinux_configfile: cfg.netboot.classic_pxelinux_configfile.clone(),
            classic_pxelinux_pathprefix: cfg.netboot.classic_pxelinux_pathprefix.clone(),
            classic_pxelinux_pathprefix_default,
            classic_pxelinux_reboottime: cfg.netboot.classic_pxelinux_reboottime,
            http_base_url,
            http_base_explicit,
            http_port: cfg.http_files.port,
            common_opts_with_lease: common_with_lease,
            common_opts_no_lease: common_no_lease,
            res_by_mac,
            reserved_ips,
        }
    }
}

struct LeaseTable {
    by_mac: HashMap<[u8; 6], FastLease>,
    ip_to_mac: HashMap<u32, [u8; 6]>,
    hostname_to_ip: HashMap<String, Ipv4Addr>,
    ip_to_hostname: HashMap<u32, String>,
    next_cursor: u32,
}

impl LeaseTable {
    fn new() -> Self {
        Self {
            by_mac: HashMap::with_capacity(1024),
            ip_to_mac: HashMap::with_capacity(1024),
            hostname_to_ip: HashMap::with_capacity(1024),
            ip_to_hostname: HashMap::with_capacity(1024),
            next_cursor: 0,
        }
    }

    fn insert_record(&mut self, rec: FastLease) {
        if let Some(prev) = self.by_mac.insert(rec.mac, rec.clone()) {
            if prev.ip_u32 != rec.ip_u32 {
                if self.ip_to_mac.get(&prev.ip_u32) == Some(&rec.mac) {
                    self.ip_to_mac.remove(&prev.ip_u32);
                }
                self.ip_to_hostname.remove(&prev.ip_u32);
            }
            if !prev.hostname.is_empty() && prev.hostname != rec.hostname {
                self.hostname_to_ip.remove(&prev.hostname.to_lowercase());
            }
        }
        self.ip_to_mac.insert(rec.ip_u32, rec.mac);
        if !rec.hostname.is_empty() {
            self.hostname_to_ip
                .insert(rec.hostname.to_lowercase(), Ipv4Addr::from(rec.ip_u32));
            self.ip_to_hostname.insert(rec.ip_u32, rec.hostname);
        }
    }

    fn remove_mac(&mut self, mac: [u8; 6]) -> bool {
        if let Some(prev) = self.by_mac.remove(&mac) {
            if self.ip_to_mac.get(&prev.ip_u32) == Some(&mac) {
                self.ip_to_mac.remove(&prev.ip_u32);
            }
            self.ip_to_hostname.remove(&prev.ip_u32);
            if !prev.hostname.is_empty() {
                self.hostname_to_ip.remove(&prev.hostname.to_lowercase());
            }
            true
        } else {
            false
        }
    }
}

/// High-concurrency O(1) lease store with debounced background disk persistence.
pub struct DhcpLeaseStore {
    file_path: PathBuf,
    table: StdRwLock<LeaseTable>,
    dirty: AtomicBool,
    persist_notify: Notify,
}

impl DhcpLeaseStore {
    pub fn load_or_new(file_path: PathBuf) -> Self {
        let mut table = LeaseTable::new();
        if file_path.exists() {
            if let Ok(s) = std::fs::read_to_string(&file_path) {
                if let Ok(list) = serde_json::from_str::<Vec<DhcpLease>>(&s) {
                    for l in list {
                        if let (Some(mac), Ok(ip)) = (parse_mac_bytes(&l.mac), l.ip.parse::<Ipv4Addr>()) {
                            table.insert_record(FastLease {
                                mac,
                                ip_u32: u32::from(ip),
                                hostname: l.hostname,
                                expires_epoch: l.expires_at.timestamp(),
                                is_static: l.is_static,
                                vendor_class: l.vendor_class,
                                client_arch_code: None,
                                last_seen_epoch: l.last_seen.timestamp(),
                            });
                        }
                    }
                }
            }
        }
        Self {
            file_path,
            table: StdRwLock::new(table),
            dirty: AtomicBool::new(false),
            persist_notify: Notify::new(),
        }
    }

    /// Spawns a single background debounced persister so disk I/O NEVER blocks DHCP packets.
    pub fn spawn_background_persister(store: Arc<Self>) {
        tokio::spawn(async move {
            loop {
                store.persist_notify.notified().await;
                // Coalesce bursts (e.g. 10,000 DHCP ACKs -> 1 single atomic disk write!)
                tokio::time::sleep(Duration::from_millis(1000)).await;
                if store.dirty.swap(false, Ordering::AcqRel) {
                    store.flush_to_disk_async().await;
                }
            }
        });
    }

    pub async fn flush_to_disk_async(&self) {
        // Copy raw records under a brief read lock, then format DTOs & write JSON off-thread
        // so flushing 10,000 leases never stalls live DHCP packet writers.
        let now = unix_now_secs();
        let raw_records: Vec<FastLease> = {
            let guard = self.table.read().unwrap();
            guard
                .by_mac
                .values()
                .filter(|l| l.is_static || l.expires_epoch > now)
                .cloned()
                .collect()
        };
        let path = self.file_path.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let snapshot: Vec<DhcpLease> = raw_records.iter().map(FastLease::to_dto).collect();
            if let Some(p) = path.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            if let Ok(json) = serde_json::to_string(&snapshot) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        })
        .await;
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
        self.persist_notify.notify_one();
    }

    fn snapshot_dtos(&self) -> Vec<DhcpLease> {
        let now = unix_now_secs();
        let guard = self.table.read().unwrap();
        guard
            .by_mac
            .values()
            .filter(|l| l.is_static || l.expires_epoch > now)
            .map(FastLease::to_dto)
            .collect()
    }

    pub async fn list(&self) -> Vec<DhcpLease> {
        let mut list = self.snapshot_dtos();
        list.sort_by_key(|l| l.ip.parse::<Ipv4Addr>().map(u32::from).unwrap_or(u32::MAX));
        list
    }

    /// Fast server-side search & pagination for handling 10,000+ leases effortlessly in the Web UI.
    pub fn search_paginated(&self, query: &str, offset: usize, limit: usize) -> (usize, Vec<DhcpLease>) {
        let now = unix_now_secs();
        let q = query.trim().to_lowercase();
        let guard = self.table.read().unwrap();
        let mut matched: Vec<&FastLease> = guard
            .by_mac
            .values()
            .filter(|l| l.is_static || l.expires_epoch > now)
            .filter(|l| {
                if q.is_empty() {
                    return true;
                }
                let ip_s = Ipv4Addr::from(l.ip_u32).to_string();
                let mac_s = format_mac_bytes(&l.mac);
                ip_s.contains(&q)
                    || mac_s.contains(&q)
                    || l.hostname.to_lowercase().contains(&q)
                    || l.vendor_class
                        .as_deref()
                        .map(|v| v.to_lowercase().contains(&q))
                        .unwrap_or(false)
            })
            .collect();
        matched.sort_by_key(|l| l.ip_u32);
        let total = matched.len();
        let items = matched
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(FastLease::to_dto)
            .collect();
        (total, items)
    }

    pub async fn active_count(&self) -> usize {
        self.active_count_fast()
    }

    #[inline]
    pub fn active_count_fast(&self) -> usize {
        let now = unix_now_secs();
        let guard = self.table.read().unwrap();
        guard
            .by_mac
            .values()
            .filter(|l| l.is_static || l.expires_epoch > now)
            .count()
    }

    pub async fn upsert(&self, lease: DhcpLease) {
        if let (Some(mac), Ok(ip)) = (parse_mac_bytes(&lease.mac), lease.ip.parse::<Ipv4Addr>()) {
            let mut guard = self.table.write().unwrap();
            guard.insert_record(FastLease {
                mac,
                ip_u32: u32::from(ip),
                hostname: lease.hostname,
                expires_epoch: lease.expires_at.timestamp(),
                is_static: lease.is_static,
                vendor_class: lease.vendor_class,
                client_arch_code: None,
                last_seen_epoch: lease.last_seen.timestamp(),
            });
            drop(guard);
            self.mark_dirty();
        }
    }

    #[inline]
    fn upsert_fast(
        &self,
        mac: [u8; 6],
        ip: Ipv4Addr,
        hostname: String,
        expires_epoch: i64,
        is_static: bool,
        vendor_class: Option<String>,
        client_arch_code: Option<u16>,
        now_secs: i64,
    ) {
        let mut guard = self.table.write().unwrap();
        guard.insert_record(FastLease {
            mac,
            ip_u32: u32::from(ip),
            hostname,
            expires_epoch,
            is_static,
            vendor_class,
            client_arch_code,
            last_seen_epoch: now_secs,
        });
        drop(guard);
        self.mark_dirty();
    }

    /// Single-lock allocate + tentative offer hold for `DHCP_DISCOVER`: avoids the double lock
    /// acquisition of `allocate_ip_fast` + `hold_offer` on every DISCOVER packet.
    #[inline]
    pub fn allocate_and_hold_offer_fast(
        &self,
        mac: [u8; 6],
        requested: Option<Ipv4Addr>,
        snap: &FastDhcpSnapshot,
        now_secs: i64,
        hold_secs: i64,
    ) -> Option<(Ipv4Addr, bool)> {
        if let Some(res) = snap.res_by_mac.get(&mac) {
            return Some((res.ip, true));
        }
        let start_u = snap.pool_start_u32;
        let end_u = snap.pool_end_u32;
        if start_u == 0 || start_u > end_u {
            return None;
        }

        // Fast read-only hit: MAC already owns a valid lease/offer long enough to cover hold_secs.
        {
            let guard = self.table.read().unwrap();
            if let Some(existing) = guard.by_mac.get(&mac) {
                let ip_u = existing.ip_u32;
                if ip_u >= start_u
                    && ip_u <= end_u
                    && !snap.reserved_ips.contains(&ip_u)
                    && existing.expires_epoch >= now_secs + hold_secs
                {
                    return Some((Ipv4Addr::from(ip_u), false));
                }
            }
        }

        // Single write lock for allocation + offer hold.
        let mut guard = self.table.write().unwrap();

        let chosen_u = if let Some(existing) = guard.by_mac.get(&mac) {
            let ip_u = existing.ip_u32;
            if ip_u >= start_u && ip_u <= end_u && !snap.reserved_ips.contains(&ip_u) {
                if existing.expires_epoch >= now_secs + hold_secs {
                    return Some((Ipv4Addr::from(ip_u), false));
                }
                Some(ip_u)
            } else {
                None
            }
        } else {
            None
        }
        .or_else(|| {
            let req = requested?;
            let req_u = u32::from(req);
            if req_u >= start_u && req_u <= end_u && !snap.reserved_ips.contains(&req_u) {
                let free = match guard.ip_to_mac.get(&req_u) {
                    None => true,
                    Some(owner_mac) => {
                        *owner_mac == mac
                            || guard
                                .by_mac
                                .get(owner_mac)
                                .map(|l| !l.is_static && l.expires_epoch <= now_secs)
                                .unwrap_or(true)
                    }
                };
                if free {
                    return Some(req_u);
                }
            }
            None
        })
        .or_else(|| {
            let pool_size = end_u - start_u + 1;
            let mut cur = if guard.next_cursor >= start_u && guard.next_cursor <= end_u {
                guard.next_cursor
            } else {
                start_u
            };
            for _ in 0..pool_size {
                let cand = cur;
                cur = if cur >= end_u { start_u } else { cur + 1 };
                if snap.reserved_ips.contains(&cand) {
                    continue;
                }
                let usable = match guard.ip_to_mac.get(&cand) {
                    None => true,
                    Some(owner_mac) => {
                        *owner_mac == mac
                            || guard
                                .by_mac
                                .get(owner_mac)
                                .map(|l| !l.is_static && l.expires_epoch <= now_secs)
                                .unwrap_or(true)
                    }
                };
                if usable {
                    guard.next_cursor = cur;
                    return Some(cand);
                }
            }
            None
        })?;

        let hostname = guard
            .by_mac
            .get(&mac)
            .filter(|l| l.ip_u32 == chosen_u)
            .map(|l| l.hostname.clone())
            .unwrap_or_default();
        guard.insert_record(FastLease {
            mac,
            ip_u32: chosen_u,
            hostname,
            expires_epoch: now_secs + hold_secs,
            is_static: false,
            vendor_class: None,
            client_arch_code: None,
            last_seen_epoch: now_secs,
        });
        Some((Ipv4Addr::from(chosen_u), false))
    }

    /// Tentatively reserves an offered IP for `hold_secs` (RFC 2131 §4.3.1 recommends remembering
    /// offers). During a PXE boot storm this keeps DISCOVER retransmits on the same IP and stops
    /// the rotating allocator from offering one address to two clients that REQUEST concurrently.
    /// Never shortens an existing, longer-lived lease for the same MAC.
    #[inline]
    pub fn hold_offer(&self, mac: [u8; 6], ip: Ipv4Addr, now_secs: i64, hold_secs: i64) {
        let ip_u = u32::from(ip);
        let mut guard = self.table.write().unwrap();
        if let Some(existing) = guard.by_mac.get(&mac) {
            if existing.ip_u32 == ip_u && existing.expires_epoch >= now_secs + hold_secs {
                return;
            }
        }
        let hostname = guard
            .by_mac
            .get(&mac)
            .filter(|l| l.ip_u32 == ip_u)
            .map(|l| l.hostname.clone())
            .unwrap_or_default();
        guard.insert_record(FastLease {
            mac,
            ip_u32: ip_u,
            hostname,
            expires_epoch: now_secs + hold_secs,
            is_static: false,
            vendor_class: None,
            client_arch_code: None,
            last_seen_epoch: now_secs,
        });
        // Offer holds are transient: intentionally not marked dirty / persisted to disk.
    }

    pub async fn remove_mac(&self, mac: &str) -> bool {
        if let Some(mac_b) = parse_mac_bytes(mac) {
            self.remove_mac_fast(mac_b)
        } else {
            false
        }
    }

    #[inline]
    pub fn remove_mac_fast(&self, mac: [u8; 6]) -> bool {
        let removed = self.table.write().unwrap().remove_mac(mac);
        if removed {
            self.mark_dirty();
        }
        removed
    }

    /// Amortized O(1) IP allocation using dual hash indices + rotating pool cursor.
    /// Safe and blazingly fast even with 65,000+ active clients.
    #[inline]
    pub fn allocate_ip_fast(
        &self,
        mac: [u8; 6],
        requested: Option<Ipv4Addr>,
        snap: &FastDhcpSnapshot,
        now_secs: i64,
    ) -> Option<(Ipv4Addr, bool)> {
        // 1. O(1) static reservation lookup
        if let Some(res) = snap.res_by_mac.get(&mac) {
            return Some((res.ip, true));
        }

        let start_u = snap.pool_start_u32;
        let end_u = snap.pool_end_u32;
        if start_u == 0 || start_u > end_u {
            return None;
        }

        // Fast read-lock path for existing leases and free requested IPs
        {
            let guard = self.table.read().unwrap();

            // 2. O(1) existing lease for same MAC
            if let Some(existing) = guard.by_mac.get(&mac) {
                let ip_u = existing.ip_u32;
                if ip_u >= start_u && ip_u <= end_u && !snap.reserved_ips.contains(&ip_u) {
                    return Some((Ipv4Addr::from(ip_u), false));
                }
            }

            // 3. O(1) honor client's requested IP if inside pool and free/expired
            if let Some(req) = requested {
                let req_u = u32::from(req);
                if req_u >= start_u && req_u <= end_u && !snap.reserved_ips.contains(&req_u) {
                    let free = match guard.ip_to_mac.get(&req_u) {
                        None => true,
                        Some(owner_mac) => {
                            *owner_mac == mac
                                || guard
                                    .by_mac
                                    .get(owner_mac)
                                    .map(|l| !l.is_static && l.expires_epoch <= now_secs)
                                    .unwrap_or(true)
                        }
                    };
                    if free {
                        return Some((req, false));
                    }
                }
            }
        }

        // 4. Amortized O(1) rotating cursor allocation across [start_u..=end_u]
        let mut guard = self.table.write().unwrap();
        let pool_size = end_u - start_u + 1;
        let mut cur = if guard.next_cursor >= start_u && guard.next_cursor <= end_u {
            guard.next_cursor
        } else {
            start_u
        };

        for _ in 0..pool_size {
            let cand = cur;
            cur = if cur >= end_u { start_u } else { cur + 1 };

            if snap.reserved_ips.contains(&cand) {
                continue;
            }
            let usable = match guard.ip_to_mac.get(&cand) {
                None => true,
                Some(owner_mac) => {
                    *owner_mac == mac
                        || guard
                            .by_mac
                            .get(owner_mac)
                            .map(|l| !l.is_static && l.expires_epoch <= now_secs)
                            .unwrap_or(true)
                }
            };
            if usable {
                guard.next_cursor = cur;
                return Some((Ipv4Addr::from(cand), false));
            }
        }

        None
    }

    pub async fn lookup_hostname(&self, qname_lower: &str, local_domain: &str) -> Option<Ipv4Addr> {
        let guard = self.table.read().unwrap();
        let lookup_key = if !local_domain.is_empty() {
            qname_lower
                .strip_suffix(&format!(".{}", local_domain))
                .unwrap_or(qname_lower)
        } else {
            qname_lower
        };
        if let Some(&ip) = guard.hostname_to_ip.get(lookup_key) {
            let ip_u = u32::from(ip);
            if let Some(mac) = guard.ip_to_mac.get(&ip_u) {
                if let Some(lease) = guard.by_mac.get(mac) {
                    if lease.is_static || lease.expires_epoch > unix_now_secs() {
                        return Some(ip);
                    }
                }
            }
        }
        None
    }

    pub async fn lookup_ip_hostname(&self, ip: Ipv4Addr) -> Option<String> {
        let guard = self.table.read().unwrap();
        let ip_u = u32::from(ip);
        if let Some(mac) = guard.ip_to_mac.get(&ip_u) {
            if let Some(lease) = guard.by_mac.get(mac) {
                if lease.is_static || lease.expires_epoch > unix_now_secs() {
                    return guard.ip_to_hostname.get(&ip_u).cloned();
                }
            }
        }
        None
    }
}

// ============================================================================
// Zero-Allocation Stack DHCPv4 Request Parser
// ============================================================================

struct FastDhcpRequest<'a> {
    htype: u8,
    hlen: u8,
    xid: [u8; 4],
    flags: [u8; 2],
    ciaddr: Ipv4Addr,
    giaddr: Ipv4Addr,
    chaddr: [u8; 16],
    mac: [u8; 6],
    msg_type: u8,
    requested_ip: Option<Ipv4Addr>,
    server_id: Option<Ipv4Addr>,
    hostname: &'a [u8],
    vendor_class: &'a [u8],
    user_class: &'a [u8],
    client_arch: Option<u16>,
    client_uuid: &'a [u8],
    has_ipxe_opt175: bool,
}

impl<'a> FastDhcpRequest<'a> {
    #[inline]
    fn parse(raw: &'a [u8]) -> Option<Self> {
        if raw.len() < 240 || raw[0] != 1 || raw[236..240] != DHCP_MAGIC_COOKIE {
            return None;
        }
        let mut xid = [0u8; 4];
        xid.copy_from_slice(&raw[4..8]);
        let mut flags = [0u8; 2];
        flags.copy_from_slice(&raw[10..12]);
        let ciaddr = Ipv4Addr::new(raw[12], raw[13], raw[14], raw[15]);
        let giaddr = Ipv4Addr::new(raw[24], raw[25], raw[26], raw[27]);
        let mut chaddr = [0u8; 16];
        chaddr.copy_from_slice(&raw[28..44]);
        let mac = [raw[28], raw[29], raw[30], raw[31], raw[32], raw[33]];

        let mut msg_type = 0u8;
        let mut requested_ip = None;
        let mut server_id = None;
        let mut hostname: &'a [u8] = &[];
        let mut vendor_class: &'a [u8] = &[];
        let mut user_class: &'a [u8] = &[];
        let mut client_arch = None;
        let mut client_uuid: &'a [u8] = &[];
        let mut has_ipxe_opt175 = false;

        let mut idx = 240;
        let len = raw.len();
        while idx < len {
            let code = raw[idx];
            idx += 1;
            if code == 0 {
                continue;
            }
            if code == 255 {
                break;
            }
            if idx >= len {
                break;
            }
            let olen = raw[idx] as usize;
            idx += 1;
            if idx + olen > len {
                break;
            }
            let val = &raw[idx..idx + olen];
            match code {
                53 if olen >= 1 => msg_type = val[0],
                50 if olen == 4 => requested_ip = Some(Ipv4Addr::new(val[0], val[1], val[2], val[3])),
                54 if olen == 4 => server_id = Some(Ipv4Addr::new(val[0], val[1], val[2], val[3])),
                12 => hostname = val,
                60 => vendor_class = val,
                77 => user_class = val,
                93 if olen >= 2 => client_arch = Some(u16::from_be_bytes([val[0], val[1]])),
                97 => client_uuid = val,
                175 => has_ipxe_opt175 = true,
                _ => {}
            }
            idx += olen;
        }

        if msg_type == 0 {
            return None;
        }

        Some(Self {
            htype: raw[1],
            hlen: raw[2],
            xid,
            flags,
            ciaddr,
            giaddr,
            chaddr,
            mac,
            msg_type,
            requested_ip,
            server_id,
            hostname,
            vendor_class,
            user_class,
            client_arch,
            client_uuid,
            has_ipxe_opt175,
        })
    }

    #[inline]
    fn is_ipxe(&self) -> bool {
        self.has_ipxe_opt175 || self.user_class.windows(4).any(|w| w == b"iPXE")
    }

    #[inline]
    fn is_uefi_http_boot(&self) -> bool {
        self.vendor_class.starts_with(b"HTTPClient")
    }

    #[inline]
    fn is_pxe_client(&self) -> bool {
        self.vendor_class.starts_with(b"PXEClient")
            || self.vendor_class.starts_with(b"HTTPClient")
            || self.client_arch.is_some()
            || self.is_ipxe()
    }

    #[inline]
    fn broadcast_flag(&self) -> bool {
        (self.flags[0] & 0x80) != 0
    }
}

// ============================================================================
// Public Inspection / Testable DhcpPacket Struct
// ============================================================================

#[derive(Debug, Clone)]
pub struct DhcpPacket {
    pub op: u8,
    pub htype: u8,
    pub hlen: u8,
    pub hops: u8,
    pub xid: u32,
    pub secs: u16,
    pub flags: u16,
    pub ciaddr: Ipv4Addr,
    pub yiaddr: Ipv4Addr,
    pub siaddr: Ipv4Addr,
    pub giaddr: Ipv4Addr,
    pub chaddr: [u8; 16],
    pub sname: [u8; 64],
    pub file: [u8; 128],
    pub options: HashMap<u8, Vec<u8>>,
}

impl DhcpPacket {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.len() < 240 {
            return Err(anyhow!("DHCP packet too short ({} bytes)", raw.len()));
        }
        if raw[236..240] != DHCP_MAGIC_COOKIE {
            return Err(anyhow!("Invalid DHCP magic cookie"));
        }
        let mut chaddr = [0u8; 16];
        chaddr.copy_from_slice(&raw[28..44]);
        let mut sname = [0u8; 64];
        sname.copy_from_slice(&raw[44..108]);
        let mut file = [0u8; 128];
        file.copy_from_slice(&raw[108..236]);

        let mut options = HashMap::new();
        let mut idx = 240;
        while idx < raw.len() {
            let code = raw[idx];
            idx += 1;
            if code == 0 {
                continue;
            }
            if code == 255 {
                break;
            }
            if idx >= raw.len() {
                break;
            }
            let len = raw[idx] as usize;
            idx += 1;
            if idx + len > raw.len() {
                break;
            }
            options.insert(code, raw[idx..idx + len].to_vec());
            idx += len;
        }

        Ok(Self {
            op: raw[0],
            htype: raw[1],
            hlen: raw[2],
            hops: raw[3],
            xid: u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]),
            secs: u16::from_be_bytes([raw[8], raw[9]]),
            flags: u16::from_be_bytes([raw[10], raw[11]]),
            ciaddr: Ipv4Addr::new(raw[12], raw[13], raw[14], raw[15]),
            yiaddr: Ipv4Addr::new(raw[16], raw[17], raw[18], raw[19]),
            siaddr: Ipv4Addr::new(raw[20], raw[21], raw[22], raw[23]),
            giaddr: Ipv4Addr::new(raw[24], raw[25], raw[26], raw[27]),
            chaddr,
            sname,
            file,
            options,
        })
    }

    pub fn serialize(&self, ordered_opts: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![0u8; 240];
        out[0] = self.op;
        out[1] = self.htype;
        out[2] = self.hlen;
        out[3] = self.hops;
        out[4..8].copy_from_slice(&self.xid.to_be_bytes());
        out[8..10].copy_from_slice(&self.secs.to_be_bytes());
        out[10..12].copy_from_slice(&self.flags.to_be_bytes());
        out[12..16].copy_from_slice(&self.ciaddr.octets());
        out[16..20].copy_from_slice(&self.yiaddr.octets());
        out[20..24].copy_from_slice(&self.siaddr.octets());
        out[24..28].copy_from_slice(&self.giaddr.octets());
        out[28..44].copy_from_slice(&self.chaddr);
        out[44..108].copy_from_slice(&self.sname);
        out[108..236].copy_from_slice(&self.file);
        out[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);

        for (code, val) in ordered_opts {
            if val.len() > 255 {
                continue;
            }
            out.push(*code);
            out.push(val.len() as u8);
            out.extend_from_slice(val);
        }
        out.push(255);
        if out.len() < 300 {
            out.resize(300, 0);
        }
        out
    }

    pub fn msg_type(&self) -> Option<u8> {
        self.options.get(&53).and_then(|v| v.first().copied())
    }
}

pub fn arch_label(arch: Option<u16>) -> String {
    match arch {
        Some(0x0000) => "BIOS x86".to_string(),
        Some(0x0006) => "UEFI IA32".to_string(),
        Some(0x0007) | Some(0x0009) => "UEFI x86_64".to_string(),
        Some(0x000B) => "UEFI ARM64".to_string(),
        Some(0x0010) => "UEFI x64 HTTPBoot".to_string(),
        Some(0x0013) => "UEFI ARM64 HTTPBoot".to_string(),
        Some(other) => format!("Arch 0x{:04x}", other),
        None => "Unknown".to_string(),
    }
}

#[inline]
fn write_stack_header(
    out: &mut [u8; 576],
    req: &FastDhcpRequest<'_>,
    ciaddr: Ipv4Addr,
    yiaddr: Ipv4Addr,
    siaddr: Ipv4Addr,
    bootfile: &[u8],
) -> usize {
    out[..240].fill(0);
    out[0] = 2; // BOOTREPLY
    out[1] = req.htype;
    out[2] = req.hlen;
    out[4..8].copy_from_slice(&req.xid);
    out[10..12].copy_from_slice(&req.flags);
    out[12..16].copy_from_slice(&ciaddr.octets());
    out[16..20].copy_from_slice(&yiaddr.octets());
    out[20..24].copy_from_slice(&siaddr.octets());
    out[24..28].copy_from_slice(&req.giaddr.octets());
    out[28..44].copy_from_slice(&req.chaddr);
    let flen = bootfile.len().min(127);
    if flen > 0 {
        out[108..108 + flen].copy_from_slice(&bootfile[..flen]);
    }
    out[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);
    240
}

#[inline(always)]
fn push_stack_opt(out: &mut [u8; 576], pos: &mut usize, code: u8, val: &[u8]) {
    let need = 2 + val.len();
    if val.len() <= 255 && *pos + need < 575 {
        out[*pos] = code;
        out[*pos + 1] = val.len() as u8;
        out[*pos + 2..*pos + need].copy_from_slice(val);
        *pos += need;
    }
}

#[inline(always)]
fn finish_stack_packet(out: &mut [u8; 576], mut pos: usize) -> usize {
    out[pos] = 255;
    pos += 1;
    if pos < 300 {
        out[pos..300].fill(0);
        pos = 300;
    }
    pos
}

/// HTTP base URL a client talking to `server_ip` should use: the admin-pinned one if set, otherwise
/// derived from the address the client is already talking to (the DHCP server / adapter IP itself).
fn http_base_for(snap: &FastDhcpSnapshot, server_ip: Ipv4Addr) -> String {
    if snap.http_base_explicit {
        snap.http_base_url.clone()
    } else if snap.http_port == 80 {
        format!("http://{}", server_ip)
    } else {
        format!("http://{}:{}", server_ip, snap.http_port)
    }
}

#[inline]
fn resolve_pxe_target_fast<'a>(
    snap: &'a FastDhcpSnapshot,
    req: &FastDhcpRequest<'_>,
    server_ip: Ipv4Addr,
) -> (Cow<'a, str>, Ipv4Addr, Option<&'static [u8]>) {
    // Classic TFTP / Custom PXE mode: advertise per-arch bootfiles directly over TFTP
    // (e.g. `lpxelinux.0`, `pxelinux.0`, `syslinux.efi`, `grubx64.efi`) and never hijack
    // iPXE-native VM ROMs (QEMU, VirtualBox, Proxmox) into `/netboot/boot.ipxe`.
    if snap.netboot_mode == NetBootMode::ClassicTftp {
        let classic_file = match req.client_arch {
            Some(0x0006) => snap.classic_uefi_ia32_bootfile.trim(),
            Some(0x000B) | Some(0x0013) => snap.classic_uefi_arm64_bootfile.trim(),
            Some(0x0007) | Some(0x0009) | Some(0x0010) => snap.classic_uefi_x64_bootfile.trim(),
            _ => snap.classic_bios_bootfile.trim(),
        };
        return (Cow::Borrowed(classic_file), server_ip, Some(b"PXEClient"));
    }

    if req.is_ipxe() {
        let mac = format_mac_bytes(&req.mac);
        let arch_code = req.client_arch.unwrap_or(0);
        let url = format!(
            "{}/netboot/boot.ipxe?mac={}&arch={}",
            http_base_for(snap, server_ip),
            mac,
            arch_code
        );
        return (Cow::Owned(url), server_ip, None);
    }

    let efi_file = match req.client_arch {
        Some(0x0006) => snap.uefi_ia32_bootfile.as_str(),
        Some(0x000B) | Some(0x0013) => snap.uefi_arm64_bootfile.as_str(),
        Some(0x0007) | Some(0x0009) | Some(0x0010) => snap.uefi_x64_bootfile.as_str(),
        _ => snap.bios_bootfile.as_str(),
    };

    if req.is_uefi_http_boot() && snap.uefi_http_boot_enabled {
        let url = format!(
            "{}/bootloaders/{}",
            http_base_for(snap, server_ip),
            efi_file.trim_start_matches('/')
        );
        return (Cow::Owned(url), server_ip, Some(b"HTTPClient"));
    }

    (Cow::Borrowed(efi_file), server_ip, Some(b"PXEClient"))
}

/// Emits RFC 5071 PXELINUX DHCP options (208 magic, 209 configfile, 210 pathprefix, 211 reboottime)
/// when running in `ClassicTftp` mode and at least one option is configured.
#[inline]
fn push_pxelinux_options(
    out_buf: &mut [u8; 576],
    pos: &mut usize,
    snap: &FastDhcpSnapshot,
    server_ip: Ipv4Addr,
) {
    if snap.netboot_mode != NetBootMode::ClassicTftp {
        return;
    }
    let cfg_file = snap.classic_pxelinux_configfile.trim();
    let path_prefix_raw = snap.classic_pxelinux_pathprefix.trim();
    let reboot_secs = snap.classic_pxelinux_reboottime.filter(|&s| s > 0);
    if cfg_file.is_empty() && path_prefix_raw.is_empty() && reboot_secs.is_none() {
        return;
    }
    // Option 208: PXELINUX magic (f1:00:74:7e) — required by RFC 5071 for 209-211 to take effect
    push_stack_opt(out_buf, pos, 208, &[0xF1, 0x00, 0x74, 0x7E]);
    if !cfg_file.is_empty() {
        push_stack_opt(out_buf, pos, 209, cfg_file.as_bytes());
    }
    if !path_prefix_raw.is_empty() {
        if server_ip == snap.server_ip {
            push_stack_opt(out_buf, pos, 210, snap.classic_pxelinux_pathprefix_default.as_bytes());
        } else {
            let expanded = path_prefix_raw
                .replace("${server_ip}", &server_ip.to_string())
                .replace("${http_base}", &http_base_for(snap, server_ip));
            push_stack_opt(out_buf, pos, 210, expanded.as_bytes());
        }
    }
    if let Some(secs) = reboot_secs {
        push_stack_opt(out_buf, pos, 211, &secs.to_be_bytes());
    }
}

/// ULTRAFAST zero-allocation wire-to-wire DHCPv4 + ProxyDHCP packet processor.
/// Writes the reply directly into `out_buf` and returns `(reply_len, reply_target)`.
#[inline]
///
/// `local_ip` is the address of the adapter the request arrived on (multi-adapter listening). In
/// ProxyDHCP mode it becomes the identity (next-server, server id, TFTP name, boot URL host) the
/// client is told to contact, so a VM on a host-only/NAT network is pointed at a reachable address.
pub fn process_dhcp_wire(
    state: &Arc<AppState>,
    raw: &[u8],
    peer: SocketAddr,
    proxy_only: bool,
    from_proxy_port: bool,
    local_ip: Option<Ipv4Addr>,
    out_buf: &mut [u8; 576],
) -> Option<(usize, SocketAddr)> {
    let req = FastDhcpRequest::parse(raw)?;
    state.counters.dhcp_packets.fetch_add(1, Ordering::Relaxed);

    let snap = state.get_dhcp_snapshot();

    // ProxyDHCP / PXE BINL path
    if proxy_only || from_proxy_port {
        if !snap.pxe_enabled || !req.is_pxe_client() {
            return None;
        }
        let identity_str;
        let (identity, identity_s): (Ipv4Addr, &str) = match local_ip {
            Some(ip) if ip != snap.server_ip => {
                identity_str = ip.to_string();
                (ip, identity_str.as_str())
            }
            _ => (snap.server_ip, snap.server_ip_str.as_str()),
        };
        let reply_type = match req.msg_type {
            DHCP_DISCOVER => DHCP_OFFER,
            DHCP_REQUEST => {
                // On UDP 67, broadcast DHCPREQUEST is normally meant for the LAN router handing out
                // the IP lease (Option 54 = router IP). Replying with a competing yiaddr=0.0.0.0 ACK
                // on port 67 slows down or confuses PXE ROMs; port 4011 (BINL) always answers REQUEST.
                if !from_proxy_port && req.server_id.is_some() && req.server_id != Some(identity) {
                    return None;
                }
                DHCP_ACK
            }
            _ => return None,
        };
        let (bootfile, siaddr, vendor_override) = resolve_pxe_target_fast(&snap, &req, identity);
        if bootfile.is_empty() {
            return None;
        }
        let mut pos = write_stack_header(
            out_buf,
            &req,
            req.ciaddr,
            Ipv4Addr::UNSPECIFIED,
            siaddr,
            bootfile.as_bytes(),
        );
        push_stack_opt(out_buf, &mut pos, 53, &[reply_type]);
        push_stack_opt(out_buf, &mut pos, 54, &identity.octets());
        if let Some(vc) = vendor_override {
            push_stack_opt(out_buf, &mut pos, 60, vc);
        }
        if !req.client_uuid.is_empty() {
            push_stack_opt(out_buf, &mut pos, 97, req.client_uuid);
        }
        push_stack_opt(out_buf, &mut pos, 66, identity_s.as_bytes());
        push_stack_opt(out_buf, &mut pos, 67, bootfile.as_bytes());
        if vendor_override == Some(b"PXEClient") {
            push_stack_opt(out_buf, &mut pos, 43, &[6, 1, 8, 255]);
        }
        push_pxelinux_options(out_buf, &mut pos, &snap, identity);

        let reply_len = finish_stack_packet(out_buf, pos);
        let target = if from_proxy_port {
            peer
        } else {
            determine_reply_dest_fast(&req, peer)
        };
        return Some((reply_len, target));
    }

    // Full DHCPv4 Server fast path
    let now_secs = unix_now_secs();
    match req.msg_type {
        DHCP_DISCOVER => {
            let (yiaddr, _is_static) = state
                .leases
                .allocate_and_hold_offer_fast(req.mac, req.requested_ip, &snap, now_secs, OFFER_HOLD_SECS)?;

            let is_pxe = snap.pxe_enabled && req.is_pxe_client();
            let (bootfile_opt, siaddr, vendor_override) = if is_pxe {
                let (bf, si, vo) = resolve_pxe_target_fast(&snap, &req, snap.server_ip);
                (Some(bf), si, vo)
            } else {
                (None, snap.server_ip, None)
            };

            let bf_bytes = bootfile_opt.as_deref().map(str::as_bytes).unwrap_or(&[]);
            let mut pos = write_stack_header(
                out_buf,
                &req,
                Ipv4Addr::UNSPECIFIED,
                yiaddr,
                siaddr,
                bf_bytes,
            );
            push_stack_opt(out_buf, &mut pos, 53, &[DHCP_OFFER]);

            // Single memcpy of all pre-serialized standard DHCP options (54, 51, 58, 59, 1, 3, 6, 15)!
            let clen = snap.common_opts_with_lease.len();
            if pos + clen < 575 {
                out_buf[pos..pos + clen].copy_from_slice(&snap.common_opts_with_lease);
                pos += clen;
            }

            if !bf_bytes.is_empty() {
                // Full DHCP must NOT emit Option 60 = "PXEClient" (doing so tells PXE ROMs to wait
                // 2-8s for PXE Boot Server Discovery / port 4011 BINL instead of booting directly
                // from siaddr + file + Option 66/67 like tftpd64/dnsmasq). Only UEFI HTTP Boot
                // requires Option 60 = "HTTPClient".
                if vendor_override == Some(b"HTTPClient") {
                    push_stack_opt(out_buf, &mut pos, 60, b"HTTPClient");
                }
                push_stack_opt(out_buf, &mut pos, 66, snap.server_ip_str.as_bytes());
                push_stack_opt(out_buf, &mut pos, 67, bf_bytes);
                if !req.client_uuid.is_empty() {
                    push_stack_opt(out_buf, &mut pos, 97, req.client_uuid);
                }
                push_pxelinux_options(out_buf, &mut pos, &snap, snap.server_ip);
            }

            let reply_len = finish_stack_packet(out_buf, pos);
            let target = determine_reply_dest_fast(&req, peer);
            Some((reply_len, target))
        }
        DHCP_REQUEST => {
            if let Some(target_sid) = req.server_id {
                if target_sid != snap.server_ip {
                    return None;
                }
            }
            let req_ip = req.requested_ip.or_else(|| {
                if !req.ciaddr.is_unspecified() {
                    Some(req.ciaddr)
                } else {
                    None
                }
            });

            let Some((yiaddr, is_static)) =
                state.leases.allocate_ip_fast(req.mac, req_ip, &snap, now_secs)
            else {
                let mut pos = write_stack_header(
                    out_buf,
                    &req,
                    Ipv4Addr::UNSPECIFIED,
                    Ipv4Addr::UNSPECIFIED,
                    Ipv4Addr::UNSPECIFIED,
                    &[],
                );
                push_stack_opt(out_buf, &mut pos, 53, &[DHCP_NAK]);
                push_stack_opt(out_buf, &mut pos, 54, &snap.server_ip.octets());
                return Some((finish_stack_packet(out_buf, pos), determine_reply_dest_fast(&req, peer)));
            };

            if let Some(wanted) = req_ip {
                if wanted != yiaddr {
                    let mut pos = write_stack_header(
                        out_buf,
                        &req,
                        Ipv4Addr::UNSPECIFIED,
                        Ipv4Addr::UNSPECIFIED,
                        Ipv4Addr::UNSPECIFIED,
                        &[],
                    );
                    push_stack_opt(out_buf, &mut pos, 53, &[DHCP_NAK]);
                    push_stack_opt(out_buf, &mut pos, 54, &snap.server_ip.octets());
                    return Some((finish_stack_packet(out_buf, pos), determine_reply_dest_fast(&req, peer)));
                }
            }

            let hostname = snap
                .res_by_mac
                .get(&req.mac)
                .filter(|r| !r.hostname.is_empty())
                .map(|r| r.hostname.clone())
                .unwrap_or_else(|| String::from_utf8_lossy(req.hostname).trim().to_string());
            let vendor_class = if req.vendor_class.is_empty() {
                None
            } else {
                Some(
                    String::from_utf8_lossy(req.vendor_class)
                        .trim_matches('\0')
                        .to_string(),
                )
            };

            state.leases.upsert_fast(
                req.mac,
                yiaddr,
                hostname.clone(),
                now_secs + snap.lease_time_secs as i64,
                is_static,
                vendor_class,
                req.client_arch,
                now_secs,
            );

            let is_pxe = snap.pxe_enabled && req.is_pxe_client();
            let (bootfile_opt, siaddr, vendor_override) = if is_pxe {
                let (bf, si, vo) = resolve_pxe_target_fast(&snap, &req, snap.server_ip);
                (Some(bf), si, vo)
            } else {
                (None, snap.server_ip, None)
            };

            let bf_bytes = bootfile_opt.as_deref().map(str::as_bytes).unwrap_or(&[]);
            let mut pos = write_stack_header(
                out_buf,
                &req,
                Ipv4Addr::UNSPECIFIED,
                yiaddr,
                siaddr,
                bf_bytes,
            );
            push_stack_opt(out_buf, &mut pos, 53, &[DHCP_ACK]);

            let clen = snap.common_opts_with_lease.len();
            if pos + clen < 575 {
                out_buf[pos..pos + clen].copy_from_slice(&snap.common_opts_with_lease);
                pos += clen;
            }

            if !bf_bytes.is_empty() {
                if vendor_override == Some(b"HTTPClient") {
                    push_stack_opt(out_buf, &mut pos, 60, b"HTTPClient");
                }
                push_stack_opt(out_buf, &mut pos, 66, snap.server_ip_str.as_bytes());
                push_stack_opt(out_buf, &mut pos, 67, bf_bytes);
                if !req.client_uuid.is_empty() {
                    push_stack_opt(out_buf, &mut pos, 97, req.client_uuid);
                }
                push_pxelinux_options(out_buf, &mut pos, &snap, snap.server_ip);
            }

            let reply_len = finish_stack_packet(out_buf, pos);
            let target = determine_reply_dest_fast(&req, peer);
            Some((reply_len, target))
        }
        DHCP_RELEASE | DHCP_DECLINE => {
            state.leases.remove_mac_fast(req.mac);
            None
        }
        DHCP_INFORM => {
            let mut pos = write_stack_header(
                out_buf,
                &req,
                req.ciaddr,
                Ipv4Addr::UNSPECIFIED,
                snap.server_ip,
                &[],
            );
            push_stack_opt(out_buf, &mut pos, 53, &[DHCP_ACK]);
            let clen = snap.common_opts_no_lease.len();
            if pos + clen < 575 {
                out_buf[pos..pos + clen].copy_from_slice(&snap.common_opts_no_lease);
                pos += clen;
            }
            Some((finish_stack_packet(out_buf, pos), determine_reply_dest_fast(&req, peer)))
        }
        _ => None,
    }
}

/// Convenience wrapper for tests / inspection callers that already hold a `DhcpPacket`.
pub async fn process_dhcp_packet(
    state: Arc<AppState>,
    req: &DhcpPacket,
    proxy_only: bool,
    from_proxy_port: bool,
) -> Option<Vec<u8>> {
    let opts: Vec<(u8, Vec<u8>)> = req.options.iter().map(|(&k, v)| (k, v.clone())).collect();
    let raw = req.serialize(&opts);
    let mut out = [0u8; 576];
    let peer = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 68));
    let (len, _) = process_dhcp_wire(&state, &raw, peer, proxy_only, from_proxy_port, None, &mut out)?;
    Some(out[..len].to_vec())
}

#[inline]
fn determine_reply_dest_fast(req: &FastDhcpRequest<'_>, peer: SocketAddr) -> SocketAddr {
    if !req.giaddr.is_unspecified() {
        SocketAddr::V4(SocketAddrV4::new(req.giaddr, 67))
    } else if peer.ip().is_loopback() {
        peer
    } else if !req.ciaddr.is_unspecified() && !req.broadcast_flag() {
        SocketAddr::V4(SocketAddrV4::new(req.ciaddr, 68))
    } else {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, 68))
    }
}

pub async fn run_dhcp_server(
    state: Arc<AppState>,
    proxy_only: bool,
    shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let cfg = state.config.read().await.dhcp.clone();
    run_dhcp_on_ports(state, proxy_only, 67, cfg.proxy_port, shutdown).await
}

/// One DHCP/ProxyDHCP listening endpoint: the address the sockets bind to, plus the adapter
/// identity advertised to clients that arrive on it (ProxyDHCP on multi-adapter hosts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenPlan {
    pub bind: Ipv4Addr,
    pub identity: Option<Ipv4Addr>,
}

fn same_subnet(a: Ipv4Addr, b: Ipv4Addr, mask: Ipv4Addr) -> bool {
    let m = u32::from(mask);
    (u32::from(a) & m) == (u32::from(b) & m)
}

/// Decides which local addresses the DHCP/ProxyDHCP sockets bind to.
///
/// A socket bound to `0.0.0.0` answers PXE clients with a *limited broadcast*, which the OS sends out of
/// a single adapter (the lowest-metric route). On a host with several adapters (VMware VMnets, Hyper-V
/// switches, WSL, Docker...) every client not on that adapter never hears the reply. With
/// `per_adapter` (Windows, where a socket bound to an adapter's address both receives that adapter's
/// broadcasts and sends broadcasts out of it) we bind one socket per adapter instead:
///
/// * ProxyDHCP: every adapter, each advertising its *own* address as next-server.
/// * Full DHCP: only adapters on the subnet the configured pool lives in (a pool is single-subnet).
/// * An explicit `bind_ip`, or no matching adapter, keeps the legacy single-socket behaviour.
pub fn plan_listeners(
    bind_ip: Ipv4Addr,
    proxy_only: bool,
    per_adapter: bool,
    server_ip: Ipv4Addr,
    pool_start: Ipv4Addr,
    adapters: &[(Ipv4Addr, Ipv4Addr)],
) -> Vec<ListenPlan> {
    let legacy = || {
        vec![ListenPlan {
            bind: bind_ip,
            identity: None,
        }]
    };
    if !bind_ip.is_unspecified() || !per_adapter {
        return legacy();
    }
    if proxy_only {
        if adapters.is_empty() {
            return legacy();
        }
        return adapters
            .iter()
            .map(|(ip, _)| ListenPlan {
                bind: *ip,
                identity: Some(*ip),
            })
            .collect();
    }
    let matching: Vec<ListenPlan> = adapters
        .iter()
        .filter(|(ip, mask)| {
            *ip == server_ip || same_subnet(*ip, server_ip, *mask) || same_subnet(*ip, pool_start, *mask)
        })
        .map(|(ip, _)| ListenPlan {
            bind: *ip,
            identity: None,
        })
        .collect();
    if matching.is_empty() {
        legacy()
    } else {
        matching
    }
}

/// Receive/reply loop for a single DHCP-family socket with synchronous burst draining so
/// 1,000+ client boot storms get wire-speed OFFERs without per-packet async wakeup overhead.
async fn dhcp_socket_loop(
    state: Arc<AppState>,
    sock: Arc<tokio::net::UdpSocket>,
    proxy_only: bool,
    from_proxy_port: bool,
    local_ip: Option<Ipv4Addr>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut rx_buf = [0u8; 1500];
    let mut tx_buf = [0u8; 576];
    loop {
        tokio::select! {
            biased;
            recv = sock.recv_from(&mut rx_buf) => {
                let (mut len, mut peer) = match recv {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!("DHCP recv error: {}", e);
                        // Avoid a hot spin if the socket is persistently failing.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                for burst in 0..64 {
                    if let Some((rlen, target)) = process_dhcp_wire(
                        &state, &rx_buf[..len], peer, proxy_only, from_proxy_port, local_ip, &mut tx_buf,
                    ) {
                        match sock.try_send_to(&tx_buf[..rlen], target) {
                            Ok(_) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                if let Err(e2) = sock.send_to(&tx_buf[..rlen], target).await {
                                    tracing::debug!("DHCP send_to {} failed: {}", target, e2);
                                }
                            }
                            Err(e) => {
                                tracing::debug!("DHCP send_to {} failed: {}", target, e);
                            }
                        }
                    }
                    if burst == 63 {
                        break;
                    }
                    match sock.try_recv_from(&mut rx_buf) {
                        Ok(next) => {
                            len = next.0;
                            peer = next.1;
                        }
                        Err(_) => break,
                    }
                }
            }
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
        }
    }
}

/// Production ultra-low-latency inline DHCP/ProxyDHCP UDP engine (configurable ports for tests & benchmarks).
pub async fn run_dhcp_on_ports(
    state: Arc<AppState>,
    proxy_only: bool,
    dhcp_port: u16,
    proxy_port: u16,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    state.refresh_dhcp_snapshot().await;
    let cfg = state.config.read().await.dhcp.clone();
    let kind = if proxy_only {
        ServiceKind::ProxyDhcp
    } else {
        ServiceKind::Dhcp
    };

    let bind_ip: Ipv4Addr = cfg.bind_ip.parse().unwrap_or(Ipv4Addr::UNSPECIFIED);
    let snap = state.get_dhcp_snapshot();
    let adapters_full = crate::net_utils::local_ipv4_interfaces();
    let adapters: Vec<(Ipv4Addr, Ipv4Addr)> = adapters_full.iter().map(|(ip, mask, _)| (*ip, *mask)).collect();
    let pool_start = cfg.pool_start.parse::<Ipv4Addr>().unwrap_or(snap.server_ip);
    let plans = plan_listeners(
        bind_ip,
        proxy_only,
        cfg!(windows),
        snap.server_ip,
        pool_start,
        &adapters,
    );

    let mut tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut bound_labels: Vec<String> = Vec::new();
    let mut last_err: Option<anyhow::Error> = None;
    let want_proxy_port = cfg.pxe_enabled && proxy_port > 0;

    for plan in &plans {
        let main_addr = SocketAddr::V4(SocketAddrV4::new(plan.bind, dhcp_port));
        let main_sock = match bind_udp_socket(main_addr, true) {
            Ok(s) => Arc::new(s),
            Err(e) => {
                tracing::warn!("Could not bind DHCP socket on {}: {}", main_addr, e);
                last_err = Some(e.context(format!(
                    "Failed to bind DHCP UDP socket on {} (Tip: port 67 requires Administrator/root privileges and no conflicting DHCP service)",
                    main_addr
                )));
                continue;
            }
        };
        tasks.push(tokio::spawn(dhcp_socket_loop(
            state.clone(),
            main_sock,
            proxy_only,
            false,
            plan.identity,
            shutdown.clone(),
        )));

        if want_proxy_port {
            let p_addr = SocketAddr::V4(SocketAddrV4::new(plan.bind, proxy_port));
            match bind_udp_socket(p_addr, true) {
                Ok(s) => tasks.push(tokio::spawn(dhcp_socket_loop(
                    state.clone(),
                    Arc::new(s),
                    true,
                    true,
                    plan.identity,
                    shutdown.clone(),
                ))),
                Err(e) => tracing::warn!("Could not bind ProxyDHCP BINL port {}: {}", p_addr, e),
            }
        }

        let label = if plan.bind.is_unspecified() {
            "all adapters".to_string()
        } else {
            adapters_full
                .iter()
                .find(|(ip, _, _)| *ip == plan.bind)
                .map(|(ip, _, name)| format!("{} [{}]", ip, name))
                .unwrap_or_else(|| plan.bind.to_string())
        };
        bound_labels.push(label);
    }

    if tasks.is_empty() {
        return Err(last_err.unwrap_or_else(|| anyhow!("No DHCP listening address could be bound")));
    }

    let ports = if want_proxy_port {
        format!("UDP :{} + :{}", dhcp_port, proxy_port)
    } else {
        format!("UDP :{}", dhcp_port)
    };
    let status_addr = if bound_labels.len() == 1 && plans[0].bind.is_unspecified() {
        ports
    } else {
        format!("{} on {}", ports, bound_labels.join(", "))
    };
    state.supervisor.set_running(kind, status_addr, &state).await;

    // Idle until stopped; all receive/reply work happens in the per-socket tasks.
    loop {
        if shutdown.changed().await.is_err() || *shutdown.borrow() {
            break;
        }
    }
    for t in tasks {
        let _ = tokio::time::timeout(Duration::from_millis(500), t).await;
    }
    // Flush any pending leases cleanly on service stop
    state.leases.flush_to_disk_async().await;
    Ok(())
}

// ============================================================================
// Built-In Real-UDP DHCP Offer/ACK Benchmark Runner (`netbork --bench-dhcp`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct DhcpBenchReport {
    pub clients: usize,
    pub offers_ok: usize,
    pub acks_ok: usize,
    pub in_process_ops_per_sec: f64,
    pub udp_offers_per_sec: f64,
    pub udp_dora_per_sec: f64,
    pub p50_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    pub min_us: f64,
}

pub async fn run_dhcp_benchmark(clients: usize) -> Result<DhcpBenchReport> {
    let tmp = std::env::temp_dir().join(format!("netbork-bench-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp)?;
    let mut cfg = AppConfig::default_with_ip(Ipv4Addr::new(127, 0, 0, 1));
    cfg.general.data_dir = tmp.to_string_lossy().into_owned();
    cfg.dhcp.bind_ip = "127.0.0.1".to_string();
    cfg.dhcp.server_ip = "10.0.0.1".to_string();
    cfg.dhcp.subnet_mask = "255.255.0.0".to_string();
    cfg.dhcp.pool_start = "10.0.1.1".to_string();
    cfg.dhcp.pool_end = "10.0.250.254".to_string();
    cfg.dhcp.router = "10.0.0.1".to_string();
    cfg.dhcp.pxe_enabled = false;

    let state = AppState::new(tmp.join("netbork.toml"), cfg);

    // 1. Pure engine hot-path throughput (in-process zero-alloc wire-to-wire)
    let mut disc_packets: Vec<Vec<u8>> = Vec::with_capacity(clients);
    for i in 0..clients {
        let mut p = vec![0u8; 260];
        p[0] = 1;
        p[1] = 1;
        p[2] = 6;
        p[4..8].copy_from_slice(&(i as u32).to_be_bytes());
        p[28] = 0x02;
        p[29] = ((i >> 16) & 0xFF) as u8;
        p[30] = ((i >> 8) & 0xFF) as u8;
        p[31] = (i & 0xFF) as u8;
        p[32] = 0xAA;
        p[33] = 0x55;
        p[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);
        p[240] = 53;
        p[241] = 1;
        p[242] = DHCP_DISCOVER;
        p[243] = 255;
        disc_packets.push(p);
    }

    let mut out = [0u8; 576];
    let peer = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 68));
    let t_cpu = Instant::now();
    let mut cpu_ok = 0usize;
    for pkt in &disc_packets {
        if process_dhcp_wire(&state, pkt, peer, false, false, None, &mut out).is_some() {
            cpu_ok += 1;
        }
    }
    let cpu_secs = t_cpu.elapsed().as_secs_f64().max(1e-9);
    let in_process_ops_per_sec = cpu_ok as f64 / cpu_secs;

    // 2. Real Live UDP Socket end-to-end DISCOVER -> OFFER -> REQUEST -> ACK benchmark
    let dhcp_port = std::net::UdpSocket::bind("127.0.0.1:0")?.local_addr()?.port();
    let (sd_tx, sd_rx) = watch::channel(false);
    let st_srv = state.clone();
    let srv_handle = tokio::spawn(async move {
        let _ = run_dhcp_on_ports(st_srv, false, dhcp_port, 0, sd_rx).await;
    });
    tokio::time::sleep(Duration::from_millis(60)).await;

    let client_sock = bind_udp_socket("127.0.0.1:0".parse()?, false)?;
    let server_addr: SocketAddr = format!("127.0.0.1:{}", dhcp_port).parse()?;

    let mut rx = [0u8; 1500];
    let mut offer_latencies_us: Vec<f64> = Vec::with_capacity(clients);
    let mut offered_ips: Vec<[u8; 4]> = Vec::with_capacity(clients);
    let mut offers_ok = 0usize;

    let t_offer_all = Instant::now();
    for pkt in &disc_packets {
        let t0 = Instant::now();
        client_sock.send_to(pkt, server_addr).await?;
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), client_sock.recv_from(&mut rx)).await??;
        let dt_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if n >= 244 && rx[0] == 2 && rx[242] == DHCP_OFFER {
            offers_ok += 1;
            offer_latencies_us.push(dt_us);
            offered_ips.push([rx[16], rx[17], rx[18], rx[19]]);
        }
    }
    let offer_wall = t_offer_all.elapsed().as_secs_f64().max(1e-9);

    let mut acks_ok = 0usize;
    let t_req_all = Instant::now();
    for (i, ip) in offered_ips.iter().enumerate() {
        let mut req_pkt = disc_packets[i].clone();
        req_pkt[242] = DHCP_REQUEST;
        req_pkt.truncate(243);
        req_pkt.extend_from_slice(&[50, 4, ip[0], ip[1], ip[2], ip[3]]);
        req_pkt.extend_from_slice(&[54, 4, 10, 0, 0, 1]);
        req_pkt.push(255);
        client_sock.send_to(&req_pkt, server_addr).await?;
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), client_sock.recv_from(&mut rx)).await??;
        if n >= 244 && rx[0] == 2 && rx[242] == DHCP_ACK {
            acks_ok += 1;
        }
    }
    let dora_wall = offer_wall + t_req_all.elapsed().as_secs_f64();

    offer_latencies_us.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pct = |p: f64| -> f64 {
        if offer_latencies_us.is_empty() {
            return 0.0;
        }
        let idx = ((offer_latencies_us.len() as f64 - 1.0) * p).round() as usize;
        offer_latencies_us[idx.min(offer_latencies_us.len() - 1)]
    };

    let _ = sd_tx.send(true);
    let _ = srv_handle.await;
    let _ = std::fs::remove_dir_all(&tmp);

    Ok(DhcpBenchReport {
        clients,
        offers_ok,
        acks_ok,
        in_process_ops_per_sec,
        udp_offers_per_sec: offers_ok as f64 / offer_wall,
        udp_dora_per_sec: acks_ok as f64 / dora_wall,
        p50_us: pct(0.50),
        p95_us: pct(0.95),
        p99_us: pct(0.99),
        min_us: offer_latencies_us.first().copied().unwrap_or(0.0),
    })
}
