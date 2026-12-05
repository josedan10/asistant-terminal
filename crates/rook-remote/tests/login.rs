//! `rook-remote login` and the saved session, against a stand-in auth server on loopback.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use rook_auth::pkce::challenge_for;
use rook_remote::session;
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
            let mut parts = head.split(' ');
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
                return (h.lines().next().unwrap_or("").to_string(), b.to_string());
            }
        }
        if n == 0 {
            return (String::new(), String::new());
        }
    }
}

fn tokens(access: &str, expires_at: u64) -> Value {
    json!({"access_token": access, "refresh_token": format!("{access}-refresh"), "expires_at": expires_at})
}

const FAR: u64 = 4_000_000_000;

/// GitHub done, authenticator already enrolled; the code is `123456`.
fn enrolled() -> Arc<Handler> {
    Arc::new(|method, path, body| match (method, path) {
        ("POST", p) if p.starts_with("/auth/v1/token?grant_type=pkce") => {
            (200, tokens("aal1-token", FAR))
        }
        ("GET", "/auth/v1/user") => (
            200,
            json!({"factors":[{"id":"f1","factor_type":"totp","status":"verified"}]}),
        ),
        ("POST", "/auth/v1/factors/f1/challenge") => (200, json!({"id":"c1"})),
        ("POST", "/auth/v1/factors/f1/verify") if body["code"] == "123456" => {
            (200, tokens("aal2-token", FAR))
        }
        ("POST", "/auth/v1/factors/f1/verify") => (400, json!({"msg":"Invalid TOTP code"})),
        _ => (404, json!({"msg":"no such route"})),
    })
}

struct Login {
    child: Child,
    redirect: String,
    challenge: String,
}

fn spawn_login(auth: &Auth, session_file: &std::path::Path) -> Login {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rook-remote"))
        .args(["login", "--no-browser", "--supabase-url", &auth.url])
        .args(["--anon-key", "anon-public"])
        .arg("--session-file")
        .arg(session_file)
        .env_remove("ROOK_REMOTE_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = read_until(child.stdout.as_mut().unwrap(), "Waiting for the browser");
    let url = out
        .lines()
        .find(|l| l.starts_with("http"))
        .unwrap()
        .to_string();
    let query = |k: &str| {
        url.split(['?', '&'])
            .find_map(|p| p.strip_prefix(&format!("{k}=")))
            .map(decode)
            .unwrap()
    };
    assert!(url.contains("/auth/v1/authorize?provider=github"), "{url}");
    assert!(url.ends_with("code_challenge_method=s256"));
    Login {
        child,
        redirect: query("redirect_to"),
        challenge: query("code_challenge"),
    }
}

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

/// Read what the program prints, byte by byte, until `needle` appears (prompts have no newline).
fn read_until(r: &mut impl Read, needle: &str) -> String {
    let mut got = Vec::new();
    let mut byte = [0u8; 1];
    while !String::from_utf8_lossy(&got).contains(needle) {
        assert_eq!(
            r.read(&mut byte).unwrap(),
            1,
            "output ended before {needle:?}"
        );
        got.push(byte[0]);
    }
    String::from_utf8_lossy(&got).into_owned()
}

/// The browser coming back to the loopback address with a code.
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
    assert!(page.starts_with("HTTP/1.1 200"));
}

fn finish(mut l: Login, code_line: &str) -> (bool, String, String) {
    let stdin = l.child.stdin.as_mut().unwrap();
    writeln!(stdin, "{code_line}").unwrap();
    drop(l.child.stdin.take());
    let o = l.child.wait_with_output().unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn login_with_an_enrolled_authenticator_saves_a_private_aal2_session() {
    let a = auth(enrolled());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cfg").join("session.json");
    let mut l = spawn_login(&a, &file);
    browser_returns(&l.redirect, "the-code");
    read_until(l.child.stdout.as_mut().unwrap(), "authenticator app: ");
    let challenge = l.challenge.clone();
    let (ok, out, err) = finish(l, "123456");
    assert!(ok, "{out}\n{err}");
    assert!(out.contains("Signed in"), "{out}");
    // Name what leaked without printing it.
    for (what, needle) in [
        ("the final access token", "aal2-token"),
        ("the first access token", "aal1-token"),
        ("a refresh token", "refresh"),
    ] {
        assert!(
            !out.contains(needle) && !err.contains(needle),
            "{what} reached the terminal"
        );
    }

    let stored = session::load(&file).unwrap();
    assert_eq!(stored.access_token, "aal2-token");
    assert_eq!(stored.refresh_token, "aal2-token-refresh");
    assert_eq!(stored.supabase_url, a.url);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // The code was exchanged with the verifier that matches the challenge in the URL.
    let seen = a.seen.lock().unwrap();
    let exchange = seen
        .iter()
        .find(|(h, _)| h.contains("grant_type=pkce"))
        .unwrap();
    assert_eq!(exchange.1["auth_code"], "the-code");
    assert_eq!(
        challenge_for(exchange.1["code_verifier"].as_str().unwrap()),
        challenge
    );
}

#[test]
fn a_first_login_enrolls_an_authenticator_and_shows_the_secret_once() {
    let handler: Arc<Handler> = Arc::new(|method, path, body| match (method, path) {
        ("POST", p) if p.starts_with("/auth/v1/token?grant_type=pkce") => {
            (200, tokens("aal1", FAR))
        }
        ("GET", "/auth/v1/user") => (200, json!({"factors":[]})),
        ("POST", "/auth/v1/factors") => (
            200,
            json!({"id":"f9","totp":{"secret":"JBSWY3DP","uri":"otpauth://totp/Rook?secret=JBSWY3DP"}}),
        ),
        ("POST", "/auth/v1/factors/f9/challenge") => (200, json!({"id":"c9"})),
        ("POST", "/auth/v1/factors/f9/verify") if body["code"] == "654321" => {
            (200, tokens("aal2", FAR))
        }
        _ => (400, json!({"msg":"nope"})),
    });
    let a = auth(handler);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("s.json");
    let mut l = spawn_login(&a, &file);
    browser_returns(&l.redirect, "c");
    let shown = read_until(l.child.stdout.as_mut().unwrap(), "authenticator app: ");
    assert!(
        shown.contains("secret: JBSWY3DP") && shown.contains("otpauth://"),
        "{shown}"
    );
    let (ok, out, err) = finish(l, "654321");
    assert!(ok, "{out}\n{err}");
    assert_eq!(session::load(&file).unwrap().access_token, "aal2");
}

#[test]
fn three_wrong_codes_fail_and_leave_no_session() {
    let a = auth(enrolled());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("s.json");
    let mut l = spawn_login(&a, &file);
    browser_returns(&l.redirect, "c");
    read_until(l.child.stdout.as_mut().unwrap(), "authenticator app: ");
    let (ok, out, err) = finish(l, "000000\n111111\n222222");
    assert!(!ok);
    assert!(out.contains("Try again"), "{out}");
    assert!(err.contains("too many wrong codes"), "{err}");
    assert!(!file.exists());
}

#[test]
fn an_expired_session_is_refreshed_and_saved() {
    let a = auth(Arc::new(|method, path, body| match (method, path) {
        ("POST", p) if p.starts_with("/auth/v1/token?grant_type=refresh_token") => {
            assert_eq!(body["refresh_token"], "old-refresh");
            (200, tokens("new-token", FAR))
        }
        _ => (404, json!({})),
    }));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("s.json");
    let old = session::Stored {
        supabase_url: a.url.clone(),
        anon_key: "anon-public".into(),
        access_token: "old-token".into(),
        refresh_token: "old-refresh".into(),
        expires_at: 100,
    };
    session::save(&file, &old).unwrap();
    // Still valid: no network.
    assert_eq!(session::fresh_token(&file, 10).unwrap(), "old-token");
    assert!(a.seen.lock().unwrap().is_empty());
    // About to expire: refreshed, and the new session is what is on disk.
    assert_eq!(session::fresh_token(&file, 80).unwrap(), "new-token");
    assert_eq!(
        session::load(&file).unwrap().refresh_token,
        "new-token-refresh"
    );
}

#[test]
fn a_refused_refresh_says_to_log_in_again() {
    let a = auth(Arc::new(|_, _, _| {
        (400, json!({"msg":"Invalid Refresh Token"}))
    }));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("s.json");
    let stale = session::Stored {
        supabase_url: a.url.clone(),
        anon_key: "k".into(),
        access_token: "a".into(),
        refresh_token: "r".into(),
        expires_at: 1,
    };
    session::save(&file, &stale).unwrap();
    let e = session::fresh_token(&file, 1000).unwrap_err().to_string();
    assert!(e.contains("rook-remote login"), "{e}");
    assert!(!e.contains("\"r\""));
}

#[test]
fn without_any_token_the_viewer_says_to_log_in_and_logout_forgets_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("s.json");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rook-remote"))
            .args([
                "--relay",
                &format!("{}127.0.0.1:1", rook_remote::url::PLAIN_PREFIX),
            ])
            .arg("--session-file")
            .arg(&file)
            .args(args)
            .env_remove("ROOK_REMOTE_TOKEN")
            .output()
            .unwrap()
    };
    let o = run(&["computers"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("rook-remote login"));

    session::save(
        &file,
        &session::Stored {
            supabase_url: "https://x.supabase.co".into(),
            anon_key: "k".into(),
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: FAR,
        },
    )
    .unwrap();
    let o = run(&["logout"]);
    assert!(o.status.success());
    assert!(!file.exists());
    assert!(String::from_utf8_lossy(&run(&["logout"]).stdout).contains("no saved session"));
}
