//! The web viewer: a small static page the relay serves itself, so the page and the WebSocket it
//! talks to share one origin and one set of rules.
//!
//! The page is compiled in (nothing is read from disk at run time) and every response carries a
//! strict Content-Security-Policy: scripts and styles only from this origin, no inline script or
//! style, no `eval`, nothing framed, nothing posted anywhere. The files live in `apps/web/site`.

use axum::Router;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

/// What the browser is allowed to do with the page. `connect-src 'self'` lets it open the relay's
/// own WebSocket and nothing else.
pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; object-src 'none'";

/// Served path, content type and body for every file of the page.
pub const ASSETS: &[(&str, &str, &str)] = &[
    (
        "/",
        "text/html; charset=utf-8",
        include_str!("../../../apps/web/site/index.html"),
    ),
    (
        "/app.css",
        "text/css; charset=utf-8",
        include_str!("../../../apps/web/site/app.css"),
    ),
    (
        "/icon.svg",
        "image/svg+xml",
        include_str!("../../../apps/web/site/icon.svg"),
    ),
    (
        "/main.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../apps/web/site/main.js"),
    ),
    (
        "/app.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../apps/web/site/app.js"),
    ),
    (
        "/board.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../apps/web/site/board.js"),
    ),
    (
        "/client.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../apps/web/site/client.js"),
    ),
    (
        "/format.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../apps/web/site/format.js"),
    ),
    (
        "/view.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../apps/web/site/view.js"),
    ),
];

const HARDENING: [(HeaderName, &str); 7] = [
    (header::CONTENT_SECURITY_POLICY, CSP),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::X_FRAME_OPTIONS, "DENY"),
    (header::REFERRER_POLICY, "no-referrer"),
    (
        header::STRICT_TRANSPORT_SECURITY,
        "max-age=31536000; includeSubDomains",
    ),
    (
        HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    ),
    (
        HeaderName::from_static("permissions-policy"),
        "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
    ),
];

fn asset(content_type: &'static str, body: &'static str) -> Response {
    let mut res = (StatusCode::OK, body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    // The page holds a live session's data: never keep a copy, and always check for a new build.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for (name, value) in HARDENING {
        h.insert(name, HeaderValue::from_static(value));
    }
    res
}

/// Routes for the page's files. Anything else is not served here.
pub fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    ASSETS.iter().fold(Router::new(), |r, &(path, ct, body)| {
        r.route(path, get(move || async move { asset(ct, body) }))
    })
}
