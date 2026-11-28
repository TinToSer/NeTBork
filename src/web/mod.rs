pub mod api;
pub mod tls;

use crate::state::AppState;
use anyhow::{Context, Result};
use axum::body::Body;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use rust_embed::RustEmbed;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower_http::cors::{Any, CorsLayer};

#[derive(RustEmbed)]
#[folder = "frontend/dist"]
struct EmbeddedFrontend;

pub fn build_web_router(state: Arc<AppState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .nest("/api", api::api_router())
        .fallback(serve_embedded_spa)
        .layer(cors)
        .with_state(state)
}

async fn serve_embedded_spa(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let asset_path = if path.is_empty() { "index.html" } else { path };

    if let Some(content) = EmbeddedFrontend::get(asset_path) {
        let mime = mime_guess::from_path(asset_path)
            .first_or_octet_stream()
            .essence_str()
            .to_string();
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .body(Body::from(content.data.into_owned()))
            .unwrap();
    }

    // SPA client-side route fallback -> index.html
    if let Some(index) = EmbeddedFrontend::get("index.html") {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Body::from(index.data.into_owned()))
            .unwrap();
    }

    (
        StatusCode::NOT_FOUND,
        "Embedded NetBork frontend assets not found. Run `npm run build` in frontend/ before compiling.",
    )
        .into_response()
}

pub async fn run_admin_web_ui(state: Arc<AppState>) -> Result<()> {
    let cfg = state.config.read().await.web_ui.clone();
    let bind_str = format!("{}:{}", cfg.bind_ip, cfg.port);
    let addr: SocketAddr = bind_str
        .parse()
        .with_context(|| format!("Invalid Web UI bind address: {}", bind_str))?;

    let app = build_web_router(state.clone());
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind Web UI on {}", addr))?;

    axum::serve(listener, app).await?;
    Ok(())
}
