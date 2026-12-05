//! The auth client against a scripted stand-in server on loopback.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use rook_auth::Client;
use rook_auth::gotrue::AuthError;

struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<String>>>,
}

/// Serves the given (status, body) answers in order, one connection each, and records each raw
/// request (head and body).
fn fake(answers: Vec<(u16, &'static str)>) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for (status, body) in answers {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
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
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if raw.len() >= i + 4 + want {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&raw).into_owned());
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Fake {
        url: format!("{}127.0.0.1:{port}", "http://"),
        seen,
    }
}

/// The JSON body of a recorded request (ureq pretty-prints it, so compare parsed values).
fn body(req: &str) -> serde_json::Value {
    serde_json::from_str(req.split_once("\r\n\r\n").unwrap().1).unwrap()
}

const SESSION: &str = r#"{"access_token":"at-secret","refresh_token":"rt-secret","expires_at":1900000000,"expires_in":3600}"#;

#[test]
fn exchanges_a_code_with_the_verifier_and_the_anon_key() {
    let f = fake(vec![(200, SESSION)]);
    let c = Client::new(&f.url, "anon-key").unwrap();
    let s = c.exchange_code("the-code", "the-verifier").unwrap();
    assert_eq!(s.access_token, "at-secret");
    assert_eq!(s.expires_at, 1_900_000_000);
    let req = f.seen.lock().unwrap()[0].clone();
    assert!(
        req.starts_with("POST /auth/v1/token?grant_type=pkce"),
        "{req}"
    );
    assert!(req.to_ascii_lowercase().contains("apikey: anon-key"));
    assert_eq!(
        body(&req),
        serde_json::json!({"auth_code":"the-code","code_verifier":"the-verifier"})
    );
}

#[test]
fn refreshes_a_session() {
    let f = fake(vec![(200, SESSION)]);
    let c = Client::new(&f.url, "k").unwrap();
    c.refresh("old-rt").unwrap();
    let req = f.seen.lock().unwrap()[0].clone();
    assert!(req.starts_with("POST /auth/v1/token?grant_type=refresh_token"));
    assert_eq!(body(&req)["refresh_token"], "old-rt");
}

#[test]
fn a_refusal_reports_the_reason_and_never_the_tokens() {
    let f = fake(vec![(
        400,
        r#"{"error_description":"Invalid code\u001b[2J","access_token":"leak"}"#,
    )]);
    let c = Client::new(&f.url, "k").unwrap();
    let e = c.exchange_code("x", "y").unwrap_err();
    let text = e.to_string();
    assert!(matches!(e, AuthError::Refused(_)));
    assert!(text.contains("Invalid code"), "{text}");
    assert!(!text.contains("leak"));
    assert!(!text.chars().any(|ch| ch.is_control()));
}

#[test]
fn debug_output_hides_tokens_and_secrets() {
    let f = fake(vec![(200, SESSION)]);
    let s = Client::new(&f.url, "k").unwrap().refresh("r").unwrap();
    let shown = format!("{s:?}");
    assert!(
        !shown.contains("at-secret") && !shown.contains("rt-secret"),
        "{shown}"
    );
}

#[test]
fn totp_enrollment_then_verification_reaches_aal2() {
    let f = fake(vec![
        (
            200,
            r#"{"id":"f-1","type":"totp","totp":{"qr_code":"<svg/>","secret":"JBSWY3DP","uri":"otpauth://totp/Rook?secret=JBSWY3DP"}}"#,
        ),
        (200, r#"{"id":"ch-1","expires_at":1}"#),
        (200, SESSION),
    ]);
    let c = Client::new(&f.url, "k").unwrap();
    let e = c.enroll_totp("at", "Rook").unwrap();
    assert_eq!(e.factor_id, "f-1");
    assert!(e.uri.starts_with("otpauth://"));
    assert!(!format!("{e:?}").contains("JBSWY3DP"));
    c.verify_totp("at", &e.factor_id, " 123456 ").unwrap();
    let seen = f.seen.lock().unwrap().clone();
    assert!(seen[0].starts_with("POST /auth/v1/factors "));
    assert!(
        seen[0]
            .to_ascii_lowercase()
            .contains("authorization: bearer at")
    );
    assert!(seen[1].starts_with("POST /auth/v1/factors/f-1/challenge"));
    assert!(seen[2].starts_with("POST /auth/v1/factors/f-1/verify"));
    assert_eq!(
        body(&seen[2]),
        serde_json::json!({"challenge_id":"ch-1","code":"123456"})
    );
}

#[test]
fn bad_codes_and_factor_ids_never_reach_the_network() {
    let f = fake(vec![]);
    let c = Client::new(&f.url, "k").unwrap();
    for code in ["12345", "1234567", "12345a", ""] {
        assert!(
            matches!(c.verify_totp("at", "f-1", code), Err(AuthError::Refused(_))),
            "{code}"
        );
    }
    assert!(matches!(
        c.verify_totp("at", "../x", "123456"),
        Err(AuthError::Unexpected)
    ));
    assert!(f.seen.lock().unwrap().is_empty());
}

#[test]
fn finds_a_verified_totp_factor() {
    let f = fake(vec![(
        200,
        r#"{"id":"u","factors":[{"id":"a","factor_type":"totp","status":"unverified"},{"id":"b","factor_type":"totp","status":"verified"}]}"#,
    )]);
    let c = Client::new(&f.url, "k").unwrap();
    assert_eq!(c.verified_totp("at").unwrap().as_deref(), Some("b"));
}

#[test]
fn plain_http_is_only_for_loopback() {
    assert!(Client::new("https://abc.supabase.co", "k").is_ok());
    assert!(Client::new(&format!("{}localhost:54321", "http://"), "k").is_ok());
    assert!(Client::new(&format!("{}[::1]:1/", "http://"), "k").is_ok());
    for bad in [
        format!("{}abc.supabase.co", "http://"),
        format!("{}127.0.0.1.evil.com", "http://"),
        format!("{}localhost@evil.com", "http://"),
        "ftp://x".to_string(),
        "https://a b".to_string(),
    ] {
        assert!(
            matches!(Client::new(&bad, "k"), Err(AuthError::Insecure)),
            "{bad}"
        );
    }
}

#[test]
fn the_authorize_url_carries_the_challenge_and_escapes_the_redirect() {
    let c = Client::new("https://abc.supabase.co/", "k").unwrap();
    let u = c.authorize_url("github", "http://127.0.0.1:9/callback", "CH-llenge_1");
    assert!(u.starts_with("https://abc.supabase.co/auth/v1/authorize?provider=github&redirect_to=http%3A%2F%2F127.0.0.1%3A9%2Fcallback"));
    assert!(u.ends_with("code_challenge=CH-llenge_1&code_challenge_method=s256"));
}

#[test]
fn a_session_reports_the_assurance_level_its_token_claims() {
    use base64::Engine as _;
    let token = |claims: &str| {
        let b = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        format!("{}.{}.sig", b(r#"{"alg":"ES256"}"#), b(claims))
    };
    let session = |t: String| {
        let json = format!(r#"{{"access_token":"{t}","refresh_token":"r","expires_at":1}}"#);
        serde_json::from_str::<rook_auth::Session>(&json).unwrap()
    };
    assert_eq!(
        session(token(r#"{"aal":"aal2"}"#)).aal().as_deref(),
        Some("aal2")
    );
    assert_eq!(
        session(token(r#"{"aal":"aal1"}"#)).aal().as_deref(),
        Some("aal1")
    );
    assert_eq!(session(token(r#"{"sub":"u"}"#)).aal(), None);
    assert_eq!(session("not-a-jwt".into()).aal(), None);
    assert_eq!(session("a.!!!.c".into()).aal(), None);
}
