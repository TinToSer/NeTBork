use crate::config::AppConfig;
use crate::file_cache::{FileCache, BOOT_CACHE_BUDGET_BYTES, BOOT_CACHE_MAX_FILE_BYTES};
use crate::jobs::{JobRegistry, JobSnapshot};
use crate::protocols::dhcp::{DhcpLeaseStore, FastDhcpSnapshot};
use crate::protocols::dns::DnsCache;
use crate::supervisor::ServiceSupervisor;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};
use tokio::sync::{broadcast, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryEvent {
    pub id: u64,
    pub timestamp: DateTime<Utc>,
    pub service: String,
    pub level: String, // "info" | "warn" | "error" | "debug"
    pub client: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DnsQueryLogEntry {
    pub id: u64,
    pub timestamp: DateTime<Utc>,
    pub client_ip: String,
    pub qname: String,
    pub qtype: String,
    pub status: String, // "local" | "dhcp" | "cache" | "upstream" | "blocked" | "nxdomain" | "error"
    pub answer: String,
    pub latency_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveTransfer {
    pub id: String,
    pub protocol: String,
    pub client: String,
    pub direction: String, // "download" | "upload"
    pub filename: String,
    pub bytes_transferred: u64,
    pub total_bytes: Option<u64>,
    pub started_at: DateTime<Utc>,
    /// Milliseconds since the transfer started (server clock, so the UI never suffers clock skew).
    #[serde(default)]
    pub elapsed_ms: u64,
}

struct TransferSlot {
    info: ActiveTransfer,
    started: std::time::Instant,
    bytes: Arc<AtomicU64>,
}

/// Lock-free registry of in-flight transfers. Each protocol handler holds a [`TransferGuard`]
/// and bumps an atomic byte counter, so hundreds of concurrent clients never contend on a lock
/// and the dashboard always sees live progress.
#[derive(Default)]
pub struct TransferRegistry {
    inner: DashMap<String, TransferSlot>,
}

impl TransferRegistry {
    pub fn begin(
        self: &Arc<Self>,
        protocol: &str,
        client: String,
        direction: &str,
        filename: String,
        total_bytes: Option<u64>,
    ) -> TransferGuard {
        let id = uuid::Uuid::new_v4().to_string();
        let bytes = Arc::new(AtomicU64::new(0));
        self.inner.insert(
            id.clone(),
            TransferSlot {
                info: ActiveTransfer {
                    id: id.clone(),
                    protocol: protocol.to_string(),
                    client,
                    direction: direction.to_string(),
                    filename,
                    bytes_transferred: 0,
                    total_bytes,
                    started_at: Utc::now(),
                    elapsed_ms: 0,
                },
                started: std::time::Instant::now(),
                bytes: bytes.clone(),
            },
        );
        TransferGuard {
            registry: self.clone(),
            id,
            bytes,
        }
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Point-in-time copy of all transfers (oldest first).
    pub fn snapshot(&self) -> Vec<ActiveTransfer> {
        let mut out: Vec<ActiveTransfer> = self
            .inner
            .iter()
            .map(|slot| {
                let mut info = slot.info.clone();
                info.bytes_transferred = slot.bytes.load(Ordering::Relaxed);
                info.elapsed_ms = slot.started.elapsed().as_millis() as u64;
                info
            })
            .collect();
        out.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        out
    }

    /// Bounded snapshot for high-volume WebSocket / overview payloads (at most `limit` rows,
    /// avoiding multi-megabyte JSON frames when 1,000+ clients transfer simultaneously).
    pub fn snapshot_capped(&self, limit: usize) -> Vec<ActiveTransfer> {
        let mut out: Vec<ActiveTransfer> = self
            .inner
            .iter()
            .take(limit)
            .map(|slot| {
                let mut info = slot.info.clone();
                info.bytes_transferred = slot.bytes.load(Ordering::Relaxed);
                info.elapsed_ms = slot.started.elapsed().as_millis() as u64;
                info
            })
            .collect();
        out.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        out
    }
}

/// RAII handle for a live transfer: updates are a single relaxed atomic add, and dropping the
/// guard (normal completion, error, or client disconnect) removes the transfer automatically.
pub struct TransferGuard {
    registry: Arc<TransferRegistry>,
    id: String,
    bytes: Arc<AtomicU64>,
}

impl TransferGuard {
    #[inline]
    pub fn add(&self, n: u64) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
    }

    #[inline]
    pub fn set(&self, n: u64) {
        self.bytes.store(n, Ordering::Relaxed);
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

impl Drop for TransferGuard {
    fn drop(&mut self) {
        self.registry.inner.remove(&self.id);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsSnapshot {
    pub uptime_secs: u64,
    pub http_requests: u64,
    pub webdav_requests: u64,
    pub ftp_commands: u64,
    pub ftp_active_sessions: u64,
    pub tftp_transfers: u64,
    pub dns_queries: u64,
    pub dns_cache_hits: u64,
    pub dns_blocked: u64,
    pub dhcp_packets: u64,
    pub dhcp_active_leases: usize,
    pub netboot_boots: u64,
    pub active_transfers: usize,
    pub active_http_transfers: u64,
    pub active_tftp_transfers: u64,
    pub active_ftp_transfers: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub tx_bps: u64,
    pub rx_bps: u64,
}

#[derive(Default)]
pub struct LiveCounters {
    pub http_requests: AtomicU64,
    pub webdav_requests: AtomicU64,
    pub ftp_commands: AtomicU64,
    pub ftp_active_sessions: AtomicU64,
    pub tftp_transfers: AtomicU64,
    pub dns_queries: AtomicU64,
    pub dns_cache_hits: AtomicU64,
    pub dns_blocked: AtomicU64,
    pub dhcp_packets: AtomicU64,
    pub netboot_boots: AtomicU64,
    pub active_http_transfers: AtomicU64,
    pub active_tftp_transfers: AtomicU64,
    pub active_ftp_transfers: AtomicU64,
    pub bytes_tx: AtomicU64,
    pub bytes_rx: AtomicU64,
    pub event_seq: AtomicU64,
    pub dns_log_seq: AtomicU64,
}

/// Zero-allocation RAII counter guard: one relaxed atomic increment on entry and one decrement
/// on drop. Zero heap allocations, zero locks, zero timestamps on protocol hot paths.
pub struct ActiveCounterGuard<'a> {
    counter: &'a AtomicU64,
}

impl<'a> ActiveCounterGuard<'a> {
    #[inline(always)]
    pub fn new(counter: &'a AtomicU64) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self { counter }
    }
}

impl Drop for ActiveCounterGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Owned zero-allocation-per-transfer variant for `'static` stream bodies (just an `Arc` clone).
pub struct OwnedActiveCounterGuard {
    state: Arc<AppState>,
    kind: ActiveCounterKind,
}

#[derive(Clone, Copy)]
pub enum ActiveCounterKind {
    Http,
    Tftp,
    Ftp,
}

impl OwnedActiveCounterGuard {
    #[inline(always)]
    pub fn new(state: Arc<AppState>, kind: ActiveCounterKind) -> Self {
        match kind {
            ActiveCounterKind::Http => state.counters.active_http_transfers.fetch_add(1, Ordering::Relaxed),
            ActiveCounterKind::Tftp => state.counters.active_tftp_transfers.fetch_add(1, Ordering::Relaxed),
            ActiveCounterKind::Ftp => state.counters.active_ftp_transfers.fetch_add(1, Ordering::Relaxed),
        };
        Self { state, kind }
    }
}

impl Drop for OwnedActiveCounterGuard {
    #[inline(always)]
    fn drop(&mut self) {
        match self.kind {
            ActiveCounterKind::Http => self.state.counters.active_http_transfers.fetch_sub(1, Ordering::Relaxed),
            ActiveCounterKind::Tftp => self.state.counters.active_tftp_transfers.fetch_sub(1, Ordering::Relaxed),
            ActiveCounterKind::Ftp => self.state.counters.active_ftp_transfers.fetch_sub(1, Ordering::Relaxed),
        };
    }
}

pub struct AppState {
    pub config_path: PathBuf,
    pub config: RwLock<AppConfig>,
    pub started_at: DateTime<Utc>,
    pub counters: LiveCounters,
    pub last_rates: RwLock<(u64, u64)>, // (tx_bps, rx_bps)
    pub events: RwLock<VecDeque<TelemetryEvent>>,
    pub dns_logs: RwLock<VecDeque<DnsQueryLogEntry>>,
    pub event_throttle: DashMap<&'static str, AtomicU64>,
    pub transfers: Arc<TransferRegistry>,
    pub jobs: Arc<JobRegistry>,
    pub file_cache: Arc<FileCache>,
    pub event_tx: broadcast::Sender<WsBroadcastMsg>,
    pub leases: Arc<DhcpLeaseStore>,
    pub dhcp_snapshot: StdRwLock<Arc<FastDhcpSnapshot>>,
    pub dns_cache: Arc<DnsCache>,
    pub supervisor: Arc<ServiceSupervisor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum WsBroadcastMsg {
    Event(TelemetryEvent),
    DnsQuery(DnsQueryLogEntry),
    Metrics(MetricsSnapshot),
    ServiceStatusChanged,
    /// Live list of in-flight transfers (sent every second while any are active, plus once when they drain).
    Transfers(Vec<ActiveTransfer>),
    /// Progress update for a long-running background job (ISO import, bootloader download...).
    Job(JobSnapshot),
}

impl AppState {
    pub fn new(config_path: PathBuf, config: AppConfig) -> Arc<Self> {
        let lease_file = config.data_path().join("dhcp_leases.json");
        let leases = Arc::new(DhcpLeaseStore::load_or_new(lease_file));
        if tokio::runtime::Handle::try_current().is_ok() {
            DhcpLeaseStore::spawn_background_persister(leases.clone());
        }
        let dhcp_snapshot = Arc::new(FastDhcpSnapshot::from_config(&config));
        let dns_cache = Arc::new(DnsCache::new(config.dns.cache_max_entries));
        // Generous capacity so PXE boot storms (hundreds of clients) don't make dashboards lag.
        let (event_tx, _) = broadcast::channel(4096);

        Arc::new(Self {
            config_path,
            config: RwLock::new(config),
            started_at: Utc::now(),
            counters: LiveCounters::default(),
            last_rates: RwLock::new((0, 0)),
            events: RwLock::new(VecDeque::with_capacity(500)),
            dns_logs: RwLock::new(VecDeque::with_capacity(500)),
            event_throttle: DashMap::new(),
            transfers: Arc::new(TransferRegistry::default()),
            jobs: Arc::new(JobRegistry::default()),
            file_cache: Arc::new(FileCache::new(BOOT_CACHE_BUDGET_BYTES, BOOT_CACHE_MAX_FILE_BYTES)),
            event_tx,
            leases,
            dhcp_snapshot: StdRwLock::new(dhcp_snapshot),
            dns_cache,
            supervisor: Arc::new(ServiceSupervisor::new()),
        })
    }

    #[inline(always)]
    pub fn get_dhcp_snapshot(&self) -> Arc<FastDhcpSnapshot> {
        self.dhcp_snapshot.read().unwrap().clone()
    }

    pub async fn refresh_dhcp_snapshot(&self) {
        let cfg = self.config.read().await;
        let snap = Arc::new(FastDhcpSnapshot::from_config(&cfg));
        *self.dhcp_snapshot.write().unwrap() = snap;
    }

    pub async fn emit_event(
        &self,
        service: impl Into<String>,
        level: impl Into<String>,
        client: Option<String>,
        message: impl Into<String>,
    ) {
        let ev = TelemetryEvent {
            id: self.counters.event_seq.fetch_add(1, Ordering::Relaxed) + 1,
            timestamp: Utc::now(),
            service: service.into(),
            level: level.into(),
            client,
            message: message.into(),
        };
        {
            let mut logs = self.events.write().await;
            if logs.len() >= 400 {
                logs.pop_front();
            }
            logs.push_back(ev.clone());
        }
        let _ = self.event_tx.send(WsBroadcastMsg::Event(ev));
    }

    /// Non-blocking, per-service rate-limited telemetry emitter for high-volume hot paths
    /// (DHCP, TFTP, NetBoot). Never acquires async locks on the caller's thread and silently
    /// drops excess events during 1,000+ client boot storms so packet handling stays lock-free
    /// and the Web UI is never flooded.
    #[inline]
    pub fn emit_event_throttled(
        self: &Arc<Self>,
        service: &'static str,
        level: &'static str,
        min_interval_ms: u64,
        client_fn: impl FnOnce() -> Option<String>,
        msg_fn: impl FnOnce() -> String,
    ) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let entry = self
            .event_throttle
            .entry(service)
            .or_insert_with(|| AtomicU64::new(0));
        let prev = entry.value().load(Ordering::Relaxed);
        if now_ms.saturating_sub(prev) < min_interval_ms {
            return;
        }
        if entry
            .value()
            .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        drop(entry);
        let st = self.clone();
        let client = client_fn();
        let msg = msg_fn();
        tokio::spawn(async move {
            st.emit_event(service, level, client, msg).await;
        });
    }

    pub async fn record_dns_query(
        &self,
        client_ip: String,
        qname: String,
        qtype: String,
        status: String,
        answer: String,
        latency_us: u64,
    ) {
        let entry = DnsQueryLogEntry {
            id: self.counters.dns_log_seq.fetch_add(1, Ordering::Relaxed) + 1,
            timestamp: Utc::now(),
            client_ip,
            qname,
            qtype,
            status,
            answer,
            latency_us,
        };
        {
            let mut logs = self.dns_logs.write().await;
            if logs.len() >= 400 {
                logs.pop_front();
            }
            logs.push_back(entry.clone());
        }
        let _ = self.event_tx.send(WsBroadcastMsg::DnsQuery(entry));
    }

    /// Registers a live transfer; progress is reported through the returned guard and the
    /// entry disappears automatically when the guard is dropped.
    pub fn begin_transfer(
        &self,
        protocol: &str,
        client: String,
        direction: &str,
        filename: String,
        total_bytes: Option<u64>,
    ) -> TransferGuard {
        self.transfers
            .begin(protocol, client, direction, filename, total_bytes)
    }

    pub async fn metrics_snapshot(&self) -> MetricsSnapshot {
        let (tx_bps, rx_bps) = *self.last_rates.read().await;
        let active_leases = self.leases.active_count().await;
        let active_http = self.counters.active_http_transfers.load(Ordering::Relaxed);
        let active_tftp = self.counters.active_tftp_transfers.load(Ordering::Relaxed);
        let active_ftp = self.counters.active_ftp_transfers.load(Ordering::Relaxed);
        let active_total = (active_http + active_tftp + active_ftp) as usize + self.transfers.len();
        MetricsSnapshot {
            uptime_secs: (Utc::now() - self.started_at).num_seconds().max(0) as u64,
            http_requests: self.counters.http_requests.load(Ordering::Relaxed),
            webdav_requests: self.counters.webdav_requests.load(Ordering::Relaxed),
            ftp_commands: self.counters.ftp_commands.load(Ordering::Relaxed),
            ftp_active_sessions: self.counters.ftp_active_sessions.load(Ordering::Relaxed),
            tftp_transfers: self.counters.tftp_transfers.load(Ordering::Relaxed),
            dns_queries: self.counters.dns_queries.load(Ordering::Relaxed),
            dns_cache_hits: self.counters.dns_cache_hits.load(Ordering::Relaxed),
            dns_blocked: self.counters.dns_blocked.load(Ordering::Relaxed),
            dhcp_packets: self.counters.dhcp_packets.load(Ordering::Relaxed),
            dhcp_active_leases: active_leases,
            netboot_boots: self.counters.netboot_boots.load(Ordering::Relaxed),
            active_transfers: active_total,
            active_http_transfers: active_http,
            active_tftp_transfers: active_tftp,
            active_ftp_transfers: active_ftp,
            bytes_tx: self.counters.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.counters.bytes_rx.load(Ordering::Relaxed),
            tx_bps,
            rx_bps,
        }
    }

    pub async fn save_config(&self) -> anyhow::Result<()> {
        let cfg = self.config.read().await.clone();
        cfg.ensure_directories()?;
        cfg.save(&self.config_path)?;
        let snap = Arc::new(FastDhcpSnapshot::from_config(&cfg));
        *self.dhcp_snapshot.write().unwrap() = snap;
        Ok(())
    }

    /// Background ticker computing global aggregate bytes/sec throughput from relaxed atomics
    /// and pushing a single fixed-size 1Hz metrics frame over WebSocket.
    pub fn spawn_metrics_ticker(state: Arc<Self>) {
        tokio::spawn(async move {
            let mut prev_tx = 0u64;
            let mut prev_rx = 0u64;
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                interval.tick().await;
                let cur_tx = state.counters.bytes_tx.load(Ordering::Relaxed);
                let cur_rx = state.counters.bytes_rx.load(Ordering::Relaxed);
                let tx_bps = cur_tx.saturating_sub(prev_tx);
                let rx_bps = cur_rx.saturating_sub(prev_rx);
                prev_tx = cur_tx;
                prev_rx = cur_rx;
                *state.last_rates.write().await = (tx_bps, rx_bps);
                let snap = state.metrics_snapshot().await;
                let _ = state.event_tx.send(WsBroadcastMsg::Metrics(snap));
            }
        });
    }
}
