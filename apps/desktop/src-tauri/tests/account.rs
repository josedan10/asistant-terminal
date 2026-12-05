//! The desktop's signed-in state against a stand-in auth and data server on loopback.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use desktop_lib::account::{Account, AccountError, Stage};
use rook_auth::gotrue::AuthError;
use serde_json::{Value, json};

type Handler = dyn Fn(&str, &str, &Value) -> (u16, Value) + Send + Sync;

struct Auth {
    url: String,
    seen: Arc<Mutex<Vec<(String, Value)>>>,
}

/// An auth server answering by method and path. Every request is recorded as (head, body).
fn auth(handler: Arc<Handler>) -> Auth {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut s) = conn else { return };
            let (head, body) = read_request(&mut s);
            let mut parts = head.lines().next().unwrap_or("").split(' ');
            let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            log.lock().unwrap().push((head.clone(), parsed.clone()));
            let (status, reply) = handler(method, path, &parsed);
            let reply = reply.to_string();
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    Auth {
        url: format!("{}127.0.0.1:{port}", "http://"),
        seen,
    }
}

fn read_request(s: &mut TcpStream) -> (String, String) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = s.read(&mut buf).unwrap_or(0);
        raw.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&raw).into_owned();
        if let Some(i) = text.find("\r\n\r\n") {
            let want = text
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            if raw.len() >= i + 4 + want {
                let (h, b) = text.split_at(i + 4);
                return (h.to_string(), b.to_string());
            }
        }
        if n == 0 {
            return (String::new(), String::new());
        }
    }
}

const ID: &str = "0b9d7a52-6a4e-4a0e-9a53-2d1d7cc0a111";

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// Start `sign_in` on a thread; give back its handle and the address it would open.
fn begin(
    account: &Arc<Account>,
    auth: &Auth,
    timeout: Duration,
) -> (
    thread::JoinHandle<Result<desktop_lib::account::Step, AccountError>>,
    String,
) {
    let (tx, rx) = mpsc::channel();
    let (a, url) = (account.clone(), auth.url.clone());
    let h = thread::spawn(move || {
        a.sign_in(&url, "anon-public", timeout, &|u| {
            tx.send(u.to_string()).unwrap();
        })
    });
    let shown = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let redirect = shown
        .split(['?', '&'])
        .find_map(|p| p.strip_prefix("redirect_to="))
        .map(decode)
        .unwrap();
    (h, redirect)
}

fn browser_returns(redirect: &str, code: &str) {
    let addr = redirect
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap();
    let mut s = TcpStream::connect(addr).unwrap();
    write!(s, "GET /callback?code={code} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut page = String::new();
    s.read_to_string(&mut page).unwrap();
}

fn tokens(access: &str, expires_at: u64) -> Value {
    json!({"access_token": access, "refresh_token": format!("{access}-refresh"), "expires_at": expires_at})
}

const FAR: u64 = 4_000_000_000;

/// GitHub done, authenticator enrolled (code 123456), a data API with one device.
fn server(aal2_expires: u64) -> Arc<Handler> {
    Arc::new(move |method, path, body| match (method, path) {
        ("POST", p) if p.starts_with("/auth/v1/token?grant_type=pkce") => {
            (200, tokens("aal1-token", FAR))
        }
        ("POST", p) if p.starts_with("/auth/v1/token?grant_type=refresh_token") => {
            (200, tokens("refreshed-token", FAR))
        }
        ("GET", "/auth/v1/user") => (
            200,
            json!({"factors":[{"id":"f1","factor_type":"totp","status":"verified"}]}),
        ),
        ("POST", "/auth/v1/factors/f1/challenge") => (200, json!({"id":"c1"})),
        ("POST", "/auth/v1/factors/f1/verify") if body["code"] == "123456" => {
            (200, tokens("aal2-token", aal2_expires))
        }
        ("POST", "/auth/v1/factors/f1/verify") => (400, json!({"msg":"Invalid TOTP code"})),
        ("POST", p) if p.starts_with("/auth/v1/logout") => (204, Value::Null),
        ("GET", p) if p.starts_with("/rest/v1/devices") => (
            200,
            json!([{"id": ID, "name": "Work Mac", "created_at": "2026-12-01T10:00:00Z", "last_seen": null, "revoked_at": null}]),
        ),
        ("POST", "/rest/v1/rpc/create_pairing") => (
            200,
            json!([{"pairing_id":"p","code":"rkp_secretsecret","expires_at":"2026-12-05T12:00:00Z"}]),
        ),
        ("POST", "/rest/v1/rpc/revoke_device") => (200, json!(true)),
        _ => (404, json!({"msg":"no such route"})),
    })
}

fn signed_in(auth: &Auth) -> Arc<Account> {
    let account = Arc::new(Account::default());
    let (h, redirect) = begin(&account, auth, Duration::from_secs(5));
    browser_returns(&redirect, "the-code");
    h.join().unwrap().unwrap();
    assert_eq!(account.verify("123456").unwrap(), Stage::SignedIn);
    account
}

#[test]
fn the_whole_sign_in_ends_with_an_aal2_session_that_the_data_calls_use() {
    let auth = auth(server(FAR));
    let account = Arc::new(Account::default());
    assert_eq!(account.stage(), Stage::SignedOut);
    let (h, redirect) = begin(&account, &auth, Duration::from_secs(5));
    browser_returns(&redirect, "the-code");
    let step = h.join().unwrap().unwrap();
    assert_eq!(step.stage, Stage::NeedsCode);
    assert!(
        step.enrollment.is_none(),
        "already enrolled: no secret shown"
    );
    assert_eq!(account.stage(), Stage::NeedsCode);

    // A wrong code leaves the person at the same step.
    assert!(matches!(
        account.verify("000000"),
        Err(AccountError::Auth(AuthError::Refused(_)))
    ));
    assert_eq!(account.stage(), Stage::NeedsCode);
    assert_eq!(account.verify("123456").unwrap(), Stage::SignedIn);

    let devices = account.devices().unwrap();
    assert_eq!(devices[0].name, "Work Mac");
    let seen = auth.seen.lock().unwrap();
    let get = seen
        .iter()
        .find(|(h, _)| h.starts_with("GET /rest/v1/devices"))
        .unwrap();
    // The data call carries the two-factor token, never the first one.
    let head = get.0.to_ascii_lowercase();
    assert!(head.contains("authorization: bearer aal2-token"), "{head}");
    assert!(!head.contains("aal1-token"));
    assert!(head.contains("apikey: anon-public"));
}

#[test]
fn a_first_sign_in_shows_the_secret_once_and_never_in_debug() {
    let handler: Arc<Handler> = Arc::new(|method, path, body| match (method, path) {
        ("POST", p) if p.starts_with("/auth/v1/token?grant_type=pkce") => {
            (200, tokens("aal1", FAR))
        }
        ("GET", "/auth/v1/user") => (200, json!({"factors":[]})),
        ("POST", "/auth/v1/factors") => (
            200,
            json!({"id":"f9","totp":{"secret":"JBSWY3DP","uri":"otpauth://totp/Rook?secret=JBSWY3DP"}}),
        ),
        ("POST", "/auth/v1/factors/f9/challenge") => (200, json!({"id":"c"})),
        ("POST", "/auth/v1/factors/f9/verify") if body["code"] == "654321" => {
            (200, tokens("aal2", FAR))
        }
        _ => (400, json!({"msg":"nope"})),
    });
    let auth = auth(handler);
    let account = Arc::new(Account::default());
    let (h, redirect) = begin(&account, &auth, Duration::from_secs(5));
    browser_returns(&redirect, "c");
    let step = h.join().unwrap().unwrap();
    let e = step.enrollment.clone().unwrap();
    assert_eq!(e.secret, "JBSWY3DP");
    assert!(e.uri.starts_with("otpauth://"));
    assert!(!format!("{step:?}").contains("JBSWY3DP"));
    assert_eq!(account.verify("654321").unwrap(), Stage::SignedIn);
}

#[test]
fn nothing_works_before_signing_in() {
    let account = Account::default();
    assert!(matches!(account.devices(), Err(AccountError::NotSignedIn)));
    assert!(matches!(account.revoke(ID), Err(AccountError::NotSignedIn)));
    assert!(matches!(
        account.create_pairing("x"),
        Err(AccountError::NotSignedIn)
    ));
    assert!(matches!(
        account.verify("123456"),
        Err(AccountError::NoCodeExpected)
    ));
}

#[test]
fn only_one_sign_in_waits_for_the_browser_at_a_time_and_a_timeout_frees_the_slot() {
    let auth = auth(server(FAR));
    let account = Arc::new(Account::default());
    let (first, _redirect) = begin(&account, &auth, Duration::from_millis(700));
    let second = account.sign_in(&auth.url, "k", Duration::from_secs(1), &|_| {});
    assert!(matches!(second, Err(AccountError::Busy)));
    assert!(matches!(
        first.join().unwrap(),
        Err(AccountError::Callback(_))
    ));
    assert_eq!(account.stage(), Stage::SignedOut);
    // The slot is free again.
    let (again, redirect) = begin(&account, &auth, Duration::from_secs(5));
    browser_returns(&redirect, "c");
    assert!(again.join().unwrap().is_ok());
}

#[test]
fn pairing_and_revoking_go_through_the_signed_in_session() {
    let auth = auth(server(FAR));
    let account = signed_in(&auth);
    let p = account.create_pairing("Laptop").unwrap();
    assert_eq!(p.code, "rkp_secretsecret");
    assert!(!format!("{p:?}").contains("secretsecret"));
    assert!(account.revoke(ID).unwrap());
    assert!(matches!(
        account.revoke("../x"),
        Err(AccountError::Auth(AuthError::Refused(_)))
    ));
    let seen = auth.seen.lock().unwrap();
    let find = |prefix: &str| seen.iter().find(|(h, _)| h.starts_with(prefix)).unwrap();
    let pairing = find("POST /rest/v1/rpc/create_pairing");
    assert!(
        pairing
            .0
            .to_ascii_lowercase()
            .contains("authorization: bearer aal2-token")
    );
    assert_eq!(pairing.1, json!({"p_device_name": "Laptop"}));
    assert_eq!(
        find("POST /rest/v1/rpc/revoke_device").1,
        json!({"p_device_id": ID})
    );
}

#[test]
fn a_session_about_to_expire_is_refreshed_before_the_call() {
    // The two-factor session expires in ten seconds: well inside the minute of margin.
    let soon = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 10;
    let auth = auth(server(soon));
    let account = signed_in(&auth);
    account.devices().unwrap();
    let seen = auth.seen.lock().unwrap();
    let heads: Vec<&str> = seen.iter().map(|(h, _)| h.as_str()).collect();
    let refresh = heads
        .iter()
        .position(|h| h.contains("grant_type=refresh_token"))
        .unwrap();
    let list = heads
        .iter()
        .position(|h| h.starts_with("GET /rest/v1/devices"))
        .unwrap();
    assert!(refresh < list, "refreshed first: {heads:?}");
    assert_eq!(seen[refresh].1["refresh_token"], "aal2-token-refresh");
}

#[test]
fn a_refused_refresh_ends_the_session() {
    let soon = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 10;
    let inner = server(soon);
    let auth = auth(Arc::new(move |m, p, b| {
        if p.contains("grant_type=refresh_token") {
            (400, json!({"msg":"Invalid Refresh Token"}))
        } else {
            inner(m, p, b)
        }
    }));
    let account = signed_in(&auth);
    assert!(account.devices().is_err());
    assert_eq!(account.stage(), Stage::SignedOut);
}

#[test]
fn signing_out_forgets_the_session_and_tells_the_server() {
    let auth = auth(server(FAR));
    let account = signed_in(&auth);
    account.sign_out();
    assert_eq!(account.stage(), Stage::SignedOut);
    assert!(matches!(account.devices(), Err(AccountError::NotSignedIn)));
    let seen = auth.seen.lock().unwrap();
    assert!(
        seen.iter()
            .any(|(h, _)| h.starts_with("POST /auth/v1/logout"))
    );
    // Signing out when already out is harmless.
    drop(seen);
    account.sign_out();
}

#[test]
fn a_plain_http_project_url_is_refused() {
    let account = Account::default();
    let bad = format!("{}abc.supabase.co", "http://");
    let r = account.sign_in(&bad, "k", Duration::from_millis(50), &|_| {
        panic!("must not open a browser")
    });
    assert!(matches!(r, Err(AccountError::Auth(AuthError::Insecure))));
}
