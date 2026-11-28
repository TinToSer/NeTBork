use crate::config::AppConfig;
use crate::net_utils::{bind_udp_socket, safe_join};
use crate::state::{ActiveTransfer, AppState};
use crate::supervisor::ServiceKind;
use anyhow::{Context, Result};
use chrono::Utc;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::fs::OpenOptions;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use uuid::Uuid;

const OP_RRQ: u16 = 1;
const OP_WRQ: u16 = 2;
const OP_DATA: u16 = 3;
const OP_ACK: u16 = 4;
const OP_ERROR: u16 = 5;
const OP_OACK: u16 = 6;

pub async fn run_tftp_server(
    state: Arc<AppState>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let cfg = state.config.read().await.tftp.clone();
    let bind_str = format!("{}:{}", cfg.bind_ip, cfg.port);
    let addr: SocketAddr = bind_str
        .parse()
        .with_context(|| format!("Invalid TFTP bind address: {}", bind_str))?;

    let socket = bind_udp_socket(addr, false)
        .with_context(|| format!("Failed to bind TFTP UDP server on {}", addr))?;
    let actual_addr = socket.local_addr()?;

    state
        .supervisor
        .set_running(ServiceKind::Tftp, actual_addr.to_string(), &state)
        .await;

    let mut buf = vec![0u8; 2048];
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            recv = socket.recv_from(&mut buf) => {
                let (len, peer) = match recv {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!("TFTP recv error: {}", e);
                        continue;
                    }
                };
                if len < 4 {
                    continue;
                }
                let packet = buf[..len].to_vec();
                let st = state.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_tftp_request(st, peer, &packet).await {
                        tracing::debug!("TFTP transfer error for {}: {:#}", peer, e);
                    }
                });
            }
        }
    }

    Ok(())
}

fn parse_rq_packet(packet: &[u8]) -> Option<(u16, String, String, HashMap<String, String>)> {
    if packet.len() < 4 {
        return None;
    }
    let opcode = u16::from_be_bytes([packet[0], packet[1]]);
    if opcode != OP_RRQ && opcode != OP_WRQ {
        return None;
    }
    let mut parts = packet[2..].split(|&b| b == 0);
    let filename = String::from_utf8_lossy(parts.next()?).into_owned();
    let mode = String::from_utf8_lossy(parts.next()?).to_lowercase();
    let mut opts = HashMap::new();
    while let (Some(k), Some(v)) = (parts.next(), parts.next()) {
        if k.is_empty() {
            break;
        }
        opts.insert(
            String::from_utf8_lossy(k).to_lowercase(),
            String::from_utf8_lossy(v).to_lowercase(),
        );
    }
    Some((opcode, filename, mode, opts))
}

fn resolve_tftp_read_path(cfg: &AppConfig, req_name: &str) -> Option<PathBuf> {
    let cleaned = req_name.replace('\\', "/").trim_start_matches('/').to_string();
    // 1. Primary TFTP root
    if let Ok(p) = safe_join(Path::new(&cfg.tftp.root_dir), &cleaned) {
        if p.is_file() {
            return Some(p);
        }
    }
    // 2. NetBoot bootloaders directory (allows PXE to request `undionly.kpxe`, `ipxe.efi`, `wimboot`, etc.)
    let stripped_boot = cleaned.strip_prefix("bootloaders/").unwrap_or(&cleaned);
    if let Ok(p) = safe_join(&cfg.bootloaders_dir(), stripped_boot) {
        if p.is_file() {
            return Some(p);
        }
    }
    // 3. Fallback to HTTP file root for seamless shared NetBoot / WDS files
    if let Ok(p) = safe_join(Path::new(&cfg.http_files.root_dir), &cleaned) {
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

async fn send_error(sock: &UdpSocket, peer: SocketAddr, code: u16, msg: &str) {
    let mut pkt = Vec::with_capacity(5 + msg.len());
    pkt.extend_from_slice(&OP_ERROR.to_be_bytes());
    pkt.extend_from_slice(&code.to_be_bytes());
    pkt.extend_from_slice(msg.as_bytes());
    pkt.push(0);
    let _ = sock.send_to(&pkt, peer).await;
}

async fn handle_tftp_request(state: Arc<AppState>, peer: SocketAddr, packet: &[u8]) -> Result<()> {
    let Some((opcode, filename, _mode, opts)) = parse_rq_packet(packet) else {
        return Ok(());
    };

    let cfg = state.config.read().await.clone();
    // Bind ephemeral UDP TID socket per RFC 1350
    let bind_ip = if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let sock = UdpSocket::bind(bind_ip).await?;

    let mut blksize: usize = 512;
    let mut timeout_secs: u64 = cfg.tftp.timeout_secs.max(1) as u64;
    let mut windowsize: usize = 1;
    let mut ack_opts: Vec<(String, String)> = Vec::new();

    if let Some(bs) = opts.get("blksize").and_then(|v| v.parse::<usize>().ok()) {
        let negotiated = bs.clamp(8, cfg.tftp.max_blksize.clamp(512, 65464) as usize);
        blksize = negotiated;
        ack_opts.push(("blksize".to_string(), negotiated.to_string()));
    }
    if let Some(to) = opts.get("timeout").and_then(|v| v.parse::<u64>().ok()) {
        let negotiated = to.clamp(1, 255);
        timeout_secs = negotiated;
        ack_opts.push(("timeout".to_string(), negotiated.to_string()));
    }
    if let Some(ws) = opts.get("windowsize").and_then(|v| v.parse::<usize>().ok()) {
        let negotiated = ws.clamp(1, cfg.tftp.max_windowsize.clamp(1, 64) as usize);
        windowsize = negotiated;
        ack_opts.push(("windowsize".to_string(), negotiated.to_string()));
    }

    state.counters.tftp_transfers.fetch_add(1, Ordering::Relaxed);

    if opcode == OP_RRQ {
        let Some(path) = resolve_tftp_read_path(&cfg, &filename) else {
            send_error(&sock, peer, 1, "File not found").await;
            state
                .emit_event(
                    "tftp",
                    "warn",
                    Some(peer.ip().to_string()),
                    format!("RRQ '{}' not found", filename),
                )
                .await;
            return Ok(());
        };

        let mut file = tokio::fs::File::open(&path).await?;
        let file_size = file.metadata().await?.len();

        if opts.contains_key("tsize") {
            ack_opts.push(("tsize".to_string(), file_size.to_string()));
        }

        // Send OACK if any RFC 2347 options were negotiated
        if !ack_opts.is_empty() {
            let mut oack = Vec::new();
            oack.extend_from_slice(&OP_OACK.to_be_bytes());
            for (k, v) in &ack_opts {
                oack.extend_from_slice(k.as_bytes());
                oack.push(0);
                oack.extend_from_slice(v.as_bytes());
                oack.push(0);
            }
            let mut ack_buf = [0u8; 512];
            let mut oack_ok = false;
            for _ in 0..=cfg.tftp.max_retries {
                sock.send_to(&oack, peer).await?;
                match tokio::time::timeout(Duration::from_secs(timeout_secs), sock.recv_from(&mut ack_buf)).await {
                    Ok(Ok((n, src))) if src == peer && n >= 4 => {
                        let op = u16::from_be_bytes([ack_buf[0], ack_buf[1]]);
                        let blk = u16::from_be_bytes([ack_buf[2], ack_buf[3]]);
                        if op == OP_ACK && blk == 0 {
                            oack_ok = true;
                            break;
                        } else if op == OP_ERROR {
                            // Standard PXE tsize probe: client sends OACK-abort error right after receiving tsize!
                            return Ok(());
                        }
                    }
                    _ => continue,
                }
            }
            if !oack_ok {
                return Ok(());
            }
        }

        let tid = Uuid::new_v4().to_string();
        state
            .register_transfer(ActiveTransfer {
                id: tid.clone(),
                protocol: "TFTP".to_string(),
                client: peer.ip().to_string(),
                direction: "download".to_string(),
                filename: filename.clone(),
                bytes_transferred: 0,
                total_bytes: Some(file_size),
                started_at: Utc::now(),
            })
            .await;

        let total_blocks = (file_size / blksize as u64) + 1; // Always terminates with < blksize packet
        let mut next_block_idx: u64 = 0; // 0-based index; wire block num = ((idx + 1) & 0xFFFF) as u16
        let mut ack_buf = [0u8; 512];
        let mut bytes_sent_total = 0u64;

        'transfer: while next_block_idx < total_blocks {
            let win_count = (windowsize as u64).min(total_blocks - next_block_idx) as usize;
            let mut window_packets: Vec<(u16, Vec<u8>)> = Vec::with_capacity(win_count);

            file.seek(std::io::SeekFrom::Start(next_block_idx * blksize as u64)).await?;
            for i in 0..win_count {
                let idx = next_block_idx + i as u64;
                let wire_blk = ((idx + 1) & 0xFFFF) as u16;
                let mut pkt = vec![0u8; 4 + blksize];
                pkt[0..2].copy_from_slice(&OP_DATA.to_be_bytes());
                pkt[2..4].copy_from_slice(&wire_blk.to_be_bytes());

                let mut read_total = 0usize;
                while read_total < blksize {
                    let n = file.read(&mut pkt[4 + read_total..]).await?;
                    if n == 0 {
                        break;
                    }
                    read_total += n;
                }
                pkt.truncate(4 + read_total);
                window_packets.push((wire_blk, pkt));
            }

            let last_wire_blk = window_packets.last().unwrap().0;
            let mut acked = false;
            for _attempt in 0..=cfg.tftp.max_retries {
                for (_, pkt) in &window_packets {
                    sock.send_to(pkt, peer).await?;
                }
                // Wait for ACK for last_wire_blk (or partial ACK inside window)
                let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
                loop {
                    let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    match tokio::time::timeout(rem, sock.recv_from(&mut ack_buf)).await {
                        Ok(Ok((n, src))) if src == peer && n >= 4 => {
                            let op = u16::from_be_bytes([ack_buf[0], ack_buf[1]]);
                            let ack_blk = u16::from_be_bytes([ack_buf[2], ack_buf[3]]);
                            if op == OP_ERROR {
                                break 'transfer;
                            }
                            if op == OP_ACK {
                                if ack_blk == last_wire_blk {
                                    let chunk_bytes: u64 = window_packets.iter().map(|(_, p)| (p.len() - 4) as u64).sum();
                                    bytes_sent_total += chunk_bytes;
                                    state.counters.bytes_tx.fetch_add(chunk_bytes, Ordering::Relaxed);
                                    next_block_idx += win_count as u64;
                                    acked = true;
                                    break;
                                } else if let Some(pos) = window_packets.iter().position(|(b, _)| *b == ack_blk) {
                                    let advance = pos + 1;
                                    let chunk_bytes: u64 = window_packets[..advance].iter().map(|(_, p)| (p.len() - 4) as u64).sum();
                                    bytes_sent_total += chunk_bytes;
                                    state.counters.bytes_tx.fetch_add(chunk_bytes, Ordering::Relaxed);
                                    next_block_idx += advance as u64;
                                    acked = true;
                                    break;
                                }
                            }
                        }
                        _ => break,
                    }
                }
                if acked {
                    break;
                }
            }
            if !acked {
                break;
            }
        }

        state.finish_transfer(&tid).await;
        state
            .emit_event(
                "tftp",
                "info",
                Some(peer.ip().to_string()),
                format!(
                    "RRQ '{}' completed ({} bytes, blksize={}, window={})",
                    filename, bytes_sent_total, blksize, windowsize
                ),
            )
            .await;
    } else if opcode == OP_WRQ {
        if !cfg.tftp.allow_write {
            send_error(&sock, peer, 2, "TFTP write access disabled").await;
            return Ok(());
        }
        let target = match safe_join(Path::new(&cfg.tftp.root_dir), &filename) {
            Ok(p) => p,
            Err(_) => {
                send_error(&sock, peer, 2, "Access violation").await;
                return Ok(());
            }
        };
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&target)
            .await?;

        if !ack_opts.is_empty() {
            let mut oack = Vec::new();
            oack.extend_from_slice(&OP_OACK.to_be_bytes());
            for (k, v) in &ack_opts {
                oack.extend_from_slice(k.as_bytes());
                oack.push(0);
                oack.extend_from_slice(v.as_bytes());
                oack.push(0);
            }
            sock.send_to(&oack, peer).await?;
        } else {
            let ack0 = [0, OP_ACK as u8, 0, 0];
            sock.send_to(&ack0, peer).await?;
        }

        let mut expected_blk: u16 = 1;
        let mut data_buf = vec![0u8; 4 + blksize];
        let mut total_rx = 0u64;

        loop {
            match tokio::time::timeout(Duration::from_secs(timeout_secs), sock.recv_from(&mut data_buf)).await {
                Ok(Ok((n, src))) if src == peer && n >= 4 => {
                    let op = u16::from_be_bytes([data_buf[0], data_buf[1]]);
                    let blk = u16::from_be_bytes([data_buf[2], data_buf[3]]);
                    if op == OP_DATA && blk == expected_blk {
                        let payload = &data_buf[4..n];
                        file.write_all(payload).await?;
                        total_rx += payload.len() as u64;
                        state.counters.bytes_rx.fetch_add(payload.len() as u64, Ordering::Relaxed);
                        let ack = [
                            (OP_ACK >> 8) as u8,
                            (OP_ACK & 0xFF) as u8,
                            (blk >> 8) as u8,
                            (blk & 0xFF) as u8,
                        ];
                        sock.send_to(&ack, peer).await?;
                        expected_blk = expected_blk.wrapping_add(1);
                        if payload.len() < blksize {
                            break;
                        }
                    } else if op == OP_DATA && blk == expected_blk.wrapping_sub(1) {
                        // Duplicate data packet, re-ACK
                        let ack = [
                            (OP_ACK >> 8) as u8,
                            (OP_ACK & 0xFF) as u8,
                            (blk >> 8) as u8,
                            (blk & 0xFF) as u8,
                        ];
                        sock.send_to(&ack, peer).await?;
                    } else if op == OP_ERROR {
                        break;
                    }
                }
                _ => break,
            }
        }
        let _ = file.flush().await;
        state
            .emit_event(
                "tftp",
                "info",
                Some(peer.ip().to_string()),
                format!("WRQ '{}' completed ({} bytes)", filename, total_rx),
            )
            .await;
    }

    Ok(())
}
