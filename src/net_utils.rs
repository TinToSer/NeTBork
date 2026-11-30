use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkInterfaceInfo {
    pub name: String,
    pub ip: String,
    pub netmask: Option<String>,
    pub is_loopback: bool,
    pub is_ipv4: bool,
}

pub fn list_interfaces() -> Vec<NetworkInterfaceInfo> {
    let mut out = Vec::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            let is_loopback = iface.is_loopback();
            let (ip, netmask, is_ipv4) = match &iface.addr {
                if_addrs::IfAddr::V4(v4) => (
                    v4.ip.to_string(),
                    Some(v4.netmask.to_string()),
                    true,
                ),
                if_addrs::IfAddr::V6(v6) => (
                    v6.ip.to_string(),
                    Some(v6.netmask.to_string()),
                    false,
                ),
            };
            out.push(NetworkInterfaceInfo {
                name: iface.name,
                ip,
                netmask,
                is_loopback,
                is_ipv4,
            });
        }
    }
    out.sort_by(|a, b| {
        (a.is_loopback, !a.is_ipv4, &a.name, &a.ip)
            .cmp(&(b.is_loopback, !b.is_ipv4, &b.name, &b.ip))
    });
    out
}

/// Non-loopback, non-link-local IPv4 addresses of this host as `(ip, netmask, adapter name)`.
pub fn local_ipv4_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr, String)> {
    let mut out: Vec<(Ipv4Addr, Ipv4Addr, String)> = Vec::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = &iface.addr {
                if v4.ip.is_unspecified() || v4.ip.is_link_local() {
                    continue;
                }
                if !out.iter().any(|(ip, _, _)| *ip == v4.ip) {
                    out.push((v4.ip, v4.netmask, iface.name.clone()));
                }
            }
        }
    }
    out
}

pub fn detect_primary_ipv4() -> Option<Ipv4Addr> {
    // Prefer a real routed IPv4 via UDP connect trick (doesn't send packets)
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let IpAddr::V4(v4) = addr.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() {
                        return Some(v4);
                    }
                }
            }
        }
    }
    // Fallback to interface enumeration
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if !iface.is_loopback() {
                if let if_addrs::IfAddr::V4(v4) = iface.addr {
                    if !v4.ip.is_link_local() {
                        return Some(v4.ip);
                    }
                }
            }
        }
    }
    None
}

/// Safely resolves a user-supplied virtual path inside `root`, preventing directory traversal.
pub fn safe_join(root: &Path, req_path: &str) -> Result<PathBuf> {
    let cleaned = req_path.replace('\\', "/");
    let trimmed = cleaned.trim_start_matches('/');
    let mut result = root.to_path_buf();

    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.contains('\0') {
                    return Err(anyhow!("Invalid NUL byte in path"));
                }
                result.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if result == root {
                    return Err(anyhow!("Path escapes root directory"));
                }
                result.pop();
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(anyhow!("Absolute path components not allowed"));
            }
        }
    }

    // Verify canonicalized root containment when path exists
    if let Ok(canon_root) = std::fs::canonicalize(root) {
        if result.exists() {
            if let Ok(canon_target) = std::fs::canonicalize(&result) {
                if !canon_target.starts_with(&canon_root) {
                    return Err(anyhow!("Symlink escapes root directory"));
                }
            }
        }
    }

    Ok(result)
}

pub fn normalize_mac(mac: &str) -> Option<String> {
    let hex_only: String = mac
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_lowercase();
    if hex_only.len() != 12 {
        return None;
    }
    Some(format!(
        "{}:{}:{}:{}:{}:{}",
        &hex_only[0..2],
        &hex_only[2..4],
        &hex_only[4..6],
        &hex_only[6..8],
        &hex_only[8..10],
        &hex_only[10..12]
    ))
}

pub fn format_mac_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(6)
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn parse_mac_bytes(mac: &str) -> Option<[u8; 6]> {
    let norm = normalize_mac(mac)?;
    let mut out = [0u8; 6];
    for (i, part) in norm.split(':').enumerate() {
        out[i] = u8::from_str_radix(part, 16).ok()?;
    }
    Some(out)
}

pub fn guess_mime(path: &Path) -> String {
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}

/// Builds a cross-platform UDP socket with SO_REUSEADDR, high-throughput 8MB kernel buffers, and optional SO_BROADCAST.
pub fn bind_udp_socket(bind_addr: std::net::SocketAddr, broadcast: bool) -> Result<tokio::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let domain = match bind_addr {
        std::net::SocketAddr::V4(_) => Domain::IPV4,
        std::net::SocketAddr::V6(_) => Domain::IPV6,
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    if broadcast {
        sock.set_broadcast(true)?;
    }
    // Maximize kernel UDP burst buffers (8MB -> 2MB fallback) to absorb massive DHCP/DNS/TFTP storms with zero drops
    if sock.set_recv_buffer_size(8 * 1024 * 1024).is_err() {
        let _ = sock.set_recv_buffer_size(2 * 1024 * 1024);
    }
    if sock.set_send_buffer_size(8 * 1024 * 1024).is_err() {
        let _ = sock.set_send_buffer_size(2 * 1024 * 1024);
    }
    sock.set_nonblocking(true)?;
    sock.bind(&bind_addr.into())?;
    let std_sock: std::net::UdpSocket = sock.into();
    Ok(tokio::net::UdpSocket::from_std(std_sock)?)
}

/// Raises the soft open-file limit to the hard limit on Unix. Each concurrent HTTP client, TFTP
/// transfer (one UDP socket each) and open file costs a descriptor; the common 1024 soft default
/// can run out with a few hundred PXE clients booting at once.
#[cfg(unix)]
pub fn raise_fd_limit() {
    unsafe {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) == 0 && lim.rlim_cur < lim.rlim_max {
            let mut target = lim.rlim_max;
            // macOS rejects RLIM_INFINITY for NOFILE; cap at a sane value.
            if cfg!(target_os = "macos") {
                target = target.min(10_240);
            }
            if target <= lim.rlim_cur {
                return;
            }
            let wanted = libc::rlimit {
                rlim_cur: target,
                rlim_max: lim.rlim_max,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &wanted) == 0 {
                tracing::debug!("Raised open-file limit {} -> {}", lim.rlim_cur, target);
            }
        }
    }
}

#[cfg(not(unix))]
pub fn raise_fd_limit() {}
