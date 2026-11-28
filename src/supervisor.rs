use crate::state::{AppState, WsBroadcastMsg};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{watch, RwLock};
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    HttpFiles,
    HttpsFiles,
    Ftp,
    Tftp,
    Dns,
    Dhcp,
    ProxyDhcp,
}

impl ServiceKind {
    pub fn all() -> &'static [ServiceKind] {
        &[
            ServiceKind::HttpFiles,
            ServiceKind::HttpsFiles,
            ServiceKind::Ftp,
            ServiceKind::Tftp,
            ServiceKind::Dns,
            ServiceKind::Dhcp,
            ServiceKind::ProxyDhcp,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ServiceKind::HttpFiles => "http_files",
            ServiceKind::HttpsFiles => "https_files",
            ServiceKind::Ftp => "ftp",
            ServiceKind::Tftp => "tftp",
            ServiceKind::Dns => "dns",
            ServiceKind::Dhcp => "dhcp",
            ServiceKind::ProxyDhcp => "proxy_dhcp",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            ServiceKind::HttpFiles => "HTTP + WebDAV File Server",
            ServiceKind::HttpsFiles => "HTTPS + WebDAV (TLS)",
            ServiceKind::Ftp => "FTP Server",
            ServiceKind::Tftp => "TFTP Server",
            ServiceKind::Dns => "DNS Server (UDP/TCP)",
            ServiceKind::Dhcp => "DHCPv4 Server",
            ServiceKind::ProxyDhcp => "ProxyDHCP (PXE)",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "http_files" | "http" => Some(ServiceKind::HttpFiles),
            "https_files" | "https" => Some(ServiceKind::HttpsFiles),
            "ftp" => Some(ServiceKind::Ftp),
            "tftp" => Some(ServiceKind::Tftp),
            "dns" => Some(ServiceKind::Dns),
            "dhcp" => Some(ServiceKind::Dhcp),
            "proxy_dhcp" | "proxydhcp" => Some(ServiceKind::ProxyDhcp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceRunState {
    Stopped,
    Starting,
    Running,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub id: ServiceKind,
    pub name: String,
    pub state: ServiceRunState,
    pub bind_addr: Option<String>,
    pub last_error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
}

struct ManagedTask {
    shutdown_tx: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

pub struct ServiceSupervisor {
    statuses: RwLock<HashMap<ServiceKind, ServiceStatus>>,
    tasks: RwLock<HashMap<ServiceKind, ManagedTask>>,
}

impl ServiceSupervisor {
    pub fn new() -> Self {
        let mut map = HashMap::new();
        for &kind in ServiceKind::all() {
            map.insert(
                kind,
                ServiceStatus {
                    id: kind,
                    name: kind.display_name().to_string(),
                    state: ServiceRunState::Stopped,
                    bind_addr: None,
                    last_error: None,
                    started_at: None,
                },
            );
        }
        Self {
            statuses: RwLock::new(map),
            tasks: RwLock::new(HashMap::new()),
        }
    }

    pub async fn list_statuses(&self) -> Vec<ServiceStatus> {
        let guard = self.statuses.read().await;
        ServiceKind::all()
            .iter()
            .filter_map(|k| guard.get(k).cloned())
            .collect()
    }

    pub async fn set_running(&self, kind: ServiceKind, bind_addr: String, state: &AppState) {
        {
            let mut guard = self.statuses.write().await;
            if let Some(st) = guard.get_mut(&kind) {
                st.state = ServiceRunState::Running;
                st.bind_addr = Some(bind_addr.clone());
                st.last_error = None;
                st.started_at = Some(Utc::now());
            }
        }
        state
            .emit_event(
                kind.as_str(),
                "info",
                None,
                format!("{} started on {}", kind.display_name(), bind_addr),
            )
            .await;
        let _ = state.event_tx.send(WsBroadcastMsg::ServiceStatusChanged);
    }

    pub async fn set_error(&self, kind: ServiceKind, err: String, state: &AppState) {
        {
            let mut guard = self.statuses.write().await;
            if let Some(st) = guard.get_mut(&kind) {
                st.state = ServiceRunState::Error;
                st.last_error = Some(err.clone());
                st.started_at = None;
            }
        }
        state
            .emit_event(
                kind.as_str(),
                "error",
                None,
                format!("{} error: {}", kind.display_name(), err),
            )
            .await;
        let _ = state.event_tx.send(WsBroadcastMsg::ServiceStatusChanged);
    }

    pub async fn set_stopped(&self, kind: ServiceKind, state: &AppState) {
        {
            let mut guard = self.statuses.write().await;
            if let Some(st) = guard.get_mut(&kind) {
                st.state = ServiceRunState::Stopped;
                st.bind_addr = None;
                st.started_at = None;
            }
        }
        let _ = state.event_tx.send(WsBroadcastMsg::ServiceStatusChanged);
    }

    pub async fn stop_service(&self, kind: ServiceKind, state: &AppState) {
        let task = {
            let mut tasks = self.tasks.write().await;
            tasks.remove(&kind)
        };
        if let Some(t) = task {
            let _ = t.shutdown_tx.send(true);
            // Give the task a brief window to close sockets gracefully
            let _ = tokio::time::timeout(std::time::Duration::from_millis(1500), t.handle).await;
            state
                .emit_event(
                    kind.as_str(),
                    "info",
                    None,
                    format!("{} stopped", kind.display_name()),
                )
                .await;
        }
        self.set_stopped(kind, state).await;
    }

    pub async fn start_service(&self, kind: ServiceKind, state: Arc<AppState>) {
        // Ensure any previous instance is fully stopped first
        self.stop_service(kind, &state).await;

        {
            let mut guard = self.statuses.write().await;
            if let Some(st) = guard.get_mut(&kind) {
                st.state = ServiceRunState::Starting;
                st.last_error = None;
            }
        }
        let _ = state.event_tx.send(WsBroadcastMsg::ServiceStatusChanged);

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let st_clone = state.clone();

        let handle = tokio::spawn(async move {
            let res = match kind {
                ServiceKind::HttpFiles => {
                    crate::protocols::http_files::run_http_server(st_clone.clone(), false, shutdown_rx).await
                }
                ServiceKind::HttpsFiles => {
                    crate::protocols::http_files::run_http_server(st_clone.clone(), true, shutdown_rx).await
                }
                ServiceKind::Ftp => {
                    crate::protocols::ftp::run_ftp_server(st_clone.clone(), shutdown_rx).await
                }
                ServiceKind::Tftp => {
                    crate::protocols::tftp::run_tftp_server(st_clone.clone(), shutdown_rx).await
                }
                ServiceKind::Dns => {
                    crate::protocols::dns::run_dns_server(st_clone.clone(), shutdown_rx).await
                }
                ServiceKind::Dhcp => {
                    crate::protocols::dhcp::run_dhcp_server(st_clone.clone(), false, shutdown_rx).await
                }
                ServiceKind::ProxyDhcp => {
                    crate::protocols::dhcp::run_dhcp_server(st_clone.clone(), true, shutdown_rx).await
                }
            };
            match res {
                Ok(()) => {
                    st_clone.supervisor.set_stopped(kind, &st_clone).await;
                }
                Err(e) => {
                    st_clone
                        .supervisor
                        .set_error(kind, format!("{:#}", e), &st_clone)
                        .await;
                }
            }
        });

        let mut tasks = self.tasks.write().await;
        tasks.insert(
            kind,
            ManagedTask {
                shutdown_tx,
                handle,
            },
        );
    }

    pub async fn restart_service(&self, kind: ServiceKind, state: Arc<AppState>) {
        self.start_service(kind, state).await;
    }

    pub async fn start_enabled_services(&self, state: Arc<AppState>) {
        let cfg = state.config.read().await.clone();
        if cfg.http_files.enabled {
            self.start_service(ServiceKind::HttpFiles, state.clone()).await;
            if cfg.http_files.tls_enabled {
                self.start_service(ServiceKind::HttpsFiles, state.clone()).await;
            }
        }
        if cfg.ftp.enabled {
            self.start_service(ServiceKind::Ftp, state.clone()).await;
        }
        if cfg.tftp.enabled {
            self.start_service(ServiceKind::Tftp, state.clone()).await;
        }
        if cfg.dns.enabled {
            self.start_service(ServiceKind::Dns, state.clone()).await;
        }
        if cfg.dhcp.enabled {
            match cfg.dhcp.mode {
                crate::config::DhcpMode::Full => {
                    self.start_service(ServiceKind::Dhcp, state.clone()).await;
                }
                crate::config::DhcpMode::ProxyOnly => {
                    self.start_service(ServiceKind::ProxyDhcp, state.clone()).await;
                }
            }
        }
    }

    pub async fn stop_all(&self, state: &AppState) {
        for &kind in ServiceKind::all() {
            self.stop_service(kind, state).await;
        }
    }
}
