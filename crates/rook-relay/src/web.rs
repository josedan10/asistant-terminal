//! The web viewer: a small static page the relay serves itself, so the page and the WebSocket it
//! talks to share one origin and one set of rules.
//!
//! The page is compiled in (nothing is read from disk at run time) and every response carries a
//! strict Content-Security-Policy: scripts and styles only from this origin, no inline script or
//! style, no `eval`, nothing framed, nothing posted anywhere. The files live in `apps/web/site`.

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

/// What the browser is allowed to do with the page. `connect-src 'self'` lets it open the relay's
/// own WebSocket and nothing else.
pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; object-src 'none'";

/// Where the page signs people in. The Supabase URL and anon key are public by design (the key only
/// lets a client start a sign-in), so the relay hands them to the page at `/config.json` and adds
/// that one origin, and nothing else, to `connect-src`.
#[derive(Debug, Clone)]
pub struct WebAuth {
    supabase_url: String,
    anon_key: String,
    origin: String,
}

impl WebAuth {
    /// `supabase_url` must be a bare `https` origin (plain http only for this computer, for tests).
    pub fn new(supabase_url: &str, anon_key: &str) -> Result<Self, String> {
        let url = supabase_url.trim().trim_end_matches('/');
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://").filter(|r| is_loopback(r)))
            .ok_or("the Supabase URL must use https")?;
        if rest.is_empty()
            || !rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
        {
            return Err(
                "the Supabase URL must be just an origin, like https://<ref>.supabase.co".into(),
            );
        }
        let key = anon_key.trim();
        if key.is_empty() || key.len() > 2048 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("the anon key is not valid".into());
        }
        Ok(Self {
            supabase_url: url.to_string(),
            anon_key: key.to_string(),
            origin: url.to_string(),
        })
    }

    /// The policy with this origin allowed for the page's sign-in calls.
    pub fn csp(&self) -> String {
        CSP.replace(
            "connect-src 'self'",
            &format!("connect-src 'self' {}", self.origin),
        )
    }
}

fn is_loopback(rest: &str) -> bool {
    let host = if rest.starts_with('[') {
        rest.split_inclusive(']').next().unwrap_or("")
    } else {
        rest.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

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
        "/auth.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../apps/web/site/auth.js"),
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

fn asset(content_type: &'static str, body: String, csp: &str) -> Response {
    let mut res = (StatusCode::OK, body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    // The page holds a live session's data: never keep a copy, and always check for a new build.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for (name, value) in HARDENING {
        // The policy is the one header that differs per deployment.
        if name == header::CONTENT_SECURITY_POLICY {
            continue;
        }
        h.insert(name, HeaderValue::from_static(value));
    }
    if let Ok(v) = HeaderValue::from_str(csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    res
}

/// Routes for the page's files, plus `/config.json` when sign-in is configured. Anything else is
/// not served here.
pub fn routes<S: Clone + Send + Sync + 'static>(auth: Option<&WebAuth>) -> Router<S> {
    let csp: Arc<str> = auth.map_or_else(|| CSP.into(), |a| a.csp().into());
    let mut router = ASSETS.iter().fold(Router::new(), |r, &(path, ct, body)| {
        let csp = csp.clone();
        r.route(
            path,
            get(move || {
                let csp = csp.clone();
                async move { asset(ct, body.to_string(), &csp) }
            }),
        )
    });
    if let Some(a) = auth {
        let body =
            serde_json::json!({ "supabaseUrl": a.supabase_url, "anonKey": a.anon_key }).to_string();
        let csp = csp.clone();
        router = router.route(
            "/config.json",
            get(move || {
                let (body, csp) = (body.clone(), csp.clone());
                async move { asset("application/json", body, &csp) }
            }),
        );
    }
    router
}
