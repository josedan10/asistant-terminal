//! The web viewer's files as a browser receives them: served, hardened, and free of anything the
//! Content-Security-Policy would have to be loosened for.

use std::sync::Arc;

use rook_relay::auth::{Auth, MemoryDevices};
use rook_relay::jwt::testing::verifier;
use rook_relay::server::{Config, Relay};
use rook_relay::web::{ASSETS, CSP};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn serve() -> std::net::SocketAddr {
    let relay = Relay::new(
        Arc::new(Auth::new(
            verifier(1, "k1"),
            Arc::new(MemoryDevices::default()),
        )),
        Config::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { relay.serve_on(listener).await.unwrap() });
    addr
}

async fn request(addr: std::net::SocketAddr, method: &str, path: &str) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!("{method} {path} HTTP/1.1\r\nHost: relay\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Reply {
        status,
        headers,
        body: body.to_string(),
    }
}

#[tokio::test]
async fn every_file_is_served_with_the_hardening_headers() {
    let addr = serve().await;
    for (path, content_type, body) in ASSETS {
        let r = request(addr, "GET", path).await;
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.header("content-type"), Some(*content_type), "{path}");
        assert_eq!(r.header("content-security-policy"), Some(CSP), "{path}");
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(r.header("x-frame-options"), Some("DENY"), "{path}");
        assert_eq!(r.header("referrer-policy"), Some("no-referrer"), "{path}");
        assert_eq!(r.header("cache-control"), Some("no-store"), "{path}");
        assert_eq!(
            r.header("cross-origin-opener-policy"),
            Some("same-origin"),
            "{path}"
        );
        assert!(r.header("strict-transport-security").is_some(), "{path}");
        assert!(r.header("permissions-policy").is_some(), "{path}");
        assert_eq!(r.body, *body, "{path} is the file that was built in");
    }
}

#[tokio::test]
async fn the_policy_allows_only_this_origin_and_no_inline_or_eval() {
    for banned in [
        "unsafe-inline",
        "unsafe-eval",
        "data:",
        "blob:",
        "http:",
        "https:",
        "*",
    ] {
        assert!(
            !CSP.contains(banned),
            "the policy must not contain {banned}"
        );
    }
    for needed in [
        "default-src 'none'",
        "script-src 'self'",
        "style-src 'self'",
        "connect-src 'self'",
        "frame-ancestors 'none'",
        "base-uri 'none'",
        "form-action 'none'",
        "object-src 'none'",
    ] {
        assert!(CSP.contains(needed), "missing {needed}");
    }
}

#[tokio::test]
async fn the_page_has_no_inline_script_style_or_event_handlers() {
    let html = ASSETS.iter().find(|a| a.0 == "/").unwrap().2;
    assert!(!html.contains("javascript:"));
    assert!(!html.contains("style="), "inline style attribute");
    assert!(!html.contains("<style"), "inline style element");
    let lower = html.to_ascii_lowercase();
    for tag in lower.split("<script").skip(1) {
        let open = tag.split('>').next().unwrap();
        assert!(open.contains("src=\""), "an inline <script>: {open}");
        let after = tag.split_once('>').unwrap().1;
        assert!(
            after.trim_start().starts_with("</script>"),
            "a script element with a body"
        );
    }
    // No on* handler attributes (onclick=, onerror=, ...).
    for word in lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '=') {
        assert!(
            !(word.starts_with("on") && word.ends_with('=') && word.len() > 3),
            "an event handler attribute: {word}"
        );
    }
}

#[tokio::test]
async fn the_page_never_writes_html_or_runs_strings_as_code() {
    for (path, _, body) in ASSETS.iter().filter(|a| a.0.ends_with(".js")) {
        for banned in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            "new Function",
            "localStorage",
            "sessionStorage",
            "document.cookie",
        ] {
            assert!(!body.contains(banned), "{path} uses {banned}");
        }
        assert!(
            !body.contains("http://") && !body.contains("https://"),
            "{path} names an outside host"
        );
    }
}

#[tokio::test]
async fn every_file_the_page_refers_to_is_served() {
    let html = ASSETS.iter().find(|a| a.0 == "/").unwrap().2;
    let served: Vec<&str> = ASSETS.iter().map(|a| a.0).collect();
    for attr in ["src=\"", "href=\""] {
        for part in html.split(attr).skip(1) {
            let path = part.split('"').next().unwrap();
            assert!(
                served.contains(&path),
                "{path} is referenced but not served"
            );
        }
    }
    // Scripts import their neighbours by relative path.
    for (_, _, body) in ASSETS.iter().filter(|a| a.0.ends_with(".js")) {
        for part in body.split("from \"./").skip(1) {
            let name = format!("/{}", part.split('"').next().unwrap());
            assert!(
                served.contains(&name.as_str()),
                "{name} is imported but not served"
            );
        }
    }
}

#[tokio::test]
async fn only_get_works_and_other_paths_are_not_served() {
    let addr = serve().await;
    assert_eq!(request(addr, "GET", "/healthz").await.status, 200);
    assert_eq!(request(addr, "GET", "/nope").await.status, 404);
    assert_eq!(request(addr, "GET", "/../Cargo.toml").await.status, 404);
    assert_eq!(request(addr, "GET", "/main.js/extra").await.status, 404);
    assert_eq!(request(addr, "POST", "/").await.status, 405);
    let head = request(addr, "HEAD", "/").await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
}
