use crate::config::{
    AppConfig, DhcpConfig, DhcpMode, DhcpReservation, DnsConfig, DnsRecordConfig, NetBootConfig,
    NetBootEntry, UnattendForm,
};
use crate::net_utils::{guess_mime, list_interfaces, normalize_mac, safe_join};
use crate::protocols::iso_reader::IsoArchive;
use crate::jobs::spawn_job;
use crate::protocols::netboot::{answer_source, iso_answer_file, AnswerSource};
use crate::protocols::unattend::{build_answer_file, read_wim_images, Layout};
use crate::protocols::netboot::{
    default_pxelinux_cfg_template, download_bootloader_asset, generate_entry_script,
    generate_ipxe_menu, import_iso_image, inspect_classic_tftp, is_known_bootloader,
    list_bootloader_assets, list_pxelinux_cfg_files,
};
use crate::state::AppState;
use crate::supervisor::ServiceKind;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, State, WebSocketUpgrade};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

pub fn api_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/overview", get(get_overview))
        .route("/interfaces", get(get_interfaces))
        .route("/events", get(get_events))
        .route("/config", get(get_config).put(put_config))
        .route("/services/{name}/{action}", post(control_service))
        // Files API
        .route("/files", get(list_files).delete(delete_file))
        .route(
            "/files/upload",
            post(upload_files).layer(DefaultBodyLimit::max(1024 * 1024 * 1024 * 16)),
        )
        .route("/files/mkdir", post(mkdir_file))
        .route("/files/rename", post(rename_file))
        .route("/files/download", get(download_file))
        // DNS API
        .route("/dns", get(get_dns_state))
        .route("/dns/config", put(put_dns_config))
        .route("/dns/records", post(add_dns_record))
        .route("/dns/records/{id}", delete(delete_dns_record))
        .route("/dns/cache/flush", post(flush_dns_cache))
        .route("/dns/lookup", post(dns_lookup))
        // DHCP API
        .route("/dhcp", get(get_dhcp_state))
        .route("/dhcp/leases", get(query_dhcp_leases))
        .route("/dhcp/config", put(put_dhcp_config))
        .route("/dhcp/leases/{mac}", delete(revoke_dhcp_lease))
        .route("/dhcp/reservations", post(upsert_dhcp_reservation))
        .route("/dhcp/reservations/{mac}", delete(delete_dhcp_reservation))
        // NetBoot API
        .route("/netboot", get(get_netboot_state))
        .route("/netboot/config", put(put_netboot_config))
        .route("/netboot/entries", post(upsert_netboot_entry))
        .route("/netboot/entries/{id}", delete(delete_netboot_entry))
        .route("/netboot/bootloaders/{filename}/download", post(fetch_bootloader))
        .route(
            "/netboot/bootloaders/upload",
            post(upload_bootloader).layer(DefaultBodyLimit::max(1024 * 1024 * 256)),
        )
        .route("/netboot/iso/inspect", post(inspect_iso_api))
        .route("/netboot/iso/import", post(import_iso_api))
        .route("/netboot/preview", get(preview_netboot))
        .route(
            "/netboot/tftp/pxelinux-cfg",
            get(get_pxelinux_cfg)
                .put(put_pxelinux_cfg)
                .delete(delete_pxelinux_cfg),
        )
        // Unattended-install wizard helpers
        .route("/netboot/entries/{id}/windows-info", get(windows_info))
        .route("/netboot/unattend/preview", post(unattend_preview))
        // Background jobs (ISO import, bootloader downloads) with live progress
        .route("/jobs", get(list_jobs))
        .route("/jobs/{id}", get(get_job))
        .route("/jobs/{id}/cancel", post(cancel_job))
        // TLS
        .route("/tls/regenerate", post(regenerate_tls))
        // WebSocket live stream
        .route("/ws", get(ws_handler))
}

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<serde_json::Value>)>;

fn err_resp(status: StatusCode, msg: impl ToString) -> (StatusCode, Json<serde_json::Value>) {
    (status, Json(json!({ "error": msg.to_string() })))
}

async fn get_overview(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let metrics = state.metrics_snapshot().await;
    let services = state.supervisor.list_statuses().await;
    let transfers = state.transfers.snapshot_capped(25);
    let events: Vec<_> = state.events.read().await.iter().rev().take(60).cloned().collect();
    let interfaces = list_interfaces();

    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "server_name": cfg.general.server_name,
        "advertise_ip": cfg.general.advertise_ip,
        "http_base_url": cfg.effective_http_base_url(),
        "ui_base_url": cfg.effective_ui_base_url(),
        "metrics": metrics,
        "services": services,
        "transfers": transfers,
        "events": events,
        "interfaces": interfaces,
        "ports": {
            "web_ui": cfg.web_ui.port,
            "http_files": cfg.http_files.port,
            "https_files": cfg.http_files.tls_port,
            "ftp": cfg.ftp.port,
            "tftp": cfg.tftp.port,
            "dns": cfg.dns.port,
            "dhcp": 67,
            "proxy_dhcp": cfg.dhcp.proxy_port,
        }
    }))
}

async fn get_interfaces() -> Json<serde_json::Value> {
    Json(json!({ "interfaces": list_interfaces() }))
}

async fn get_events(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let events: Vec<_> = state.events.read().await.iter().rev().take(200).cloned().collect();
    Json(json!({ "events": events }))
}

async fn get_config(State(state): State<Arc<AppState>>) -> Json<AppConfig> {
    Json(state.config.read().await.clone())
}

async fn put_config(
    State(state): State<Arc<AppState>>,
    Json(new_cfg): Json<AppConfig>,
) -> ApiResult<serde_json::Value> {
    new_cfg
        .ensure_directories()
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    *state.config.write().await = new_cfg.clone();
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .emit_event("system", "info", None, "Configuration updated and saved")
        .await;
    Ok(Json(json!({ "ok": true, "config": new_cfg })))
}

async fn control_service(
    State(state): State<Arc<AppState>>,
    AxumPath((name, action)): AxumPath<(String, String)>,
) -> ApiResult<serde_json::Value> {
    let kind = ServiceKind::from_str_name(&name)
        .ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, format!("Unknown service '{}'", name)))?;

    match action.as_str() {
        "start" => {
            // Mutually exclusive DHCP vs ProxyDHCP on UDP 67
            if kind == ServiceKind::Dhcp {
                state.supervisor.stop_service(ServiceKind::ProxyDhcp, &state).await;
                let mut cfg = state.config.write().await;
                cfg.dhcp.enabled = true;
                cfg.dhcp.mode = DhcpMode::Full;
            } else if kind == ServiceKind::ProxyDhcp {
                state.supervisor.stop_service(ServiceKind::Dhcp, &state).await;
                let mut cfg = state.config.write().await;
                cfg.dhcp.enabled = true;
                cfg.dhcp.mode = DhcpMode::ProxyOnly;
            } else {
                set_service_enabled_flag(&state, kind, true).await;
            }
            let _ = state.save_config().await;
            state.supervisor.start_service(kind, state.clone()).await;
        }
        "stop" => {
            set_service_enabled_flag(&state, kind, false).await;
            let _ = state.save_config().await;
            state.supervisor.stop_service(kind, &state).await;
        }
        "restart" => {
            state.supervisor.restart_service(kind, state.clone()).await;
        }
        _ => return Err(err_resp(StatusCode::BAD_REQUEST, "Action must be start, stop, or restart")),
    }

    // Small yield so immediate bind failures or starts reflect in returned statuses
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let statuses = state.supervisor.list_statuses().await;
    Ok(Json(json!({ "ok": true, "services": statuses })))
}

async fn set_service_enabled_flag(state: &AppState, kind: ServiceKind, enabled: bool) {
    let mut cfg = state.config.write().await;
    match kind {
        ServiceKind::HttpFiles => cfg.http_files.enabled = enabled,
        ServiceKind::HttpsFiles => cfg.http_files.tls_enabled = enabled,
        ServiceKind::Ftp => cfg.ftp.enabled = enabled,
        ServiceKind::Tftp => cfg.tftp.enabled = enabled,
        ServiceKind::Dns => cfg.dns.enabled = enabled,
        ServiceKind::Dhcp | ServiceKind::ProxyDhcp => cfg.dhcp.enabled = enabled,
    }
}

// ============================================================================
// File Browser API
// ============================================================================

#[derive(Deserialize)]
struct FileScopeQuery {
    #[serde(default)]
    path: String,
    #[serde(default = "default_scope")]
    scope: String,
}

fn default_scope() -> String {
    "files".to_string()
}

fn resolve_scope_root(cfg: &AppConfig, scope: &str) -> PathBuf {
    match scope {
        "tftp" => PathBuf::from(&cfg.tftp.root_dir),
        "bootloaders" => cfg.bootloaders_dir(),
        _ => PathBuf::from(&cfg.http_files.root_dir),
    }
}

#[derive(Serialize)]
struct FileEntryDto {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
    modified: DateTime<Utc>,
    mime: String,
}

async fn list_files(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FileScopeQuery>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let root = resolve_scope_root(&cfg, &q.scope);
    let _ = std::fs::create_dir_all(&root);

    let target = safe_join(&root, &q.path).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    if !target.is_dir() {
        return Err(err_resp(StatusCode::NOT_FOUND, "Directory not found"));
    }

    let clean_base = q.path.replace('\\', "/").trim_matches('/').to_string();
    let mut items = Vec::new();
    let mut rd = tokio::fs::read_dir(&target)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    while let Ok(Some(ent)) = rd.next_entry().await {
        let name = ent.file_name().to_string_lossy().into_owned();
        if let Ok(meta) = ent.metadata().await {
            let is_dir = meta.is_dir();
            let modified: DateTime<Utc> = meta
                .modified()
                .map(DateTime::<Utc>::from)
                .unwrap_or_else(|_| Utc::now());
            let rel = if clean_base.is_empty() {
                name.clone()
            } else {
                format!("{}/{}", clean_base, name)
            };
            items.push(FileEntryDto {
                mime: if is_dir {
                    "inode/directory".to_string()
                } else {
                    guess_mime(&ent.path())
                },
                name,
                path: rel,
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                modified,
            });
        }
    }

    items.sort_by(|a, b| (!a.is_dir, a.name.to_lowercase()).cmp(&(!b.is_dir, b.name.to_lowercase())));

    Ok(Json(json!({
        "scope": q.scope,
        "path": clean_base,
        "root_dir": root.to_string_lossy(),
        "items": items
    })))
}

async fn upload_files(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FileScopeQuery>,
    mut multipart: Multipart,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let root = resolve_scope_root(&cfg, &q.scope);
    let dest_dir = safe_join(&root, &q.path).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    tokio::fs::create_dir_all(&dest_dir)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let mut uploaded = Vec::new();

    while let Ok(Some(mut field)) = multipart.next_field().await {
        let raw_name = field
            .file_name()
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("upload-{}", Uuid::new_v4()));
        // Sanitize filename (strip any path traversal segments)
        let safe_name = Path::new(&raw_name)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "Invalid filename"))?;
        let target = dest_dir.join(&safe_name);
        // Stream into a hidden .part file and rename on success, so an aborted multi-GB upload
        // never leaves a truncated ISO that looks valid to the NetBoot importer.
        let part = dest_dir.join(format!(".{}.part", safe_name));
        let mut file = tokio::fs::File::create(&part)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let guard = state.begin_transfer("HTTP", "Web UI".to_string(), "upload", safe_name.clone(), None);
        let mut size = 0u64;
        let copy_res: Result<(), String> = async {
            loop {
                match field.chunk().await {
                    Ok(Some(chunk)) => {
                        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
                        size += chunk.len() as u64;
                        guard.add(chunk.len() as u64);
                        state
                            .counters
                            .bytes_rx
                            .fetch_add(chunk.len() as u64, std::sync::atomic::Ordering::Relaxed);
                    }
                    Ok(None) => break,
                    Err(e) => return Err(format!("Upload interrupted: {}", e)),
                }
            }
            file.flush().await.map_err(|e| e.to_string())
        }
        .await;
        drop(file);
        drop(guard);
        if let Err(e) = copy_res {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(err_resp(StatusCode::BAD_REQUEST, e));
        }
        if let Err(e) = tokio::fs::rename(&part, &target).await {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e));
        }
        uploaded.push(json!({ "name": safe_name, "size": size }));
    }

    state
        .emit_event(
            "files",
            "info",
            None,
            format!("Uploaded {} file(s) to /{}/{}", uploaded.len(), q.scope, q.path),
        )
        .await;

    Ok(Json(json!({ "ok": true, "uploaded": uploaded })))
}

#[derive(Deserialize)]
struct MkdirReq {
    path: String,
    #[serde(default = "default_scope")]
    scope: String,
}

async fn mkdir_file(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MkdirReq>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let root = resolve_scope_root(&cfg, &req.scope);
    let target = safe_join(&root, &req.path).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    tokio::fs::create_dir_all(&target)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct RenameReq {
    from: String,
    to: String,
    #[serde(default = "default_scope")]
    scope: String,
}

async fn rename_file(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RenameReq>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let root = resolve_scope_root(&cfg, &req.scope);
    let src = safe_join(&root, &req.from).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    let dst = safe_join(&root, &req.to).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    tokio::fs::rename(&src, &dst)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn delete_file(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FileScopeQuery>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let root = resolve_scope_root(&cfg, &q.scope);
    let target = safe_join(&root, &q.path).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    if target == root {
        return Err(err_resp(StatusCode::FORBIDDEN, "Cannot delete root directory"));
    }
    if target.is_dir() {
        tokio::fs::remove_dir_all(&target)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    } else if target.exists() {
        tokio::fs::remove_file(&target)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    Ok(Json(json!({ "ok": true })))
}

async fn download_file(
    State(state): State<Arc<AppState>>,
    Query(q): Query<FileScopeQuery>,
) -> Response {
    let cfg = state.config.read().await.clone();
    let root = resolve_scope_root(&cfg, &q.scope);
    let Ok(target) = safe_join(&root, &q.path) else {
        return (StatusCode::FORBIDDEN, "Invalid path").into_response();
    };
    let Ok(file) = tokio::fs::File::open(&target).await else {
        return (StatusCode::NOT_FOUND, "File not found").into_response();
    };
    let filename = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    let mime = guess_mime(&target);
    let stream = ReaderStream::with_capacity(file, 64 * 1024);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", filename),
        )
        .body(Body::from_stream(stream))
        .unwrap()
}

// ============================================================================
// DNS API
// ============================================================================

async fn get_dns_state(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.dns.clone();
    let logs: Vec<_> = state.dns_logs.read().await.iter().rev().take(150).cloned().collect();
    Json(json!({
        "config": cfg,
        "cache_entries": state.dns_cache.len(),
        "logs": logs
    }))
}

async fn put_dns_config(
    State(state): State<Arc<AppState>>,
    Json(dns_cfg): Json<DnsConfig>,
) -> ApiResult<serde_json::Value> {
    let restart_needed = {
        let mut cfg = state.config.write().await;
        let changed_bind = cfg.dns.bind_ip != dns_cfg.bind_ip
            || cfg.dns.port != dns_cfg.port
            || cfg.dns.enable_tcp != dns_cfg.enable_tcp;
        cfg.dns = dns_cfg.clone();
        changed_bind && dns_cfg.enabled
    };
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if restart_needed {
        state.supervisor.restart_service(ServiceKind::Dns, state.clone()).await;
    }
    Ok(Json(json!({ "ok": true, "config": dns_cfg })))
}

async fn add_dns_record(
    State(state): State<Arc<AppState>>,
    Json(mut rec): Json<DnsRecordConfig>,
) -> ApiResult<serde_json::Value> {
    if rec.id.trim().is_empty() {
        rec.id = Uuid::new_v4().to_string();
    }
    {
        let mut cfg = state.config.write().await;
        cfg.dns.records.retain(|r| r.id != rec.id);
        cfg.dns.records.push(rec.clone());
    }
    state.dns_cache.flush();
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "record": rec })))
}

async fn delete_dns_record(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<serde_json::Value> {
    {
        let mut cfg = state.config.write().await;
        cfg.dns.records.retain(|r| r.id != id);
    }
    state.dns_cache.flush();
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn flush_dns_cache(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let flushed = state.dns_cache.flush();
    state
        .emit_event("dns", "info", None, format!("Flushed {} cached DNS entries", flushed))
        .await;
    Json(json!({ "ok": true, "flushed": flushed }))
}

#[derive(Deserialize)]
struct DnsLookupReq {
    name: String,
    #[serde(default = "default_qtype")]
    qtype: String,
}

fn default_qtype() -> String {
    "A".to_string()
}

async fn dns_lookup(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DnsLookupReq>,
) -> ApiResult<serde_json::Value> {
    let res = crate::protocols::dns::run_test_lookup(state, &req.name, &req.qtype)
        .await
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(res)))
}

// ============================================================================
// DHCP API
// ============================================================================

async fn get_dhcp_state(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone().dhcp;
    let total_leases = state.leases.active_count_fast();
    let leases = state.leases.list().await;
    Json(json!({
        "config": cfg,
        "total_leases": total_leases,
        "leases": leases
    }))
}

#[derive(Deserialize)]
struct LeaseQueryParams {
    #[serde(default)]
    q: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_lease_limit")]
    limit: usize,
}

fn default_lease_limit() -> usize {
    500
}

async fn query_dhcp_leases(
    State(state): State<Arc<AppState>>,
    Query(params): Query<LeaseQueryParams>,
) -> Json<serde_json::Value> {
    let limit = params.limit.clamp(1, 5000);
    let (total, items) = state.leases.search_paginated(&params.q, params.offset, limit);
    Json(json!({
        "total": total,
        "offset": params.offset,
        "limit": limit,
        "items": items
    }))
}

async fn put_dhcp_config(
    State(state): State<Arc<AppState>>,
    Json(dhcp_cfg): Json<DhcpConfig>,
) -> ApiResult<serde_json::Value> {
    {
        let mut cfg = state.config.write().await;
        cfg.dhcp = dhcp_cfg.clone();
    }
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if dhcp_cfg.enabled {
        match dhcp_cfg.mode {
            DhcpMode::Full => {
                state.supervisor.stop_service(ServiceKind::ProxyDhcp, &state).await;
                state.supervisor.restart_service(ServiceKind::Dhcp, state.clone()).await;
            }
            DhcpMode::ProxyOnly => {
                state.supervisor.stop_service(ServiceKind::Dhcp, &state).await;
                state.supervisor.restart_service(ServiceKind::ProxyDhcp, state.clone()).await;
            }
        }
    }
    Ok(Json(json!({ "ok": true, "config": dhcp_cfg })))
}

async fn revoke_dhcp_lease(
    State(state): State<Arc<AppState>>,
    AxumPath(mac): AxumPath<String>,
) -> Json<serde_json::Value> {
    let removed = state.leases.remove_mac(&mac).await;
    Json(json!({ "ok": removed }))
}

async fn upsert_dhcp_reservation(
    State(state): State<Arc<AppState>>,
    Json(mut res): Json<DhcpReservation>,
) -> ApiResult<serde_json::Value> {
    let norm = normalize_mac(&res.mac)
        .ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "Invalid MAC address format"))?;
    res.mac = norm.clone();
    {
        let mut cfg = state.config.write().await;
        cfg.dhcp
            .reservations
            .retain(|r| normalize_mac(&r.mac).as_deref() != Some(norm.as_str()));
        cfg.dhcp.reservations.push(res.clone());
    }
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "reservation": res })))
}

async fn delete_dhcp_reservation(
    State(state): State<Arc<AppState>>,
    AxumPath(mac): AxumPath<String>,
) -> ApiResult<serde_json::Value> {
    let norm = normalize_mac(&mac).unwrap_or_else(|| mac.to_lowercase());
    {
        let mut cfg = state.config.write().await;
        cfg.dhcp
            .reservations
            .retain(|r| normalize_mac(&r.mac).as_deref() != Some(norm.as_str()));
    }
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

// ============================================================================
// NetBoot API
// ============================================================================

async fn get_netboot_state(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let http_base_url = cfg.effective_http_base_url();
    let menu_preview = generate_ipxe_menu(&cfg, "");
    let nb_cfg = cfg.netboot.clone();

    let (bootloaders, isos, classic_tftp) = tokio::task::spawn_blocking(move || {
        let bootloaders = list_bootloader_assets(&cfg);
        let classic_tftp = inspect_classic_tftp(&cfg);
        // Discover .iso files inside the HTTP root directory, skipping extracted ISO trees under
        // `netboot/images` (which can hold thousands of extracted Windows setup files).
        let root = PathBuf::from(&cfg.http_files.root_dir);
        let extracted_root = root.join("netboot").join("images");
        let mut isos = Vec::new();
        for entry in walkdir::WalkDir::new(&root)
            .max_depth(4)
            .into_iter()
            .filter_entry(|e| e.path() != extracted_root)
            .flatten()
        {
            if entry.file_type().is_file() {
                let name = entry.file_name().to_string_lossy();
                if name.to_lowercase().ends_with(".iso") {
                    if let Ok(rel) = entry.path().strip_prefix(&root) {
                        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                        isos.push(json!({
                            "path": rel.to_string_lossy().replace('\\', "/"),
                            "name": name,
                            "size": size
                        }));
                    }
                }
            }
        }
        (bootloaders, isos, classic_tftp)
    })
    .await
    .unwrap_or_else(|_| {
        let fallback_cfg = AppConfig::default();
        (Vec::new(), Vec::new(), inspect_classic_tftp(&fallback_cfg))
    });

    Json(json!({
        "config": nb_cfg,
        "http_base_url": http_base_url,
        "bootloaders": bootloaders,
        "isos": isos,
        "menu_preview": menu_preview,
        "classic_tftp": classic_tftp
    }))
}

async fn put_netboot_config(
    State(state): State<Arc<AppState>>,
    Json(nb_cfg): Json<NetBootConfig>,
) -> ApiResult<serde_json::Value> {
    {
        let mut cfg = state.config.write().await;
        cfg.netboot = nb_cfg.clone();
    }
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "config": nb_cfg })))
}

async fn upsert_netboot_entry(
    State(state): State<Arc<AppState>>,
    Json(mut entry): Json<NetBootEntry>,
) -> ApiResult<serde_json::Value> {
    if entry.id.trim().is_empty() {
        entry.id = format!("entry-{}", &Uuid::new_v4().to_string()[..8]);
    }
    {
        let mut cfg = state.config.write().await;
        if let Some(pos) = cfg.netboot.entries.iter().position(|e| e.id == entry.id) {
            cfg.netboot.entries[pos] = entry.clone();
        } else {
            cfg.netboot.entries.push(entry.clone());
        }
    }
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "entry": entry })))
}

async fn delete_netboot_entry(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<serde_json::Value> {
    {
        let mut cfg = state.config.write().await;
        cfg.netboot.entries.retain(|e| e.id != id);
        cfg.netboot.mac_bindings.retain(|b| b.entry_id != id);
    }
    state
        .save_config()
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// Starts a background download job for an official bootloader; progress streams over the WebSocket.
async fn fetch_bootloader(
    State(state): State<Arc<AppState>>,
    AxumPath(filename): AxumPath<String>,
) -> ApiResult<serde_json::Value> {
    if !is_known_bootloader(&filename) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            format!("Unknown bootloader asset '{}'", filename),
        ));
    }
    let cfg = state.config.read().await.clone();
    let job = spawn_job(
        &state,
        "bootloader_download",
        format!("Download {}", filename),
        move |job| async move {
            let info = download_bootloader_asset(&cfg, &filename, &*job).await?;
            Ok(json!({ "asset": info }))
        },
    );
    Ok(Json(json!({ "ok": true, "job": job })))
}

// ============================================================================
// Background Jobs API
// ============================================================================

async fn list_jobs(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({ "jobs": state.jobs.list() }))
}

async fn get_job(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<serde_json::Value> {
    let job = state
        .jobs
        .get(&id)
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Job not found"))?;
    Ok(Json(json!(job.snapshot())))
}

async fn cancel_job(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<serde_json::Value> {
    let job = state
        .jobs
        .get(&id)
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Job not found"))?;
    job.request_cancel();
    Ok(Json(json!({ "ok": true, "job": job.snapshot() })))
}

async fn upload_bootloader(
    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let dir = cfg.bootloaders_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let mut uploaded = Vec::new();
    while let Ok(Some(mut field)) = multipart.next_field().await {
        let Some(raw_name) = field.file_name().map(|s| s.to_string()) else {
            continue;
        };
        let safe_name = Path::new(&raw_name)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| err_resp(StatusCode::BAD_REQUEST, "Invalid filename"))?;
        let dest = dir.join(&safe_name);
        let mut file = tokio::fs::File::create(&dest)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        while let Ok(Some(chunk)) = field.chunk().await {
            file.write_all(&chunk)
                .await
                .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        }
        uploaded.push(safe_name);
    }
    Ok(Json(json!({ "ok": true, "uploaded": uploaded, "bootloaders": list_bootloader_assets(&cfg) })))
}

#[derive(Deserialize)]
struct IsoInspectReq {
    iso_path: String,
}

async fn inspect_iso_api(
    State(state): State<Arc<AppState>>,
    Json(req): Json<IsoInspectReq>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let root = PathBuf::from(&cfg.http_files.root_dir);
    let iso_fs = safe_join(&root, &req.iso_path).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    let name = iso_fs
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| req.iso_path.clone());

    let inspection = tokio::task::spawn_blocking(move || {
        let archive = IsoArchive::open(&iso_fs)?;
        Ok::<_, anyhow::Error>(archive.inspect(&name))
    })
    .await
    .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?
    .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;

    Ok(Json(json!(inspection)))
}

#[derive(Deserialize)]
struct IsoImportReq {
    iso_path: String,
    #[serde(default)]
    entry_name: Option<String>,
    #[serde(default)]
    extract_full_tree: bool,
}

/// Starts a background ISO import job (directory scan + boot file / full tree extraction).
/// Returns immediately with the job snapshot; byte-level progress streams over the WebSocket
/// and the job can be cancelled via `POST /api/jobs/{id}/cancel`.
async fn import_iso_api(
    State(state): State<Arc<AppState>>,
    Json(req): Json<IsoImportReq>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let root = PathBuf::from(&cfg.http_files.root_dir);
    let iso_fs = safe_join(&root, &req.iso_path).map_err(|e| err_resp(StatusCode::FORBIDDEN, e))?;
    if !iso_fs.is_file() {
        return Err(err_resp(StatusCode::NOT_FOUND, "ISO image not found"));
    }
    let iso_name = iso_fs
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| req.iso_path.clone());
    let title = if req.extract_full_tree {
        format!("Import {} (full tree)", iso_name)
    } else {
        format!("Import {} (boot files)", iso_name)
    };

    let st = state.clone();
    let job = spawn_job(&state, "iso_import", title, move |job| async move {
        let rel_iso = req.iso_path.clone();
        let job_c = job.clone();
        let result = tokio::task::spawn_blocking(move || {
            import_iso_image(&cfg, &iso_fs, &rel_iso, req.entry_name, req.extract_full_tree, &*job_c)
        })
        .await
        .map_err(|e| anyhow::anyhow!("Import task panicked: {}", e))??;

        {
            let mut wcfg = st.config.write().await;
            wcfg.netboot.entries.push(result.created_entry.clone());
        }
        st.save_config().await?;
        st.emit_event(
            "netboot",
            "info",
            None,
            format!(
                "Imported ISO '{}' ({}) -> NetBoot entry '{}'",
                req.iso_path, result.inspection.detected_os, result.created_entry.name
            ),
        )
        .await;
        Ok(json!(result))
    });

    Ok(Json(json!({ "ok": true, "job": job })))
}

#[derive(Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    entry_id: Option<String>,
    #[serde(default)]
    mac: Option<String>,
}

/// What the unattended-install form needs to know about a Windows profile: the editions inside
/// `install.wim`, whether the ISO ships its own answer file, which answer source is active, and
/// whether FTP staging will work.
async fn windows_info(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let entry = cfg
        .netboot
        .entries
        .iter()
        .find(|e| e.id == id)
        .cloned()
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "NetBoot entry not found"))?;
    let base = cfg.effective_http_base_url();

    let info = tokio::task::spawn_blocking(move || {
        let image = crate::protocols::winpe::install_image(&cfg, &entry);
        let (images, images_error) = match &image {
            Some((_, _, path)) => match read_wim_images(path) {
                Ok(v) => (v, None),
                Err(e) => (Vec::new(), Some(format!("{:#}", e))),
            },
            None => (Vec::new(), None),
        };
        let iso_answer = iso_answer_file(&cfg, &entry);
        let source = match answer_source(&cfg, &entry) {
            Some(AnswerSource::Override) => Some("override"),
            Some(AnswerSource::Form) => Some("form"),
            Some(AnswerSource::Iso) => Some("iso"),
            None => None,
        };
        let ftp = crate::protocols::winpe::ftp_staging_status(&cfg, &entry, &base);
        json!({
            "entry_id": entry.id,
            "extracted_tree": !entry.install_share_path.trim().is_empty(),
            "install_image": image.as_ref().map(|(name, bytes, _)| json!({ "file": name, "bytes": bytes })),
            "images": images,
            "images_error": images_error,
            "iso_answer_file": iso_answer.is_some(),
            "iso_answer_file_bytes": iso_answer.and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()),
            "active_answer_source": source,
            "ftp_staging_ready": ftp.is_ok(),
            "ftp_staging_reason": ftp.err(),
        })
    })
    .await
    .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(info))
}

#[derive(Deserialize)]
struct UnattendPreviewReq {
    form: UnattendForm,
}

/// Renders the answer file the form would generate, for both firmware layouts, without saving anything.
async fn unattend_preview(Json(req): Json<UnattendPreviewReq>) -> Json<serde_json::Value> {
    let render = |layout: Layout| {
        let a = build_answer_file(&req.form, layout);
        json!({
            "layout": layout.tag(),
            "windows_partition_id": layout.windows_partition_id(),
            "xml": a.xml,
            "warnings": a.warnings,
        })
    };
    Json(json!({ "gpt": render(Layout::Gpt), "mbr": render(Layout::Mbr) }))
}

async fn preview_netboot(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreviewQuery>,
) -> Json<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let script = if let Some(eid) = q.entry_id {
        generate_entry_script(&cfg, &eid).unwrap_or_else(|| "# Entry not found".to_string())
    } else {
        let qs = q.mac.map(|m| format!("mac={}", m)).unwrap_or_default();
        generate_ipxe_menu(&cfg, &qs)
    };
    Json(json!({ "script": script }))
}

#[derive(Deserialize)]
struct PxelinuxCfgQuery {
    file: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct PxelinuxCfgBody {
    file: String,
    content: String,
}

fn sanitize_pxelinux_cfg_name(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err("Invalid pxelinux.cfg filename");
    }
    Ok(trimmed.to_string())
}

async fn get_pxelinux_cfg(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PxelinuxCfgQuery>,
) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let file = sanitize_pxelinux_cfg_name(q.file.as_deref().unwrap_or("default"))
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    let cfg_dir = PathBuf::from(&cfg.tftp.root_dir).join("pxelinux.cfg");
    let target = safe_join(&cfg_dir, &file).map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    let template = default_pxelinux_cfg_template(&cfg.effective_http_base_url());
    let (exists, content) = if target.is_file() {
        let txt = tokio::fs::read_to_string(&target)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        (true, txt)
    } else {
        (false, String::new())
    };
    let filter_q = q.q.unwrap_or_default();
    let limit = q.limit.unwrap_or(200).clamp(1, 500);
    let (total_files, files) = tokio::task::spawn_blocking(move || {
        list_pxelinux_cfg_files(&cfg, &filter_q, limit)
    })
    .await
    .unwrap_or_default();
    Ok(Json(json!({
        "file": file,
        "exists": exists,
        "content": content,
        "template": template,
        "files": files,
        "total_files": total_files
    })))
}

async fn put_pxelinux_cfg(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PxelinuxCfgBody>,
) -> ApiResult<serde_json::Value> {
    let file = sanitize_pxelinux_cfg_name(&body.file)
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    if body.content.len() > 2 * 1024 * 1024 {
        return Err(err_resp(StatusCode::PAYLOAD_TOO_LARGE, "Config file exceeds 2 MiB limit"));
    }
    let cfg = state.config.read().await.clone();
    let cfg_dir = PathBuf::from(&cfg.tftp.root_dir).join("pxelinux.cfg");
    tokio::fs::create_dir_all(&cfg_dir)
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let target = safe_join(&cfg_dir, &file).map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    tokio::fs::write(&target, body.content.as_bytes())
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .emit_event(
            "tftp",
            "info",
            None,
            format!("Saved pxelinux.cfg/{} ({} bytes)", file, body.content.len()),
        )
        .await;
    Ok(Json(json!({ "ok": true, "file": file })))
}

async fn delete_pxelinux_cfg(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PxelinuxCfgQuery>,
) -> ApiResult<serde_json::Value> {
    let file = sanitize_pxelinux_cfg_name(q.file.as_deref().unwrap_or(""))
        .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    let cfg = state.config.read().await.clone();
    let cfg_dir = PathBuf::from(&cfg.tftp.root_dir).join("pxelinux.cfg");
    let target = safe_join(&cfg_dir, &file).map_err(|e| err_resp(StatusCode::BAD_REQUEST, e))?;
    if target.is_file() {
        tokio::fs::remove_file(&target)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    Ok(Json(json!({ "ok": true, "file": file })))
}

async fn regenerate_tls(State(state): State<Arc<AppState>>) -> ApiResult<serde_json::Value> {
    let cfg = state.config.read().await.clone();
    let (cert, key) = crate::web::tls::ensure_self_signed_cert(&cfg, true)
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .emit_event("system", "info", None, "Regenerated self-signed TLS certificate")
        .await;
    Ok(Json(json!({
        "ok": true,
        "cert_path": cert.to_string_lossy(),
        "key_path": key.to_string_lossy()
    })))
}

// ============================================================================
// WebSocket Live Telemetry Stream
// ============================================================================

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_client(socket, state))
}

async fn handle_ws_client(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.event_tx.subscribe();
    // Immediately push an initial metrics snapshot
    let init = crate::state::WsBroadcastMsg::Metrics(state.metrics_snapshot().await);
    if let Ok(text) = serde_json::to_string(&init) {
        let _ = socket.send(Message::Text(text.into())).await;
    }

    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(ev) => {
                        if let Ok(text) = serde_json::to_string(&ev) {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(p))) => {
                        let _ = socket.send(Message::Pong(p)).await;
                    }
                    _ => {}
                }
            }
        }
    }
}
