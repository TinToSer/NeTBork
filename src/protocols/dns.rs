use crate::config::DnsRecordConfig;
use crate::net_utils::bind_udp_socket;
use crate::state::AppState;
use crate::supervisor::ServiceKind;
use anyhow::{anyhow, Context, Result};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;

pub const TYPE_A: u16 = 1;
pub const TYPE_NS: u16 = 2;
pub const TYPE_CNAME: u16 = 5;
pub const TYPE_SOA: u16 = 6;
pub const TYPE_PTR: u16 = 12;
pub const TYPE_MX: u16 = 15;
pub const TYPE_TXT: u16 = 16;
pub const TYPE_AAAA: u16 = 28;
pub const TYPE_SRV: u16 = 33;
pub const TYPE_ANY: u16 = 255;

struct CachedDnsEntry {
    raw_response: Vec<u8>,
    expires_at: Instant,
    answer_summary: String,
}

pub struct DnsCache {
    entries: DashMap<(String, u16), CachedDnsEntry>,
    max_entries: usize,
}

impl DnsCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: DashMap::new(),
            max_entries: max_entries.max(64),
        }
    }

    pub fn get(&self, qname: &str, qtype: u16, txid: u16) -> Option<(Vec<u8>, String)> {
        let key = (qname.to_lowercase(), qtype);
        if let Some(entry) = self.entries.get(&key) {
            if entry.expires_at > Instant::now() {
                let mut pkt = entry.raw_response.clone();
                if pkt.len() >= 2 {
                    pkt[0..2].copy_from_slice(&txid.to_be_bytes());
                }
                return Some((pkt, entry.answer_summary.clone()));
            }
        }
        self.entries.remove(&key);
        None
    }

    pub fn insert(&self, qname: &str, qtype: u16, raw_response: Vec<u8>, ttl_secs: u32, answer_summary: String) {
        if self.entries.len() >= self.max_entries {
            // Simple opportunistic eviction of expired entries, or clear a slice
            let now = Instant::now();
            self.entries.retain(|_, v| v.expires_at > now);
            if self.entries.len() >= self.max_entries {
                self.entries.clear();
            }
        }
        let ttl = ttl_secs.clamp(5, 86400) as u64;
        self.entries.insert(
            (qname.to_lowercase(), qtype),
            CachedDnsEntry {
                raw_response,
                expires_at: Instant::now() + Duration::from_secs(ttl),
                answer_summary,
            },
        );
    }

    pub fn flush(&self) -> usize {
        let count = self.entries.len();
        self.entries.clear();
        count
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

pub fn qtype_to_str(qtype: u16) -> &'static str {
    match qtype {
        TYPE_A => "A",
        TYPE_NS => "NS",
        TYPE_CNAME => "CNAME",
        TYPE_SOA => "SOA",
        TYPE_PTR => "PTR",
        TYPE_MX => "MX",
        TYPE_TXT => "TXT",
        TYPE_AAAA => "AAAA",
        TYPE_SRV => "SRV",
        TYPE_ANY => "ANY",
        _ => "OTHER",
    }
}

pub fn str_to_qtype(s: &str) -> u16 {
    match s.to_uppercase().as_str() {
        "A" => TYPE_A,
        "NS" => TYPE_NS,
        "CNAME" => TYPE_CNAME,
        "SOA" => TYPE_SOA,
        "PTR" => TYPE_PTR,
        "MX" => TYPE_MX,
        "TXT" => TYPE_TXT,
        "AAAA" => TYPE_AAAA,
        "SRV" => TYPE_SRV,
        "ANY" => TYPE_ANY,
        _ => TYPE_A,
    }
}

pub async fn run_dns_server(
    state: Arc<AppState>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let cfg = state.config.read().await.dns.clone();
    let bind_str = format!("{}:{}", cfg.bind_ip, cfg.port);
    let addr: SocketAddr = bind_str
        .parse()
        .with_context(|| format!("Invalid DNS bind address: {}", bind_str))?;

    let udp_sock = Arc::new(
        bind_udp_socket(addr, false)
            .with_context(|| format!("Failed to bind DNS UDP server on {}", addr))?,
    );
    let actual_addr = udp_sock.local_addr()?;

    let tcp_listener = if cfg.enable_tcp {
        match TcpListener::bind(actual_addr).await {
            Ok(l) => Some(l),
            Err(e) => {
                tracing::warn!("DNS TCP bind on {} failed (continuing UDP-only): {}", actual_addr, e);
                None
            }
        }
    } else {
        None
    };

    state
        .supervisor
        .set_running(
            ServiceKind::Dns,
            format!("{}{}", actual_addr, if tcp_listener.is_some() { " (UDP+TCP)" } else { " (UDP)" }),
            &state,
        )
        .await;

    // Optional TCP listener task
    let mut tcp_handle = None;
    if let Some(listener) = tcp_listener {
        let st_tcp = state.clone();
        let mut sd_tcp = shutdown.clone();
        tcp_handle = Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = sd_tcp.changed() => {
                        if *sd_tcp.borrow() { break; }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, peer)) => {
                                let st = st_tcp.clone();
                                tokio::spawn(async move {
                                    let _ = handle_tcp_dns(st, stream, peer).await;
                                });
                            }
                            // Back off on EMFILE & co. instead of busy-looping.
                            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
                        }
                    }
                }
            }
        }));
    }

    let mut buf = vec![0u8; 4096];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            recv = udp_sock.recv_from(&mut buf) => {
                let (len, peer) = match recv {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!("DNS UDP recv error: {}", e);
                        continue;
                    }
                };
                if len < 12 {
                    continue;
                }
                let query = buf[..len].to_vec();
                let st = state.clone();
                let sock_c = udp_sock.clone();
                tokio::spawn(async move {
                    if let Ok(resp) = process_dns_query(st, peer.ip().to_string(), &query).await {
                        let _ = sock_c.send_to(&resp, peer).await;
                    }
                });
            }
        }
    }

    if let Some(h) = tcp_handle {
        h.abort();
    }
    Ok(())
}

async fn handle_tcp_dns(state: Arc<AppState>, mut stream: TcpStream, peer: SocketAddr) -> Result<()> {
    let mut len_buf = [0u8; 2];
    stream.read_exact(&mut len_buf).await?;
    let msg_len = u16::from_be_bytes(len_buf) as usize;
    if msg_len < 12 || msg_len > 65535 {
        return Ok(());
    }
    let mut query = vec![0u8; msg_len];
    stream.read_exact(&mut query).await?;
    let resp = process_dns_query(state, peer.ip().to_string(), &query).await?;
    let resp_len = (resp.len() as u16).to_be_bytes();
    stream.write_all(&resp_len).await?;
    stream.write_all(&resp).await?;
    stream.flush().await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ParsedQuestion {
    pub txid: u16,
    pub flags: u16,
    pub qname: String,
    pub qtype: u16,
    pub qclass: u16,
    pub question_end: usize,
}

pub fn parse_dns_question(pkt: &[u8]) -> Result<ParsedQuestion> {
    if pkt.len() < 12 {
        return Err(anyhow!("DNS packet too short"));
    }
    let txid = u16::from_be_bytes([pkt[0], pkt[1]]);
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]);
    if qdcount == 0 {
        return Err(anyhow!("No DNS questions"));
    }
    let (qname, next_pos) = decode_name(pkt, 12)?;
    if next_pos + 4 > pkt.len() {
        return Err(anyhow!("Truncated DNS question"));
    }
    let qtype = u16::from_be_bytes([pkt[next_pos], pkt[next_pos + 1]]);
    let qclass = u16::from_be_bytes([pkt[next_pos + 2], pkt[next_pos + 3]]);
    Ok(ParsedQuestion {
        txid,
        flags,
        qname,
        qtype,
        qclass,
        question_end: next_pos + 4,
    })
}

pub fn decode_name(pkt: &[u8], mut offset: usize) -> Result<(String, usize)> {
    let mut labels = Vec::new();
    let mut jumped = false;
    let mut end_offset = offset;
    let mut jumps = 0;

    loop {
        if offset >= pkt.len() {
            return Err(anyhow!("DNS name offset out of bounds"));
        }
        let len = pkt[offset];
        if len == 0 {
            if !jumped {
                end_offset = offset + 1;
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if offset + 1 >= pkt.len() {
                return Err(anyhow!("Truncated DNS compression pointer"));
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (pkt[offset + 1] as usize);
            if !jumped {
                end_offset = offset + 2;
                jumped = true;
            }
            offset = ptr;
            jumps += 1;
            if jumps > 16 {
                return Err(anyhow!("DNS compression pointer loop"));
            }
        } else {
            let l = len as usize;
            if offset + 1 + l > pkt.len() {
                return Err(anyhow!("DNS label exceeds packet length"));
            }
            let label = String::from_utf8_lossy(&pkt[offset + 1..offset + 1 + l]).into_owned();
            labels.push(label);
            offset += 1 + l;
        }
    }

    Ok((labels.join("."), end_offset))
}

pub fn encode_name(name: &str, out: &mut Vec<u8>) {
    let trimmed = name.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        out.push(0);
        return;
    }
    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
}

#[derive(Debug, Clone)]
pub struct DnsAnswerRecord {
    pub name: String,
    pub rtype: u16,
    pub ttl: u32,
    pub rdata: Vec<u8>,
    pub display: String,
}

fn encode_record_rdata(rec: &DnsRecordConfig) -> Option<(u16, Vec<u8>)> {
    let rtype = str_to_qtype(&rec.record_type);
    match rtype {
        TYPE_A => {
            let ip: Ipv4Addr = rec.value.trim().parse().ok()?;
            Some((TYPE_A, ip.octets().to_vec()))
        }
        TYPE_AAAA => {
            let ip: Ipv6Addr = rec.value.trim().parse().ok()?;
            Some((TYPE_AAAA, ip.octets().to_vec()))
        }
        TYPE_CNAME | TYPE_PTR | TYPE_NS => {
            let mut buf = Vec::new();
            encode_name(&rec.value, &mut buf);
            Some((rtype, buf))
        }
        TYPE_MX => {
            let mut buf = Vec::new();
            let prio = rec.priority.unwrap_or(10);
            buf.extend_from_slice(&prio.to_be_bytes());
            encode_name(&rec.value, &mut buf);
            Some((TYPE_MX, buf))
        }
        TYPE_TXT => {
            let mut buf = Vec::new();
            let raw = rec.value.as_bytes();
            if raw.is_empty() {
                buf.push(0);
            } else {
                for chunk in raw.chunks(255) {
                    buf.push(chunk.len() as u8);
                    buf.extend_from_slice(chunk);
                }
            }
            Some((TYPE_TXT, buf))
        }
        TYPE_SRV => {
            // Expected value: "priority weight port target" or "weight port target" with rec.priority
            let parts: Vec<&str> = rec.value.split_whitespace().collect();
            let (prio, weight, port, target) = if parts.len() == 4 {
                (
                    parts[0].parse::<u16>().ok()?,
                    parts[1].parse::<u16>().ok()?,
                    parts[2].parse::<u16>().ok()?,
                    parts[3],
                )
            } else if parts.len() == 3 {
                (
                    rec.priority.unwrap_or(10),
                    parts[0].parse::<u16>().ok()?,
                    parts[1].parse::<u16>().ok()?,
                    parts[2],
                )
            } else {
                return None;
            };
            let mut buf = Vec::new();
            buf.extend_from_slice(&prio.to_be_bytes());
            buf.extend_from_slice(&weight.to_be_bytes());
            buf.extend_from_slice(&port.to_be_bytes());
            encode_name(target, &mut buf);
            Some((TYPE_SRV, buf))
        }
        _ => None,
    }
}

fn build_dns_response(
    q: &ParsedQuestion,
    rcode: u8,
    authoritative: bool,
    answers: &[DnsAnswerRecord],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(&q.txid.to_be_bytes());
    let rd = q.flags & 0x0100;
    let aa = if authoritative { 0x0400 } else { 0x0000 };
    let resp_flags = 0x8000 | aa | rd | 0x0080 | (rcode as u16 & 0x000F); // QR=1, RA=1
    out.extend_from_slice(&resp_flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    out.extend_from_slice(&(answers.len() as u16).to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

    // Question section
    encode_name(&q.qname, &mut out);
    out.extend_from_slice(&q.qtype.to_be_bytes());
    out.extend_from_slice(&q.qclass.to_be_bytes());

    // Answer section
    for ans in answers {
        encode_name(&ans.name, &mut out);
        out.extend_from_slice(&ans.rtype.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes()); // CLASS IN
        out.extend_from_slice(&ans.ttl.to_be_bytes());
        out.extend_from_slice(&(ans.rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(&ans.rdata);
    }

    out
}

fn name_matches(record_name: &str, query_name: &str) -> bool {
    let r = record_name.trim().trim_end_matches('.').to_lowercase();
    let q = query_name.trim().trim_end_matches('.').to_lowercase();
    if r == q {
        return true;
    }
    if let Some(suffix) = r.strip_prefix("*.") {
        if q.len() > suffix.len() + 1 && q.ends_with(&format!(".{}", suffix)) {
            return true;
        }
    }
    false
}

fn is_blocked(blocklist: &[String], qname: &str) -> bool {
    let q = qname.trim().trim_end_matches('.').to_lowercase();
    for entry in blocklist {
        let b = entry.trim().trim_end_matches('.').to_lowercase();
        if b.is_empty() || b.starts_with('#') {
            continue;
        }
        if q == b || q.ends_with(&format!(".{}", b)) {
            return true;
        }
    }
    false
}

pub async fn process_dns_query(
    state: Arc<AppState>,
    client_ip: String,
    raw_query: &[u8],
) -> Result<Vec<u8>> {
    let started = Instant::now();
    let q = parse_dns_question(raw_query)?;
    state.counters.dns_queries.fetch_add(1, Ordering::Relaxed);
    let qtype_str = qtype_to_str(q.qtype).to_string();
    let qname_norm = q.qname.trim_end_matches('.').to_lowercase();

    let cfg = state.config.read().await.dns.clone();

    // 1. Blocklist / sinkhole
    if is_blocked(&cfg.blocklist, &qname_norm) {
        state.counters.dns_blocked.fetch_add(1, Ordering::Relaxed);
        let answers = match q.qtype {
            TYPE_A => vec![DnsAnswerRecord {
                name: q.qname.clone(),
                rtype: TYPE_A,
                ttl: 60,
                rdata: vec![0, 0, 0, 0],
                display: "0.0.0.0".to_string(),
            }],
            TYPE_AAAA => vec![DnsAnswerRecord {
                name: q.qname.clone(),
                rtype: TYPE_AAAA,
                ttl: 60,
                rdata: vec![0; 16],
                display: "::".to_string(),
            }],
            _ => vec![],
        };
        let resp = build_dns_response(&q, 0, true, &answers);
        state
            .record_dns_query(
                client_ip,
                qname_norm,
                qtype_str,
                "blocked".to_string(),
                "0.0.0.0 (sinkholed)".to_string(),
                started.elapsed().as_micros() as u64,
            )
            .await;
        return Ok(resp);
    }

    // 2. Local authoritative records
    let mut local_answers = Vec::new();
    let mut cname_targets = Vec::new();
    let mut any_name_match = false;

    for rec in cfg.records.iter().filter(|r| r.enabled) {
        if name_matches(&rec.name, &qname_norm) {
            any_name_match = true;
            if let Some((rtype, rdata)) = encode_record_rdata(rec) {
                if q.qtype == TYPE_ANY || q.qtype == rtype {
                    local_answers.push(DnsAnswerRecord {
                        name: q.qname.clone(),
                        rtype,
                        ttl: rec.ttl,
                        rdata,
                        display: rec.value.clone(),
                    });
                } else if rtype == TYPE_CNAME {
                    cname_targets.push(rec.value.clone());
                    local_answers.push(DnsAnswerRecord {
                        name: q.qname.clone(),
                        rtype: TYPE_CNAME,
                        ttl: rec.ttl,
                        rdata,
                        display: format!("CNAME {}", rec.value),
                    });
                }
            }
        }
    }

    // Follow local CNAME target for A/AAAA queries
    for target in cname_targets {
        for rec in cfg.records.iter().filter(|r| r.enabled) {
            if name_matches(&rec.name, &target) {
                if let Some((rtype, rdata)) = encode_record_rdata(rec) {
                    if rtype == q.qtype {
                        local_answers.push(DnsAnswerRecord {
                            name: target.clone(),
                            rtype,
                            ttl: rec.ttl,
                            rdata,
                            display: rec.value.clone(),
                        });
                    }
                }
            }
        }
    }

    if !local_answers.is_empty() {
        let summary = local_answers
            .iter()
            .map(|a| a.display.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let resp = build_dns_response(&q, 0, true, &local_answers);
        state
            .record_dns_query(
                client_ip,
                qname_norm,
                qtype_str,
                "local".to_string(),
                summary,
                started.elapsed().as_micros() as u64,
            )
            .await;
        return Ok(resp);
    }

    // 3. Dynamic DHCP Lease DNS (forward A & reverse PTR)
    if cfg.register_dhcp_leases {
        let domain_suffix = cfg.local_domain.trim().trim_matches('.').to_lowercase();
        if q.qtype == TYPE_A || q.qtype == TYPE_ANY {
            if let Some(ip) = state.leases.lookup_hostname(&qname_norm, &domain_suffix).await {
                let ans = vec![DnsAnswerRecord {
                    name: q.qname.clone(),
                    rtype: TYPE_A,
                    ttl: 60,
                    rdata: ip.octets().to_vec(),
                    display: ip.to_string(),
                }];
                let resp = build_dns_response(&q, 0, true, &ans);
                state
                    .record_dns_query(
                        client_ip,
                        qname_norm,
                        qtype_str,
                        "dhcp".to_string(),
                        ip.to_string(),
                        started.elapsed().as_micros() as u64,
                    )
                    .await;
                return Ok(resp);
            }
        } else if q.qtype == TYPE_PTR && qname_norm.ends_with(".in-addr.arpa") {
            if let Some(rev_ip) = parse_in_addr_arpa(&qname_norm) {
                if let Some(host) = state.leases.lookup_ip_hostname(rev_ip).await {
                    let fqdn = if domain_suffix.is_empty() {
                        host
                    } else {
                        format!("{}.{}", host, domain_suffix)
                    };
                    let mut rdata = Vec::new();
                    encode_name(&fqdn, &mut rdata);
                    let ans = vec![DnsAnswerRecord {
                        name: q.qname.clone(),
                        rtype: TYPE_PTR,
                        ttl: 60,
                        rdata,
                        display: fqdn.clone(),
                    }];
                    let resp = build_dns_response(&q, 0, true, &ans);
                    state
                        .record_dns_query(
                            client_ip,
                            qname_norm,
                            qtype_str,
                            "dhcp".to_string(),
                            fqdn,
                            started.elapsed().as_micros() as u64,
                        )
                        .await;
                    return Ok(resp);
                }
            }
        }
    }

    // If name exists locally with another type, return NODATA (NOERROR + 0 answers)
    if any_name_match {
        let resp = build_dns_response(&q, 0, true, &[]);
        state
            .record_dns_query(
                client_ip,
                qname_norm,
                qtype_str,
                "local".to_string(),
                "NODATA".to_string(),
                started.elapsed().as_micros() as u64,
            )
            .await;
        return Ok(resp);
    }

    // 4. Cache lookup
    if cfg.cache_enabled {
        if let Some((cached_pkt, summary)) = state.dns_cache.get(&qname_norm, q.qtype, q.txid) {
            state.counters.dns_cache_hits.fetch_add(1, Ordering::Relaxed);
            state
                .record_dns_query(
                    client_ip,
                    qname_norm,
                    qtype_str,
                    "cache".to_string(),
                    summary,
                    started.elapsed().as_micros() as u64,
                )
                .await;
            return Ok(cached_pkt);
        }
    }

    // 5. Upstream forwarding (skip forwarding local-only domain if configured and no match)
    let local_dom = cfg.local_domain.trim().trim_matches('.').to_lowercase();
    let is_local_only = !local_dom.is_empty()
        && (qname_norm == local_dom || qname_norm.ends_with(&format!(".{}", local_dom)));

    if !is_local_only && !cfg.upstreams.is_empty() {
        for upstream in &cfg.upstreams {
            let upstream_addr = if upstream.contains(':') {
                upstream.clone()
            } else {
                format!("{}:53", upstream)
            };
            if let Ok(resp) = forward_udp_dns(&upstream_addr, raw_query).await {
                let (min_ttl, summary) = inspect_response_summary(&resp);
                if cfg.cache_enabled && min_ttl > 0 {
                    state
                        .dns_cache
                        .insert(&qname_norm, q.qtype, resp.clone(), min_ttl, summary.clone());
                }
                state
                    .record_dns_query(
                        client_ip,
                        qname_norm,
                        qtype_str,
                        "upstream".to_string(),
                        summary,
                        started.elapsed().as_micros() as u64,
                    )
                    .await;
                return Ok(resp);
            }
        }
    }

    // NXDOMAIN fallback
    let resp = build_dns_response(&q, 3, is_local_only, &[]);
    state
        .record_dns_query(
            client_ip,
            qname_norm,
            qtype_str,
            "nxdomain".to_string(),
            "NXDOMAIN".to_string(),
            started.elapsed().as_micros() as u64,
        )
        .await;
    Ok(resp)
}

async fn forward_udp_dns(upstream: &str, query: &[u8]) -> Result<Vec<u8>> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    sock.connect(upstream).await?;
    sock.send(query).await?;
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(3), sock.recv(&mut buf)).await??;
    buf.truncate(n);
    Ok(buf)
}

fn inspect_response_summary(pkt: &[u8]) -> (u32, String) {
    if pkt.len() < 12 {
        return (0, "invalid".to_string());
    }
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    let rcode = pkt[3] & 0x0F;
    if rcode == 3 {
        return (30, "NXDOMAIN".to_string());
    }
    if ancount == 0 {
        return (30, "NOERROR (0 answers)".to_string());
    }
    let Ok(q) = parse_dns_question(pkt) else {
        return (60, format!("{} answer(s)", ancount));
    };
    let mut offset = q.question_end;
    let mut min_ttl = u32::MAX;
    let mut displays = Vec::new();
    for _ in 0..ancount {
        let Ok((_, next)) = decode_name(pkt, offset) else {
            break;
        };
        if next + 10 > pkt.len() {
            break;
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let ttl = u32::from_be_bytes([pkt[next + 4], pkt[next + 5], pkt[next + 6], pkt[next + 7]]);
        let rdlen = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
        let rdata_start = next + 10;
        let rdata_end = rdata_start + rdlen;
        if rdata_end > pkt.len() {
            break;
        }
        min_ttl = min_ttl.min(ttl);
        let rdata = &pkt[rdata_start..rdata_end];
        match rtype {
            TYPE_A if rdlen == 4 => {
                displays.push(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]).to_string());
            }
            TYPE_AAAA if rdlen == 16 => {
                let mut arr = [0u8; 16];
                arr.copy_from_slice(rdata);
                displays.push(Ipv6Addr::from(arr).to_string());
            }
            TYPE_CNAME | TYPE_PTR | TYPE_NS => {
                if let Ok((name, _)) = decode_name(pkt, rdata_start) {
                    displays.push(name);
                }
            }
            TYPE_TXT if rdlen > 0 => {
                let l = rdata[0] as usize;
                if 1 + l <= rdlen {
                    displays.push(String::from_utf8_lossy(&rdata[1..1 + l]).into_owned());
                }
            }
            _ => displays.push(format!("{}:{}B", qtype_to_str(rtype), rdlen)),
        }
        offset = rdata_end;
    }
    let ttl_out = if min_ttl == u32::MAX { 60 } else { min_ttl.max(10) };
    let summary = if displays.is_empty() {
        format!("{} answer(s)", ancount)
    } else {
        displays.join(", ")
    };
    (ttl_out, summary)
}

fn parse_in_addr_arpa(qname: &str) -> Option<Ipv4Addr> {
    let prefix = qname.strip_suffix(".in-addr.arpa")?;
    let octets: Vec<u8> = prefix.split('.').filter_map(|p| p.parse().ok()).collect();
    if octets.len() == 4 {
        Some(Ipv4Addr::new(octets[3], octets[2], octets[1], octets[0]))
    } else {
        None
    }
}

/// Builds a standard DNS query wire packet for testing or API lookup.
pub fn build_dns_query_packet(txid: u16, qname: &str, qtype: u16) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&txid.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    encode_name(qname, &mut pkt);
    pkt.extend_from_slice(&qtype.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes()); // IN
    pkt
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DnsLookupResult {
    pub qname: String,
    pub qtype: String,
    pub rcode: u8,
    pub answers: Vec<String>,
    pub latency_us: u64,
}

pub async fn run_test_lookup(state: Arc<AppState>, qname: &str, qtype_str: &str) -> Result<DnsLookupResult> {
    let started = Instant::now();
    let qtype = str_to_qtype(qtype_str);
    let query_pkt = build_dns_query_packet(rand::random(), qname, qtype);
    let resp = process_dns_query(state, "127.0.0.1 (UI)".to_string(), &query_pkt).await?;
    let rcode = if resp.len() >= 4 { resp[3] & 0x0F } else { 2 };
    let (_, summary) = inspect_response_summary(&resp);
    let answers = if summary == "NXDOMAIN" || summary.starts_with("NOERROR") {
        vec![]
    } else {
        summary.split(", ").map(|s| s.to_string()).collect()
    };
    Ok(DnsLookupResult {
        qname: qname.to_string(),
        qtype: qtype_to_str(qtype).to_string(),
        rcode,
        answers,
        latency_us: started.elapsed().as_micros() as u64,
    })
}
