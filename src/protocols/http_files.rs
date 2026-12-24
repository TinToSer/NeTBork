use crate::net_utils::{guess_mime, safe_join};
use crate::state::{ActiveCounterGuard, ActiveCounterKind, AppState, OwnedActiveCounterGuard};
use crate::supervisor::ServiceKind;
use anyhow::{anyhow, Context, Result};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Uri};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::fs::OpenOptions;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const PATH_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

pub async fn run_http_server(
    state: Arc<AppState>,
    use_tls: bool,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let cfg = state.config.read().await.clone();
    let port = if use_tls {
        cfg.http_files.tls_port
    } else {
        cfg.http_files.port
    };
    let bind_str = format!("{}:{}", cfg.http_files.bind_ip, port);
    let addr: SocketAddr = bind_str
        .parse()
        .with_context(|| format!("Invalid HTTP bind address: {}", bind_str))?;

    let tls_acceptor = if use_tls {
        Some(crate::web::tls::build_tls_acceptor(&cfg)?)
    } else {
        None
    };

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind HTTP{} server on {}", if use_tls { "S" } else { "" }, addr))?;
    let actual_addr = listener.local_addr()?;

    let kind = if use_tls {
        ServiceKind::HttpsFiles
    } else {
        ServiceKind::HttpFiles
    };
    state
        .supervisor
        .set_running(kind, actual_addr.to_string(), &state)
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
                        // e.g. EMFILE under extreme load: back off briefly instead of spinning a core.
                        tracing::warn!("HTTP accept error: {}", e);
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let state_c = state.clone();
                let acceptor_c = tls_acceptor.clone();
                tokio::spawn(async move {
                    if let Some(acceptor) = acceptor_c {
                        match acceptor.accept(stream).await {
                            Ok(tls_stream) => {
                                let io = TokioIo::new(tls_stream);
                                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                                    let st = state_c.clone();
                                    async move {
                                        let req = req.map(Body::new);
                                        Ok::<_, std::convert::Infallible>(handle_request(st, peer, req).await)
                                    }
                                });
                                if let Err(e) = AutoBuilder::new(TokioExecutor::new()).serve_connection(io, svc).await {
                                    // Mid-body disconnects (client gone, kernel buffer exhaustion, ...) are otherwise invisible.
                                    tracing::debug!("HTTP connection from {} ended with error: {}", peer, e);
                                }
                            }
                            Err(e) => {
                                tracing::debug!("TLS handshake failed from {}: {}", peer, e);
                            }
                        }
                    } else {
                        let io = TokioIo::new(stream);
                        let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                            let st = state_c.clone();
                            async move {
                                let req = req.map(Body::new);
                                Ok::<_, std::convert::Infallible>(handle_request(st, peer, req).await)
                            }
                        });
                        if let Err(e) = AutoBuilder::new(TokioExecutor::new()).serve_connection(io, svc).await {
                            // Mid-body disconnects (client gone, kernel buffer exhaustion, ...) are otherwise invisible.
                            tracing::debug!("HTTP connection from {} ended with error: {}", peer, e);
                        }
                    }
                });
            }
        }
    }

    Ok(())
}

/// iPXE scripts embed absolute URLs for kernels, initrds and WIMs. On a multi-adapter host a fixed
/// advertise address is unreachable for clients on other networks (a VM on a VMware host-only
/// network cannot reach the Wi-Fi address), so when the admin has not pinned `netboot.http_base_url`
/// we use the `Host:` the client itself connected to, which by definition works for that client.
fn effective_request_base(cfg: &crate::config::AppConfig, headers: &HeaderMap) -> String {
    if !cfg.netboot.http_base_url.trim().is_empty() {
        return cfg.effective_http_base_url();
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| is_safe_host(h));
    match host {
        Some(h) => format!("http://{}", h),
        None => cfg.effective_http_base_url(),
    }
}

/// `host` or `host:port` made only of characters valid in a hostname / IPv4 / bracketed IPv6.
fn is_safe_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 255
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
}

pub async fn handle_request(
    state: Arc<AppState>,
    peer: SocketAddr,
    req: Request<Body>,
) -> Response<Body> {
    let method = req.method().clone();
    let method_str = method.as_str().to_uppercase();
    let uri = req.uri().clone();
    let raw_path = uri.path().to_string();
    let decoded_path = percent_decode_str(&raw_path)
        .decode_utf8_lossy()
        .into_owned();

    let is_webdav_method = matches!(
        method_str.as_str(),
        "PROPFIND" | "PROPPATCH" | "MKCOL" | "COPY" | "MOVE" | "LOCK" | "UNLOCK"
    );

    if is_webdav_method {
        state.counters.webdav_requests.fetch_add(1, Ordering::Relaxed);
    } else {
        state.counters.http_requests.fetch_add(1, Ordering::Relaxed);
    }

    // Read only what this request needs while holding the shared read lock, instead of cloning
    // the whole configuration on every request (matters when hundreds of clients boot at once).
    let cfg_guard = state.config.read().await;
    let root = PathBuf::from(&cfg_guard.http_files.root_dir);
    let boot_root = cfg_guard.bootloaders_dir();
    let webdav_enabled = cfg_guard.http_files.enable_webdav;
    let read_only = cfg_guard.http_files.read_only;
    let dir_listing = cfg_guard.http_files.enable_directory_listing;
    let max_upload_mb = cfg_guard.http_files.max_upload_mb;

    // Dynamic NetBoot virtual endpoints served straight from the fast HTTP file server
    if method == Method::GET || method == Method::HEAD {
        if decoded_path == "/netboot/boot.ipxe" || decoded_path == "/boot.ipxe" {
            let query = uri.query().unwrap_or("");
            let base = effective_request_base(&cfg_guard, req.headers());
            let script = crate::protocols::netboot::generate_ipxe_menu_with_base(&cfg_guard, query, &base);
            drop(cfg_guard);
            state.counters.netboot_boots.fetch_add(1, Ordering::Relaxed);
            return text_response(StatusCode::OK, "text/plain; charset=utf-8", script, method == Method::HEAD);
        }
        if let Some(rest) = decoded_path.strip_prefix("/netboot/entry/") {
            if let Some(entry_id) = rest.strip_suffix(".ipxe") {
                let base = effective_request_base(&cfg_guard, req.headers());
                let script =
                    crate::protocols::netboot::generate_entry_script_with_base(&cfg_guard, entry_id, &base);
                drop(cfg_guard);
                if let Some(script) = script {
                    state.counters.netboot_boots.fetch_add(1, Ordering::Relaxed);
                    return text_response(StatusCode::OK, "text/plain; charset=utf-8", script, method == Method::HEAD);
                }
                return simple_response(StatusCode::NOT_FOUND, "NetBoot entry not found");
            }
        }
        if let Some(rest) = decoded_path.strip_prefix("/netboot/winpe/") {
            if let Some((entry_id, filename)) = rest.split_once('/') {
                if filename.eq_ignore_ascii_case("autounattend.xml") {
                    let bytes = crate::protocols::netboot::winpe_answer_file_bytes(&cfg_guard, entry_id);
                    drop(cfg_guard);
                    return match bytes {
                        Some(b) => bytes_response(StatusCode::OK, "application/xml", b, method == Method::HEAD),
                        None => simple_response(StatusCode::NOT_FOUND, "No answer file for this profile"),
                    };
                }
                let base = effective_request_base(&cfg_guard, req.headers());
                let content = crate::protocols::netboot::generate_winpe_virtual_file_with_base(
                    &cfg_guard, entry_id, filename, &base,
                );
                drop(cfg_guard);
                if let Some(content) = content {
                    return text_response(StatusCode::OK, "text/plain; charset=utf-8", content, method == Method::HEAD);
                }
                return simple_response(StatusCode::NOT_FOUND, "WinPE virtual script not found");
            }
        }
        if let Some(rest) = decoded_path.strip_prefix("/bootloaders/") {
            drop(cfg_guard);
            if let Ok(file_path) = safe_join(&boot_root, rest) {
                if file_path.is_file() {
                    return serve_file(state, peer, &file_path, req.headers(), method == Method::HEAD).await;
                }
            }
            return simple_response(StatusCode::NOT_FOUND, "Bootloader asset not found");
        }
    }
    drop(cfg_guard);

    if is_webdav_method && !webdav_enabled {
        return simple_response(StatusCode::METHOD_NOT_ALLOWED, "WebDAV is disabled");
    }

    let target = match safe_join(&root, &decoded_path) {
        Ok(p) => p,
        Err(_) => return simple_response(StatusCode::FORBIDDEN, "Invalid path"),
    };

    match method_str.as_str() {
        "OPTIONS" => {
            let allow = if webdav_enabled {
                if read_only {
                    "OPTIONS, GET, HEAD, PROPFIND"
                } else {
                    "OPTIONS, GET, HEAD, PUT, DELETE, MKCOL, PROPFIND, PROPPATCH, COPY, MOVE, LOCK, UNLOCK"
                }
            } else if read_only {
                "OPTIONS, GET, HEAD"
            } else {
                "OPTIONS, GET, HEAD, PUT, DELETE"
            };
            let mut resp = Response::builder()
                .status(StatusCode::OK)
                .header(header::ALLOW, allow)
                .header("MS-Author-Via", "DAV")
                .header("Accept-Ranges", "bytes");
            if webdav_enabled {
                resp = resp.header("DAV", "1, 2");
            }
            resp.body(Body::empty()).unwrap()
        }
        "GET" | "HEAD" => {
            let is_head = method_str == "HEAD";
            if target.is_file() {
                serve_file(state, peer, &target, req.headers(), is_head).await
            } else if target.is_dir() {
                if dir_listing {
                    // For interactive browsers hitting `/dir` without a trailing slash, redirect to
                    // `/dir/` so relative `<a href="file">` links resolve inside `/dir/`. CLI/netboot
                    // clients (`Wget`, `curl`, BusyBox initrds) get `200 OK` directly with relative links.
                    if decoded_path != "/" && !decoded_path.ends_with('/') && is_browser_request(req.headers()) {
                        let location = encode_href(&decoded_path, true);
                        return Response::builder()
                            .status(StatusCode::MOVED_PERMANENTLY)
                            .header(header::LOCATION, location)
                            .header(header::CONTENT_LENGTH, "0")
                            .body(Body::empty())
                            .unwrap();
                    }
                    serve_directory_html(&target, &decoded_path, is_head).await
                } else {
                    simple_response(StatusCode::FORBIDDEN, "Directory listing disabled")
                }
            } else {
                simple_response(StatusCode::NOT_FOUND, "File or directory not found")
            }
        }
        "PUT" => {
            if read_only {
                return simple_response(StatusCode::FORBIDDEN, "Server is in read-only mode");
            }
            handle_put(state, peer, &target, &decoded_path, req.into_body(), max_upload_mb).await
        }
        "DELETE" => {
            if read_only {
                return simple_response(StatusCode::FORBIDDEN, "Server is in read-only mode");
            }
            if !target.exists() {
                return simple_response(StatusCode::NOT_FOUND, "Not found");
            }
            if target == root {
                return simple_response(StatusCode::FORBIDDEN, "Cannot delete root directory");
            }
            let res = if target.is_dir() {
                tokio::fs::remove_dir_all(&target).await
            } else {
                tokio::fs::remove_file(&target).await
            };
            match res {
                Ok(()) => {
                    state
                        .emit_event("http_files", "info", Some(peer.ip().to_string()), format!("DELETE {}", decoded_path))
                        .await;
                    Response::builder().status(StatusCode::NO_CONTENT).body(Body::empty()).unwrap()
                }
                Err(e) => simple_response(StatusCode::INTERNAL_SERVER_ERROR, format!("Delete failed: {}", e)),
            }
        }
        "MKCOL" => {
            if read_only {
                return simple_response(StatusCode::FORBIDDEN, "Server is in read-only mode");
            }
            if target.exists() {
                return simple_response(StatusCode::METHOD_NOT_ALLOWED, "Already exists");
            }
            match tokio::fs::create_dir(&target).await {
                Ok(()) => Response::builder().status(StatusCode::CREATED).body(Body::empty()).unwrap(),
                Err(e) => simple_response(StatusCode::CONFLICT, format!("MKCOL failed: {}", e)),
            }
        }
        "PROPFIND" => handle_propfind(&target, &decoded_path, req.headers()).await,
        "PROPPATCH" => {
            let href = encode_href(&decoded_path, target.is_dir());
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>{}</d:href><d:propstat><d:prop/><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#,
                href
            );
            Response::builder()
                .status(StatusCode::MULTI_STATUS)
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(Body::from(xml))
                .unwrap()
        }
        "MOVE" | "COPY" => {
            if read_only {
                return simple_response(StatusCode::FORBIDDEN, "Server is in read-only mode");
            }
            handle_move_copy(&state, peer, &root, &target, req.headers(), method_str == "MOVE").await
        }
        "LOCK" => {
            if read_only {
                return simple_response(StatusCode::FORBIDDEN, "Server is in read-only mode");
            }
            let token = format!("urn:uuid:{}", Uuid::new_v4());
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><d:prop xmlns:d="DAV:"><d:lockdiscovery><d:activelock><d:locktype><d:write/></d:locktype><d:lockscope><d:exclusive/></d:lockscope><d:depth>infinity</d:depth><d:timeout>Second-3600</d:timeout><d:locktoken><d:href>{}</d:href></d:locktoken></d:activelock></d:lockdiscovery></d:prop>"#,
                token
            );
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                .header("Lock-Token", format!("<{}>", token))
                .body(Body::from(xml))
                .unwrap()
        }
        "UNLOCK" => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Body::empty())
            .unwrap(),
        _ => simple_response(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed"),
    }
}

async fn serve_file(
    state: Arc<AppState>,
    _peer: SocketAddr,
    path: &Path,
    headers: &HeaderMap,
    is_head: bool,
) -> Response<Body> {
    let meta = match tokio::fs::metadata(path).await {
        Ok(m) => m,
        Err(_) => return simple_response(StatusCode::NOT_FOUND, "File not found"),
    };
    let total_len = meta.len();
    let mime = guess_mime(path);
    let mtime: DateTime<Utc> = meta
        .modified()
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(|_| Utc::now());
    let etag = format!("\"{:x}-{:x}\"", total_len, mtime.timestamp());

    // Parse optional single byte Range header
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_byte_range(s, total_len));

    let (status, start, end) = match range {
        Some(Ok((s, e))) => (StatusCode::PARTIAL_CONTENT, s, e),
        Some(Err(())) => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{}", total_len))
                .body(Body::empty())
                .unwrap();
        }
        None => (StatusCode::OK, 0, total_len.saturating_sub(1)),
    };

    let content_len = if total_len == 0 { 0 } else { end - start + 1 };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, content_len.to_string())
        .header(header::ETAG, etag)
        .header(header::LAST_MODIFIED, mtime.to_rfc2822());

    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {}-{}/{}", start, end, total_len),
        );
    }

    if is_head || content_len == 0 {
        return builder.body(Body::empty()).unwrap();
    }

    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(_) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, "Failed to open file"),
    };

    if start > 0 {
        if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return simple_response(StatusCode::INTERNAL_SERVER_ERROR, "Seek failed");
        }
    }

    let limited = file.take(content_len);
    // 256 KiB reads: 4x fewer blocking-pool round trips than 64 KiB for multi-GB WIM/ISO streams.
    let stream = ReaderStream::with_capacity(limited, 256 * 1024);

    // Zero-overhead atomic active transfer guard (no UUID, no DashMap, no per-client speed math).
    let _active_guard = OwnedActiveCounterGuard::new(state.clone(), ActiveCounterKind::Http);

    builder
        .body(Body::from_stream(CountedStream {
            inner: stream,
            state,
            _guard: _active_guard,
        }))
        .unwrap()
}

/// Zero-overhead byte-counting body stream: relaxed atomic TX counter + atomic active count.
struct CountedStream<S> {
    inner: S,
    state: Arc<AppState>,
    _guard: OwnedActiveCounterGuard,
}

impl<S> futures_util::Stream for CountedStream<S>
where
    S: futures_util::Stream<Item = std::io::Result<bytes::Bytes>> + Unpin,
{
    type Item = std::io::Result<bytes::Bytes>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let polled = std::pin::Pin::new(&mut self.inner).poll_next(cx);
        match &polled {
            std::task::Poll::Ready(Some(Ok(chunk))) => {
                self.state
                    .counters
                    .bytes_tx
                    .fetch_add(chunk.len() as u64, Ordering::Relaxed);
            }
            std::task::Poll::Ready(Some(Err(e))) => {
                tracing::debug!("HTTP body read error: {}", e);
            }
            _ => {}
        }
        polled
    }
}

fn parse_byte_range(header_val: &str, total_len: u64) -> Option<Result<(u64, u64), ()>> {
    let s = header_val.strip_prefix("bytes=")?;
    let part = s.split(',').next()?.trim();
    let (start_s, end_s) = part.split_once('-')?;
    if total_len == 0 {
        return Some(Err(()));
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        let start = total_len.saturating_sub(suffix);
        Some(Ok((start, total_len - 1)))
    } else {
        let start: u64 = start_s.parse().ok()?;
        if start >= total_len {
            return Some(Err(()));
        }
        let end = if end_s.is_empty() {
            total_len - 1
        } else {
            let e: u64 = end_s.parse().ok()?;
            e.min(total_len - 1)
        };
        if end < start {
            return Some(Err(()));
        }
        Some(Ok((start, end)))
    }
}

async fn handle_put(
    state: Arc<AppState>,
    peer: SocketAddr,
    target: &Path,
    decoded_path: &str,
    body: Body,
    max_mb: u64,
) -> Response<Body> {
    if let Some(parent) = target.parent() {
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            return simple_response(StatusCode::CONFLICT, format!("Parent dir error: {}", e));
        }
    }
    let existed = target.exists();
    let mut file = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(target)
        .await
    {
        Ok(f) => f,
        Err(e) => return simple_response(StatusCode::INTERNAL_SERVER_ERROR, format!("Open error: {}", e)),
    };

    let max_bytes = max_mb.saturating_mul(1024 * 1024);
    let mut written = 0u64;
    let mut stream = body.into_data_stream();
    let _active_guard = ActiveCounterGuard::new(&state.counters.active_http_transfers);

    while let Some(chunk_res) = stream.next().await {
        match chunk_res {
            Ok(chunk) => {
                written += chunk.len() as u64;
                if max_bytes > 0 && written > max_bytes {
                    let _ = tokio::fs::remove_file(target).await;
                    return simple_response(StatusCode::PAYLOAD_TOO_LARGE, "Upload exceeds max_upload_mb");
                }
                if let Err(e) = file.write_all(&chunk).await {
                    return simple_response(StatusCode::INTERNAL_SERVER_ERROR, format!("Write error: {}", e));
                }
                state.counters.bytes_rx.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            }
            Err(e) => {
                return simple_response(StatusCode::BAD_REQUEST, format!("Stream error: {}", e));
            }
        }
    }
    let _ = file.flush().await;
    let _ = (peer, decoded_path);
    let status = if existed {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::CREATED
    };
    Response::builder().status(status).body(Body::empty()).unwrap()
}

async fn handle_propfind(target: &Path, decoded_path: &str, headers: &HeaderMap) -> Response<Body> {
    if !target.exists() {
        return simple_response(StatusCode::NOT_FOUND, "Not found");
    }
    let depth = headers
        .get("Depth")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("1");

    let mut xml = String::from(r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:">"#);
    if let Ok(meta) = tokio::fs::metadata(target).await {
        append_dav_response(&mut xml, decoded_path, target, &meta);
    }

    if depth != "0" && target.is_dir() {
        if let Ok(mut rd) = tokio::fs::read_dir(target).await {
            let base = if decoded_path.ends_with('/') {
                decoded_path.to_string()
            } else {
                format!("{}/", decoded_path)
            };
            while let Ok(Some(entry)) = rd.next_entry().await {
                let name = entry.file_name().to_string_lossy().into_owned();
                let child_path = format!("{}{}", base, name);
                if let Ok(meta) = entry.metadata().await {
                    append_dav_response(&mut xml, &child_path, &entry.path(), &meta);
                }
            }
        }
    }
    xml.push_str("</d:multistatus>");

    Response::builder()
        .status(StatusCode::MULTI_STATUS)
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .body(Body::from(xml))
        .unwrap()
}

fn append_dav_response(xml: &mut String, virtual_path: &str, fs_path: &Path, meta: &std::fs::Metadata) {
    let is_dir = meta.is_dir();
    let href = encode_href(virtual_path, is_dir);
    let display_name = fs_path
        .file_name()
        .map(|s| xml_escape(&s.to_string_lossy()))
        .unwrap_or_else(|| "/".to_string());
    let mtime: DateTime<Utc> = meta
        .modified()
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(|_| Utc::now());
    let last_mod = mtime.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    let etag = format!("\"{:x}-{:x}\"", meta.len(), mtime.timestamp());

    xml.push_str("<d:response>");
    xml.push_str(&format!("<d:href>{}</d:href>", href));
    xml.push_str("<d:propstat><d:prop>");
    xml.push_str(&format!("<d:displayname>{}</d:displayname>", display_name));
    xml.push_str(&format!("<d:getlastmodified>{}</d:getlastmodified>", last_mod));
    xml.push_str(&format!("<d:getetag>{}</d:getetag>", etag));
    if is_dir {
        xml.push_str("<d:resourcetype><d:collection/></d:resourcetype>");
    } else {
        let mime = guess_mime(fs_path);
        xml.push_str("<d:resourcetype/>");
        xml.push_str(&format!("<d:getcontentlength>{}</d:getcontentlength>", meta.len()));
        xml.push_str(&format!("<d:getcontenttype>{}</d:getcontenttype>", xml_escape(&mime)));
    }
    xml.push_str(
        "<d:supportedlock><d:lockentry><d:lockscope><d:exclusive/></d:lockscope><d:locktype><d:write/></d:locktype></d:lockentry></d:supportedlock>",
    );
    xml.push_str("</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>");
}

async fn handle_move_copy(
    state: &Arc<AppState>,
    peer: SocketAddr,
    root: &Path,
    src: &Path,
    headers: &HeaderMap,
    is_move: bool,
) -> Response<Body> {
    if !src.exists() {
        return simple_response(StatusCode::NOT_FOUND, "Source not found");
    }
    let dest_hdr = match headers.get("Destination").and_then(|v| v.to_str().ok()) {
        Some(h) => h,
        None => return simple_response(StatusCode::BAD_REQUEST, "Missing Destination header"),
    };
    let dest_path_raw = dest_hdr
        .parse::<Uri>()
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| dest_hdr.to_string());
    let dest_decoded = percent_decode_str(&dest_path_raw)
        .decode_utf8_lossy()
        .into_owned();
    let dest = match safe_join(root, &dest_decoded) {
        Ok(p) => p,
        Err(_) => return simple_response(StatusCode::FORBIDDEN, "Invalid destination path"),
    };
    let existed = dest.exists();
    if let Some(parent) = dest.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }

    let res: Result<()> = if is_move {
        if existed {
            if dest.is_dir() {
                let _ = tokio::fs::remove_dir_all(&dest).await;
            } else {
                let _ = tokio::fs::remove_file(&dest).await;
            }
        }
        tokio::fs::rename(src, &dest).await.map_err(|e| anyhow!(e))
    } else if src.is_dir() {
        copy_dir_recursive(src, &dest)
    } else {
        tokio::fs::copy(src, &dest)
            .await
            .map(|_| ())
            .map_err(|e| anyhow!(e))
    };

    match res {
        Ok(()) => {
            state
                .emit_event(
                    "http_files",
                    "info",
                    Some(peer.ip().to_string()),
                    format!("{} -> {}", if is_move { "MOVE" } else { "COPY" }, dest_decoded),
                )
                .await;
            let status = if existed {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::CREATED
            };
            Response::builder().status(status).body(Body::empty()).unwrap()
        }
        Err(e) => simple_response(StatusCode::INTERNAL_SERVER_ERROR, format!("Operation failed: {}", e)),
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in walkdir::WalkDir::new(src) {
        let entry = entry?;
        let rel = entry.path().strip_prefix(src)?;
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target)?;
        } else {
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn is_browser_request(headers: &HeaderMap) -> bool {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    ua.starts_with("Mozilla/") && accept.contains("text/html")
}

async fn serve_directory_html(dir: &Path, decoded_path: &str, is_head: bool) -> Response<Body> {
    let mut entries = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(ent)) = rd.next_entry().await {
            let name = ent.file_name().to_string_lossy().into_owned();
            if let Ok(meta) = ent.metadata().await {
                let is_dir = meta.is_dir();
                let size = if is_dir { 0 } else { meta.len() };
                let mtime: DateTime<Utc> = meta
                    .modified()
                    .map(DateTime::<Utc>::from)
                    .unwrap_or_else(|_| Utc::now());
                entries.push((name, is_dir, size, mtime));
            }
        }
    }
    entries.sort_by(|a, b| (!a.1, a.0.to_lowercase()).cmp(&(!b.1, b.0.to_lowercase())));

    let clean_path = if decoded_path.is_empty() { "/" } else { decoded_path };

    let mut rows = String::new();
    if clean_path != "/" {
        rows.push_str("<tr><td><a href=\"../\">..</a></td><td class=\"size\">-</td><td class=\"date\">-</td></tr>\n");
    }
    for (name, is_dir, size, mtime) in entries {
        let encoded = utf8_percent_encode(&name, PATH_ENCODE_SET).to_string();
        let href = if is_dir {
            format!("{}/", encoded)
        } else {
            encoded
        };
        let disp = html_escape(&name);
        let size_str = if is_dir {
            "-".to_string()
        } else {
            format_size(size)
        };
        let date_str = mtime.format("%Y-%m-%d %H:%M:%S UTC").to_string();
        rows.push_str(&format!(
            "<tr><td><a href=\"{}\">{}{}</a></td><td class=\"size\">{}</td><td class=\"date\">{}</td></tr>\n",
            href,
            disp,
            if is_dir { "/" } else { "" },
            size_str,
            date_str
        ));
    }

    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Index of {path}</title>
<style>
body{{font-family:system-ui,-apple-system,sans-serif;background:#090d16;color:#e2e8f0;margin:0;padding:2rem}}
.wrap{{max-width:980px;margin:0 auto}}
h1{{font-size:1.25rem;color:#38bdf8;margin-bottom:1rem}}
table{{width:100%;border-collapse:collapse;background:#0f172a;border-radius:10px;overflow:hidden;border:1px solid #1e293b}}
th,td{{text-align:left;padding:.7rem 1rem;border-bottom:1px solid #1e293b;font-size:.9rem}}
th{{color:#94a3b8;font-weight:600;background:#111c33}}
a{{color:#7dd3fc;text-decoration:none}}
a:hover{{text-decoration:underline;color:#bae6fd}}
tr:hover{{background:#16223a}}
.size{{color:#94a3b8}}
.date{{color:#94a3b8}}
</style></head><body><div class="wrap">
<h1>Index of {path}</h1>
<table><thead><tr><th>Name</th><th class="size">Size</th><th class="date">Modified</th></tr></thead><tbody>
{rows}</tbody></table>
</div></body></html>"#,
        path = html_escape(clean_path),
        rows = rows
    );

    let len = html.len();
    let builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::SERVER, "NetBork")
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CONTENT_LENGTH, len.to_string())
        .header("X-Content-Type-Options", "nosniff");
    if is_head {
        builder.body(Body::empty()).unwrap()
    } else {
        builder.body(Body::from(html)).unwrap()
    }
}

fn encode_href(path: &str, is_dir: bool) -> String {
    let mut normalized = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{}", path)
    };
    if is_dir && !normalized.ends_with('/') {
        normalized.push('/');
    }
    normalized
        .split('/')
        .map(|seg| utf8_percent_encode(seg, PATH_ENCODE_SET).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn html_escape(s: &str) -> String {
    xml_escape(s)
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", val, UNITS[idx])
    }
}

fn bytes_response(status: StatusCode, content_type: &str, body: Vec<u8>, is_head: bool) -> Response<Body> {
    let resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap())
        .header(header::CONTENT_LENGTH, body.len().to_string());
    if is_head {
        resp.body(Body::empty()).unwrap()
    } else {
        resp.body(Body::from(body)).unwrap()
    }
}

fn text_response(status: StatusCode, content_type: &str, body: String, is_head: bool) -> Response<Body> {
    let len = body.len();
    let resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap())
        .header(header::CONTENT_LENGTH, len.to_string());
    if is_head {
        resp.body(Body::empty()).unwrap()
    } else {
        resp.body(Body::from(body)).unwrap()
    }
}

fn simple_response(status: StatusCode, msg: impl Into<String>) -> Response<Body> {
    let body = msg.into();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(body))
        .unwrap()
}
