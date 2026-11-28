use crate::config::AppConfig;
use anyhow::{anyhow, Context, Result};
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use std::io::BufReader;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_rustls::TlsAcceptor;

pub fn cert_paths(cfg: &AppConfig) -> (PathBuf, PathBuf) {
    let cert_path = cfg
        .web_ui
        .tls_cert_path
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg.data_path().join("certs").join("server.crt"));

    let key_path = cfg
        .web_ui
        .tls_key_path
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg.data_path().join("certs").join("server.key"));

    (cert_path, key_path)
}

pub fn ensure_self_signed_cert(cfg: &AppConfig, force_regenerate: bool) -> Result<(PathBuf, PathBuf)> {
    let (cert_path, key_path) = cert_paths(cfg);
    if !force_regenerate && cert_path.is_file() && key_path.is_file() {
        return Ok((cert_path, key_path));
    }

    if let Some(parent) = cert_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, cfg.general.server_name.clone());
    params
        .distinguished_name
        .push(DnType::OrganizationName, "NetBork Portable Networking Suite");

    params
        .subject_alt_names
        .push(SanType::DnsName("localhost".try_into()?));
    params.subject_alt_names.push(SanType::DnsName(
        format!("netbork.{}", cfg.dns.local_domain.trim_matches('.')).try_into()?,
    ));
    params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)));

    if let Ok(ip) = cfg.general.advertise_ip.parse::<IpAddr>() {
        params.subject_alt_names.push(SanType::IpAddress(ip));
    }
    for iface in crate::net_utils::list_interfaces() {
        if iface.is_ipv4 && !iface.is_loopback {
            if let Ok(ip) = iface.ip.parse::<IpAddr>() {
                params.subject_alt_names.push(SanType::IpAddress(ip));
            }
        }
    }

    let key_pair = KeyPair::generate()?;
    let cert = params.self_signed(&key_pair)?;

    std::fs::write(&cert_path, cert.pem())?;
    std::fs::write(&key_path, key_pair.serialize_pem())?;

    Ok((cert_path, key_path))
}

pub fn build_tls_acceptor(cfg: &AppConfig) -> Result<TlsAcceptor> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (cert_path, key_path) = ensure_self_signed_cert(cfg, false)?;
    load_tls_acceptor(&cert_path, &key_path)
}

fn load_tls_acceptor(cert_path: &Path, key_path: &Path) -> Result<TlsAcceptor> {
    let cert_file = std::fs::File::open(cert_path)
        .with_context(|| format!("Failed to open TLS certificate {}", cert_path.display()))?;
    let mut cert_reader = BufReader::new(cert_file);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("Failed to parse PEM certificates")?;

    let key_file = std::fs::File::open(key_path)
        .with_context(|| format!("Failed to open TLS private key {}", key_path.display()))?;
    let mut key_reader = BufReader::new(key_file);
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
        .context("Failed to read PEM private key")?
        .ok_or_else(|| anyhow!("No private key found in {}", key_path.display()))?;

    let mut server_config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("Invalid TLS cert/key pair")?;
    server_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    Ok(TlsAcceptor::from(Arc::new(server_config)))
}
