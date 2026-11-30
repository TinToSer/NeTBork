//! Boot-storm load generator for a running NetBork server.
//!
//! Simulates hundreds of PXE clients booting at once: each "client" pulls a bootloader over
//! windowed TFTP and/or kernel + initrd over HTTP, then verifies the byte count. Prints per-phase
//! throughput and latency percentiles.
//!
//! ```text
//! cargo run --release --example netboot_loadtest -- \
//!     --host 127.0.0.1 --tftp-port 6969 --http-port 8000 \
//!     --tftp-clients 300 --tftp-file undionly.kpxe \
//!     --http-clients 200 --http-path netboot/images/<entry>/casper/vmlinuz
//! ```

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::Semaphore;
use tokio::time::timeout;

struct Args {
    host: String,
    tftp_port: u16,
    http_port: u16,
    tftp_clients: usize,
    tftp_file: String,
    tftp_blksize: usize,
    tftp_window: usize,
    http_clients: usize,
    http_paths: Vec<String>,
    max_inflight: usize,
}

fn parse_args() -> Args {
    let mut a = Args {
        host: "127.0.0.1".into(),
        tftp_port: 6969,
        http_port: 8000,
        tftp_clients: 0,
        tftp_file: "undionly.kpxe".into(),
        tftp_blksize: 1468,
        tftp_window: 8,
        http_clients: 0,
        http_paths: Vec::new(),
        max_inflight: 1024,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| panic!("missing value for {}", k));
        match k.as_str() {
            "--host" => a.host = v(),
            "--tftp-port" => a.tftp_port = v().parse().unwrap(),
            "--http-port" => a.http_port = v().parse().unwrap(),
            "--tftp-clients" => a.tftp_clients = v().parse().unwrap(),
            "--tftp-file" => a.tftp_file = v(),
            "--tftp-blksize" => a.tftp_blksize = v().parse().unwrap(),
            "--tftp-window" => a.tftp_window = v().parse().unwrap(),
            "--http-clients" => a.http_clients = v().parse().unwrap(),
            "--http-path" => a.http_paths.push(v()),
            "--max-inflight" => a.max_inflight = v().parse().unwrap(),
            other => panic!("unknown argument {}", other),
        }
    }
    a
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

fn report(name: &str, clients: usize, wall: Duration, mut lat: Vec<f64>, bytes: u64, failures: usize) {
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{:<5} clients={:<4} ok={:<4} failed={:<3} wall={:>7.2}s  aggregate={:>8.1} MiB/s  per-client p50={:.2}s p95={:.2}s max={:.2}s",
        name,
        clients,
        lat.len(),
        failures,
        wall.as_secs_f64(),
        bytes as f64 / (1024.0 * 1024.0) / wall.as_secs_f64().max(1e-9),
        pct(&lat, 0.50),
        pct(&lat, 0.95),
        lat.last().copied().unwrap_or(0.0),
    );
}

/// RFC 1350/2347/7440 client: blksize + tsize + windowsize, re-ACKs on gaps.
async fn tftp_fetch(server: SocketAddr, name: &str, blksize: usize, window: usize) -> Result<u64, String> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.map_err(|e| e.to_string())?;
    let mut rrq = vec![0u8, 1];
    rrq.extend_from_slice(
        format!("{}\0octet\0blksize\0{}\0tsize\00\0windowsize\0{}\0", name, blksize, window).as_bytes(),
    );
    let mut buf = vec![0u8; 4 + blksize + 64];
    let mut tid = None;
    for _ in 0..5 {
        sock.send_to(&rrq, server).await.map_err(|e| e.to_string())?;
        if let Ok(Ok((_, src))) = timeout(Duration::from_secs(3), sock.recv_from(&mut buf)).await {
            if u16::from_be_bytes([buf[0], buf[1]]) == 6 {
                tid = Some(src);
                break;
            }
            return Err(format!("unexpected opcode {}", u16::from_be_bytes([buf[0], buf[1]])));
        }
    }
    let tid = tid.ok_or("no OACK")?;
    sock.send_to(&[0, 4, 0, 0], tid).await.map_err(|e| e.to_string())?;

    let (mut expected, mut in_window, mut total) = (1u16, 0usize, 0u64);
    loop {
        let (n, src) = match timeout(Duration::from_secs(10), sock.recv_from(&mut buf)).await {
            Ok(Ok(v)) => v,
            _ => return Err(format!("stalled after {} bytes", total)),
        };
        if src != tid || u16::from_be_bytes([buf[0], buf[1]]) != 3 {
            continue;
        }
        let blk = u16::from_be_bytes([buf[2], buf[3]]);
        if blk != expected {
            let last = expected.wrapping_sub(1).to_be_bytes();
            let _ = sock.send_to(&[0, 4, last[0], last[1]], tid).await;
            in_window = 0;
            continue;
        }
        total += (n - 4) as u64;
        let is_last = n - 4 < blksize;
        in_window += 1;
        if in_window == window || is_last {
            let b = blk.to_be_bytes();
            let _ = sock.send_to(&[0, 4, b[0], b[1]], tid).await;
            in_window = 0;
        }
        expected = expected.wrapping_add(1);
        if is_last {
            return Ok(total);
        }
    }
}

#[tokio::main]
async fn main() {
    netbork::net_utils::raise_fd_limit();
    let a = parse_args();
    let gate = Arc::new(Semaphore::new(a.max_inflight));

    if a.tftp_clients > 0 {
        let server: SocketAddr = format!("{}:{}", a.host, a.tftp_port).parse().unwrap();
        let start = Instant::now();
        let tasks: Vec<_> = (0..a.tftp_clients)
            .map(|_| {
                let (file, gate) = (a.tftp_file.clone(), gate.clone());
                let (bs, win) = (a.tftp_blksize, a.tftp_window);
                tokio::spawn(async move {
                    let _p = gate.acquire_owned().await.unwrap();
                    let t = Instant::now();
                    tftp_fetch(server, &file, bs, win).await.map(|b| (b, t.elapsed().as_secs_f64()))
                })
            })
            .collect();
        let (mut lat, mut bytes, mut fails, mut sizes) = (Vec::new(), 0u64, 0usize, Vec::new());
        for t in tasks {
            match t.await.unwrap() {
                Ok((b, s)) => {
                    lat.push(s);
                    bytes += b;
                    sizes.push(b);
                }
                Err(e) => {
                    fails += 1;
                    eprintln!("tftp failure: {}", e);
                }
            }
        }
        sizes.dedup();
        report("TFTP", a.tftp_clients, start.elapsed(), lat, bytes, fails);
        if sizes.len() > 1 {
            eprintln!("WARNING: clients received differing sizes: {:?}", sizes);
        }
    }

    if a.http_clients > 0 && !a.http_paths.is_empty() {
        let client = reqwest::Client::builder().pool_max_idle_per_host(0).build().unwrap();
        let start = Instant::now();
        let tasks: Vec<_> = (0..a.http_clients)
            .map(|_| {
                let (client, gate) = (client.clone(), gate.clone());
                let urls: Vec<String> = a
                    .http_paths
                    .iter()
                    .map(|p| format!("http://{}:{}/{}", a.host, a.http_port, p.trim_start_matches('/')))
                    .collect();
                tokio::spawn(async move {
                    let _p = gate.acquire_owned().await.unwrap();
                    let t = Instant::now();
                    let mut total = 0u64;
                    for url in urls {
                        let mut resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
                        if !resp.status().is_success() {
                            return Err(format!("{} -> {}", url, resp.status()));
                        }
                        let expected = resp.content_length();
                        let mut got = 0u64;
                        while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
                            got += chunk.len() as u64;
                        }
                        if expected.is_some_and(|e| e != got) {
                            return Err(format!("{}: short body {} of {:?}", url, got, expected));
                        }
                        total += got;
                    }
                    Ok((total, t.elapsed().as_secs_f64()))
                })
            })
            .collect();
        let (mut lat, mut bytes, mut fails) = (Vec::new(), 0u64, 0usize);
        for t in tasks {
            match t.await.unwrap() {
                Ok((b, s)) => {
                    lat.push(s);
                    bytes += b;
                }
                Err(e) => {
                    fails += 1;
                    eprintln!("http failure: {}", e);
                }
            }
        }
        report("HTTP", a.http_clients, start.elapsed(), lat, bytes, fails);
    }
}
