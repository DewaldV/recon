use askama::Template;
use axum::{Json, Router, extract::State, response::Html, routing::get};

use super::{AppState, asset, render};
use crate::Result;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/manifest.webmanifest",
            get(|| async {
                asset(
                    "application/manifest+json",
                    include_str!("../../static/manifest.webmanifest"),
                )
            }),
        )
        .route(
            "/sw.js",
            get(|| async { asset("text/javascript", include_str!("../../static/sw.js")) }),
        )
        .route(
            "/assets/pwa.js",
            get(|| async { asset("text/javascript", include_str!("../../static/pwa.js")) }),
        )
        .route(
            "/assets/share-store.js",
            get(|| async {
                asset(
                    "text/javascript",
                    include_str!("../../static/share-store.js"),
                )
            }),
        )
        .route(
            "/assets/share.js",
            get(|| async { asset("text/javascript", include_str!("../../static/share.js")) }),
        )
        .route(
            "/assets/icon-192.png",
            get(|| async {
                (
                    [("content-type", "image/png")],
                    include_bytes!("../../static/icon-192.png").as_slice(),
                )
            }),
        )
        .route(
            "/assets/icon-512.png",
            get(|| async {
                (
                    [("content-type", "image/png")],
                    include_bytes!("../../static/icon-512.png").as_slice(),
                )
            }),
        )
        .route("/share", get(page))
        .route("/share/session", get(session))
    // POST /share-target is handled only by the installed service worker.
    // Shared bytes stay on the device until a normal authenticated CSV import.
}

#[derive(Template)]
#[template(path = "share.html")]
struct Share;

async fn page() -> Result<Html<String>> {
    render(Share)
}

async fn session(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "csrf": state.0.csrf }))
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
