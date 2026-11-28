use crate::config::FtpConfig;
use crate::net_utils::safe_join;
use crate::state::{ActiveTransfer, AppState};
use crate::supervisor::ServiceKind;
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::fs::OpenOptions;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use uuid::Uuid;

pub async fn run_ftp_server(
    state: Arc<AppState>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let cfg = state.config.read().await.ftp.clone();
    let bind_str = format!("{}:{}", cfg.bind_ip, cfg.port);
    let addr: SocketAddr = bind_str
        .parse()
        .with_context(|| format!("Invalid FTP bind address: {}", bind_str))?;

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind FTP server on {}", addr))?;
    let actual_addr = listener.local_addr()?;

    state
        .supervisor
        .set_running(ServiceKind::Ftp, actual_addr.to_string(), &state)
        .await;

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!("FTP accept error: {}", e);
                        continue;
                    }
                };
                let st = state.clone();
                tokio::spawn(async move {
                    st.counters.ftp_active_sessions.fetch_add(1, Ordering::Relaxed);
                    let _ = handle_ftp_session(st.clone(), stream, peer).await;
                    st.counters.ftp_active_sessions.fetch_sub(1, Ordering::Relaxed);
                });
            }
        }
    }

    Ok(())
}

enum DataChannel {
    Passive(TcpListener),
    Active(SocketAddr),
}

struct FtpSession {
    root_dir: PathBuf,
    cwd: String, // Always Unix-style starting with '/'
    username: Option<String>,
    authenticated: bool,
    read_only: bool,
    rest_offset: u64,
    rename_from: Option<PathBuf>,
    data_channel: Option<DataChannel>,
}

impl FtpSession {
    fn resolve_virtual(&self, arg: &str) -> String {
        let cleaned = arg.replace('\\', "/");
        let combined = if cleaned.starts_with('/') {
            cleaned
        } else if self.cwd == "/" {
            format!("/{}", cleaned)
        } else {
            format!("{}/{}", self.cwd, cleaned)
        };
        let mut parts: Vec<&str> = Vec::new();
        for seg in combined.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
        if parts.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", parts.join("/"))
        }
    }

    fn resolve_fs(&self, arg: &str) -> Result<(String, PathBuf)> {
        let virt = self.resolve_virtual(arg);
        let fs_path = safe_join(&self.root_dir, &virt)?;
        Ok((virt, fs_path))
    }

    async fn open_data_stream(&mut self) -> Result<TcpStream> {
        let ch = self
            .data_channel
            .take()
            .ok_or_else(|| anyhow!("No data connection established (use PASV/EPSV/PORT)"))?;
        match ch {
            DataChannel::Passive(listener) => {
                let (stream, _) = tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    listener.accept(),
                )
                .await
                .map_err(|_| anyhow!("Passive data connection timed out"))??;
                let _ = stream.set_nodelay(true);
                Ok(stream)
            }
            DataChannel::Active(addr) => {
                let stream = tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    TcpStream::connect(addr),
                )
                .await
                .map_err(|_| anyhow!("Active PORT connection timed out"))??;
                let _ = stream.set_nodelay(true);
                Ok(stream)
            }
        }
    }
}

async fn write_reply(writer: &mut tokio::net::tcp::OwnedWriteHalf, code: u16, msg: &str) -> Result<()> {
    let line = format!("{} {}\r\n", code, msg);
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

async fn handle_ftp_session(state: Arc<AppState>, stream: TcpStream, peer: SocketAddr) -> Result<()> {
    let local_ip = stream.local_addr().map(|a| a.ip()).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let _ = stream.set_nodelay(true);
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let cfg = state.config.read().await.ftp.clone();
    let mut session = FtpSession {
        root_dir: PathBuf::from(&cfg.root_dir),
        cwd: "/".to_string(),
        username: None,
        authenticated: false,
        read_only: cfg.read_only,
        rest_offset: 0,
        rename_from: None,
        data_channel: None,
    };

    write_reply(&mut writer, 220, "NetBork High-Performance FTP Server Ready").await?;

    let mut line = String::new();
    loop {
        line.clear();
        let n = match tokio::time::timeout(std::time::Duration::from_secs(300), reader.read_line(&mut line)).await {
            Ok(Ok(n)) => n,
            _ => break,
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            continue;
        }
        state.counters.ftp_commands.fetch_add(1, Ordering::Relaxed);

        let (cmd_raw, arg) = match trimmed.split_once(' ') {
            Some((c, a)) => (c, a.trim()),
            None => (trimmed, ""),
        };
        let cmd = cmd_raw.to_uppercase();

        let ftp_cfg = state.config.read().await.ftp.clone();

        match cmd.as_str() {
            "USER" => {
                session.username = Some(arg.to_string());
                if ftp_cfg.allow_anonymous && (arg.eq_ignore_ascii_case("anonymous") || arg.eq_ignore_ascii_case("ftp") || ftp_cfg.users.is_empty()) {
                    write_reply(&mut writer, 331, "Guest login ok, send password (or empty)").await?;
                } else {
                    write_reply(&mut writer, 331, "Password required").await?;
                }
            }
            "PASS" => {
                let user = session.username.clone().unwrap_or_default();
                if let Some(u) = ftp_cfg.users.iter().find(|u| u.username == user) {
                    if u.password == arg {
                        session.authenticated = true;
                        session.read_only = ftp_cfg.read_only || u.read_only;
                        if let Some(sub) = &u.home_subdir {
                            if let Ok(home) = safe_join(Path::new(&ftp_cfg.root_dir), sub) {
                                let _ = std::fs::create_dir_all(&home);
                                session.root_dir = home;
                            }
                        }
                        write_reply(&mut writer, 230, "User logged in").await?;
                    } else {
                        write_reply(&mut writer, 530, "Invalid credentials").await?;
                    }
                } else if ftp_cfg.allow_anonymous {
                    session.authenticated = true;
                    session.read_only = ftp_cfg.read_only;
                    write_reply(&mut writer, 230, "Anonymous access granted").await?;
                } else {
                    write_reply(&mut writer, 530, "Login incorrect").await?;
                }
            }
            "SYST" => write_reply(&mut writer, 215, "UNIX Type: L8").await?,
            "FEAT" => {
                let feat = "211-Features:\r\n UTF8\r\n SIZE\r\n MDTM\r\n PASV\r\n EPSV\r\n REST STREAM\r\n MLST type*;size*;modify*;perm*;\r\n MLSD\r\n TVFS\r\n211 End\r\n";
                writer.write_all(feat.as_bytes()).await?;
                writer.flush().await?;
            }
            "OPTS" => {
                if arg.to_uppercase().starts_with("UTF8") {
                    write_reply(&mut writer, 200, "UTF8 set to on").await?;
                } else {
                    write_reply(&mut writer, 200, "Option accepted").await?;
                }
            }
            "NOOP" => write_reply(&mut writer, 200, "NOOP ok").await?,
            "QUIT" => {
                write_reply(&mut writer, 221, "Goodbye").await?;
                break;
            }
            "TYPE" => {
                write_reply(&mut writer, 200, &format!("Type set to {}", arg.to_uppercase())).await?;
            }
            "MODE" => write_reply(&mut writer, 200, "Mode set to S").await?,
            "STRU" => write_reply(&mut writer, 200, "Structure set to F").await?,
            _ if !session.authenticated && !ftp_cfg.allow_anonymous => {
                write_reply(&mut writer, 530, "Please login with USER and PASS").await?;
            }
            "PWD" | "XPWD" => {
                write_reply(&mut writer, 257, &format!("\"{}\" is current directory", session.cwd)).await?;
            }
            "CWD" | "XCWD" => match session.resolve_fs(arg) {
                Ok((virt, path)) if path.is_dir() => {
                    session.cwd = virt;
                    write_reply(&mut writer, 250, "Directory successfully changed").await?;
                }
                _ => write_reply(&mut writer, 550, "Failed to change directory").await?,
            },
            "CDUP" | "XCUP" => {
                let virt = session.resolve_virtual("..");
                session.cwd = virt;
                write_reply(&mut writer, 250, "Directory successfully changed").await?;
            }
            "PASV" => match bind_passive_listener(&ftp_cfg, local_ip).await {
                Ok((listener, adv_ip, port)) => {
                    session.data_channel = Some(DataChannel::Passive(listener));
                    let o = adv_ip.octets();
                    write_reply(
                        &mut writer,
                        227,
                        &format!(
                            "Entering Passive Mode ({},{},{},{},{},{})",
                            o[0],
                            o[1],
                            o[2],
                            o[3],
                            port >> 8,
                            port & 0xFF
                        ),
                    )
                    .await?;
                }
                Err(e) => write_reply(&mut writer, 425, &format!("Cannot open passive socket: {}", e)).await?,
            },
            "EPSV" => match bind_passive_listener(&ftp_cfg, local_ip).await {
                Ok((listener, _, port)) => {
                    session.data_channel = Some(DataChannel::Passive(listener));
                    write_reply(&mut writer, 229, &format!("Entering Extended Passive Mode (|||{}|)", port)).await?;
                }
                Err(e) => write_reply(&mut writer, 425, &format!("Cannot open EPSV socket: {}", e)).await?,
            },
            "PORT" => {
                let nums: Vec<u8> = arg.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                if nums.len() == 6 {
                    let ip = Ipv4Addr::new(nums[0], nums[1], nums[2], nums[3]);
                    let port = ((nums[4] as u16) << 8) | (nums[5] as u16);
                    session.data_channel = Some(DataChannel::Active(SocketAddr::new(IpAddr::V4(ip), port)));
                    write_reply(&mut writer, 200, "PORT command successful").await?;
                } else {
                    write_reply(&mut writer, 501, "Syntax error in PORT parameters").await?;
                }
            }
            "REST" => {
                if let Ok(off) = arg.parse::<u64>() {
                    session.rest_offset = off;
                    write_reply(&mut writer, 350, &format!("Restarting at {}", off)).await?;
                } else {
                    write_reply(&mut writer, 501, "Invalid REST offset").await?;
                }
            }
            "SIZE" => match session.resolve_fs(arg) {
                Ok((_, path)) if path.is_file() => match tokio::fs::metadata(&path).await {
                    Ok(m) => write_reply(&mut writer, 213, &m.len().to_string()).await?,
                    Err(_) => write_reply(&mut writer, 550, "Could not get file size").await?,
                },
                _ => write_reply(&mut writer, 550, "File not found").await?,
            },
            "MDTM" => match session.resolve_fs(arg) {
                Ok((_, path)) if path.exists() => match tokio::fs::metadata(&path).await {
                    Ok(m) => {
                        let dt: DateTime<Utc> = m.modified().map(DateTime::<Utc>::from).unwrap_or_else(|_| Utc::now());
                        write_reply(&mut writer, 213, &dt.format("%Y%m%d%H%M%S").to_string()).await?;
                    }
                    Err(_) => write_reply(&mut writer, 550, "Could not read modification time").await?,
                },
                _ => write_reply(&mut writer, 550, "File not found").await?,
            },
            "LIST" | "NLST" | "MLSD" => {
                let clean_arg = arg
                    .split_whitespace()
                    .filter(|t| !t.starts_with('-'))
                    .collect::<Vec<_>>()
                    .join(" ");
                let target_arg = if clean_arg.is_empty() { "." } else { &clean_arg };
                let (_, dir_path) = match session.resolve_fs(target_arg) {
                    Ok(v) => v,
                    Err(_) => {
                        write_reply(&mut writer, 550, "Invalid path").await?;
                        continue;
                    }
                };
                write_reply(&mut writer, 150, "Opening data connection for directory listing").await?;
                let mut data_stream = match session.open_data_stream().await {
                    Ok(s) => s,
                    Err(e) => {
                        write_reply(&mut writer, 425, &format!("Data connection failed: {}", e)).await?;
                        continue;
                    }
                };

                let mut listing = String::new();
                if dir_path.is_dir() {
                    if let Ok(mut rd) = tokio::fs::read_dir(&dir_path).await {
                        while let Ok(Some(ent)) = rd.next_entry().await {
                            let name = ent.file_name().to_string_lossy().into_owned();
                            if let Ok(meta) = ent.metadata().await {
                                match cmd.as_str() {
                                    "NLST" => listing.push_str(&format!("{}\r\n", name)),
                                    "MLSD" => listing.push_str(&format_mlsd_entry(&name, &meta)),
                                    _ => listing.push_str(&format_unix_list_entry(&name, &meta)),
                                }
                            }
                        }
                    }
                } else if dir_path.is_file() {
                    if let Ok(meta) = tokio::fs::metadata(&dir_path).await {
                        let name = dir_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        match cmd.as_str() {
                            "NLST" => listing.push_str(&format!("{}\r\n", name)),
                            "MLSD" => listing.push_str(&format_mlsd_entry(&name, &meta)),
                            _ => listing.push_str(&format_unix_list_entry(&name, &meta)),
                        }
                    }
                }
                let _ = data_stream.write_all(listing.as_bytes()).await;
                let _ = data_stream.shutdown().await;
                write_reply(&mut writer, 226, "Directory send OK").await?;
            }
            "MLST" => {
                let target_arg = if arg.is_empty() { "." } else { arg };
                match session.resolve_fs(target_arg) {
                    Ok((virt, path)) if path.exists() => {
                        if let Ok(meta) = tokio::fs::metadata(&path).await {
                            let line = format_mlsd_entry(&virt, &meta);
                            let resp = format!("250-Listing {}\r\n {}250 End\r\n", virt, line);
                            writer.write_all(resp.as_bytes()).await?;
                            writer.flush().await?;
                        } else {
                            write_reply(&mut writer, 550, "Stat failed").await?;
                        }
                    }
                    _ => write_reply(&mut writer, 550, "Not found").await?,
                }
            }
            "RETR" => {
                let (virt, path) = match session.resolve_fs(arg) {
                    Ok(v) if v.1.is_file() => v,
                    _ => {
                        write_reply(&mut writer, 550, "File not found").await?;
                        continue;
                    }
                };
                let offset = std::mem::take(&mut session.rest_offset);
                let mut file = match tokio::fs::File::open(&path).await {
                    Ok(f) => f,
                    Err(_) => {
                        write_reply(&mut writer, 550, "Failed to open file").await?;
                        continue;
                    }
                };
                let total_size = file.metadata().await.map(|m| m.len()).ok();
                if offset > 0 {
                    let _ = file.seek(std::io::SeekFrom::Start(offset)).await;
                }
                write_reply(&mut writer, 150, &format!("Opening binary data connection for {}", virt)).await?;
                let mut data_stream = match session.open_data_stream().await {
                    Ok(s) => s,
                    Err(e) => {
                        write_reply(&mut writer, 425, &format!("Data connection failed: {}", e)).await?;
                        continue;
                    }
                };
                let tid = Uuid::new_v4().to_string();
                state
                    .register_transfer(ActiveTransfer {
                        id: tid.clone(),
                        protocol: "FTP".to_string(),
                        client: peer.ip().to_string(),
                        direction: "download".to_string(),
                        filename: virt.clone(),
                        bytes_transferred: 0,
                        total_bytes: total_size,
                        started_at: Utc::now(),
                    })
                    .await;

                let mut buf = vec![0u8; 64 * 1024];
                let mut sent = 0u64;
                let mut transfer_ok = true;
                loop {
                    match file.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if data_stream.write_all(&buf[..n]).await.is_err() {
                                transfer_ok = false;
                                break;
                            }
                            sent += n as u64;
                            state.counters.bytes_tx.fetch_add(n as u64, Ordering::Relaxed);
                        }
                        Err(_) => {
                            transfer_ok = false;
                            break;
                        }
                    }
                }
                let _ = data_stream.shutdown().await;
                state.finish_transfer(&tid).await;
                if transfer_ok {
                    state
                        .emit_event("ftp", "info", Some(peer.ip().to_string()), format!("RETR {} ({} bytes)", virt, sent))
                        .await;
                    write_reply(&mut writer, 226, "Transfer complete").await?;
                } else {
                    write_reply(&mut writer, 426, "Connection closed; transfer aborted").await?;
                }
            }
            "STOR" | "APPE" => {
                if session.read_only {
                    write_reply(&mut writer, 550, "Permission denied (read-only)").await?;
                    continue;
                }
                let (virt, path) = match session.resolve_fs(arg) {
                    Ok(v) => v,
                    Err(_) => {
                        write_reply(&mut writer, 550, "Invalid path").await?;
                        continue;
                    }
                };
                if let Some(p) = path.parent() {
                    let _ = tokio::fs::create_dir_all(p).await;
                }
                let offset = std::mem::take(&mut session.rest_offset);
                let mut opts = OpenOptions::new();
                opts.create(true).write(true);
                if cmd == "APPE" {
                    opts.append(true);
                } else if offset == 0 {
                    opts.truncate(true);
                }
                let mut file = match opts.open(&path).await {
                    Ok(f) => f,
                    Err(e) => {
                        write_reply(&mut writer, 550, &format!("Cannot create file: {}", e)).await?;
                        continue;
                    }
                };
                if cmd == "STOR" && offset > 0 {
                    let _ = file.seek(std::io::SeekFrom::Start(offset)).await;
                }
                write_reply(&mut writer, 150, &format!("Ok to send data for {}", virt)).await?;
                let mut data_stream = match session.open_data_stream().await {
                    Ok(s) => s,
                    Err(e) => {
                        write_reply(&mut writer, 425, &format!("Data connection failed: {}", e)).await?;
                        continue;
                    }
                };
                let tid = Uuid::new_v4().to_string();
                state
                    .register_transfer(ActiveTransfer {
                        id: tid.clone(),
                        protocol: "FTP".to_string(),
                        client: peer.ip().to_string(),
                        direction: "upload".to_string(),
                        filename: virt.clone(),
                        bytes_transferred: 0,
                        total_bytes: None,
                        started_at: Utc::now(),
                    })
                    .await;
                let mut buf = vec![0u8; 64 * 1024];
                let mut received = 0u64;
                let mut ok = true;
                loop {
                    match data_stream.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if file.write_all(&buf[..n]).await.is_err() {
                                ok = false;
                                break;
                            }
                            received += n as u64;
                            state.counters.bytes_rx.fetch_add(n as u64, Ordering::Relaxed);
                        }
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                let _ = file.flush().await;
                state.finish_transfer(&tid).await;
                if ok {
                    state
                        .emit_event("ftp", "info", Some(peer.ip().to_string()), format!("STOR {} ({} bytes)", virt, received))
                        .await;
                    write_reply(&mut writer, 226, "Transfer complete").await?;
                } else {
                    write_reply(&mut writer, 451, "Error writing file").await?;
                }
            }
            "DELE" => {
                if session.read_only {
                    write_reply(&mut writer, 550, "Permission denied").await?;
                    continue;
                }
                match session.resolve_fs(arg) {
                    Ok((_, p)) if p.is_file() => match tokio::fs::remove_file(&p).await {
                        Ok(()) => write_reply(&mut writer, 250, "File deleted").await?,
                        Err(e) => write_reply(&mut writer, 550, &format!("Delete failed: {}", e)).await?,
                    },
                    _ => write_reply(&mut writer, 550, "File not found").await?,
                }
            }
            "MKD" | "XMKD" => {
                if session.read_only {
                    write_reply(&mut writer, 550, "Permission denied").await?;
                    continue;
                }
                match session.resolve_fs(arg) {
                    Ok((virt, p)) => match tokio::fs::create_dir_all(&p).await {
                        Ok(()) => write_reply(&mut writer, 257, &format!("\"{}\" created", virt)).await?,
                        Err(e) => write_reply(&mut writer, 550, &format!("MKD failed: {}", e)).await?,
                    },
                    Err(_) => write_reply(&mut writer, 550, "Invalid path").await?,
                }
            }
            "RMD" | "XRMD" => {
                if session.read_only {
                    write_reply(&mut writer, 550, "Permission denied").await?;
                    continue;
                }
                match session.resolve_fs(arg) {
                    Ok((_, p)) if p.is_dir() && p != session.root_dir => {
                        match tokio::fs::remove_dir_all(&p).await {
                            Ok(()) => write_reply(&mut writer, 250, "Directory removed").await?,
                            Err(e) => write_reply(&mut writer, 550, &format!("RMD failed: {}", e)).await?,
                        }
                    }
                    _ => write_reply(&mut writer, 550, "Cannot remove directory").await?,
                }
            }
            "RNFR" => {
                if session.read_only {
                    write_reply(&mut writer, 550, "Permission denied").await?;
                    continue;
                }
                match session.resolve_fs(arg) {
                    Ok((_, p)) if p.exists() => {
                        session.rename_from = Some(p);
                        write_reply(&mut writer, 350, "Ready for RNTO").await?;
                    }
                    _ => write_reply(&mut writer, 550, "File not found").await?,
                }
            }
            "RNTO" => {
                if session.read_only {
                    write_reply(&mut writer, 550, "Permission denied").await?;
                    continue;
                }
                let src = match session.rename_from.take() {
                    Some(p) => p,
                    None => {
                        write_reply(&mut writer, 503, "RNFR required first").await?;
                        continue;
                    }
                };
                match session.resolve_fs(arg) {
                    Ok((_, dst)) => match tokio::fs::rename(&src, &dst).await {
                        Ok(()) => write_reply(&mut writer, 250, "Rename successful").await?,
                        Err(e) => write_reply(&mut writer, 550, &format!("Rename failed: {}", e)).await?,
                    },
                    Err(_) => write_reply(&mut writer, 550, "Invalid target path").await?,
                }
            }
            _ => {
                write_reply(&mut writer, 502, &format!("Command '{}' not implemented", cmd)).await?;
            }
        }
    }
    Ok(())
}

async fn bind_passive_listener(cfg: &FtpConfig, local_ip: IpAddr) -> Result<(TcpListener, Ipv4Addr, u16)> {
    let adv_ip = if local_ip.is_loopback() {
        Ipv4Addr::LOCALHOST
    } else if let Ok(v4) = cfg.pasv_advertise_ip.parse::<Ipv4Addr>() {
        v4
    } else if let IpAddr::V4(v4) = local_ip {
        v4
    } else {
        Ipv4Addr::LOCALHOST
    };

    let start = cfg.pasv_port_start.min(cfg.pasv_port_end);
    let end = cfg.pasv_port_start.max(cfg.pasv_port_end);
    for port in start..=end {
        if let Ok(listener) = TcpListener::bind((cfg.bind_ip.as_str(), port)).await {
            let actual = listener.local_addr()?.port();
            return Ok((listener, adv_ip, actual));
        }
    }
    let listener = TcpListener::bind((cfg.bind_ip.as_str(), 0)).await?;
    let actual = listener.local_addr()?.port();
    Ok((listener, adv_ip, actual))
}

fn format_unix_list_entry(name: &str, meta: &std::fs::Metadata) -> String {
    let is_dir = meta.is_dir();
    let perms = if is_dir { "drwxr-xr-x" } else { "-rw-r--r--" };
    let size = if is_dir { 0 } else { meta.len() };
    let dt: DateTime<Utc> = meta
        .modified()
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(|_| Utc::now());
    let date_str = dt.format("%b %e %H:%M").to_string();
    format!("{} 1 netbork netbork {:>12} {} {}\r\n", perms, size, date_str, name)
}

fn format_mlsd_entry(name: &str, meta: &std::fs::Metadata) -> String {
    let is_dir = meta.is_dir();
    let ftype = if is_dir { "dir" } else { "file" };
    let perm = if is_dir { "elcm" } else { "rwadf" };
    let dt: DateTime<Utc> = meta
        .modified()
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(|_| Utc::now());
    let modify = dt.format("%Y%m%d%H%M%S").to_string();
    format!("type={};size={};modify={};perm={}; {}\r\n", ftype, meta.len(), modify, perm, name)
}
