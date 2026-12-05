//! The data calls (devices, pairing, revoking) against a scripted stand-in server.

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

const ID: &str = "0b9d7a52-6a4e-4a0e-9a53-2d1d7cc0a111";

#[test]
fn lists_devices_with_the_users_token_and_the_anon_key() {
    let f = fake(vec![(
        200,
        r#"[{"id":"0b9d7a52-6a4e-4a0e-9a53-2d1d7cc0a111","name":"Work Mac","created_at":"2026-12-01T10:00:00Z","last_seen":null,"revoked_at":null},{"id":"x2","name":"Old","created_at":"2026-11-01T10:00:00Z","last_seen":"2026-11-02T10:00:00Z","revoked_at":"2026-11-03T10:00:00Z"}]"#,
    )]);
    let c = Client::new(&f.url, "anon-key").unwrap();
    let list = c.devices("user-token").unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "Work Mac");
    assert!(list[0].revoked_at.is_none());
    assert!(list[1].revoked_at.is_some());
    let req = f.seen.lock().unwrap()[0].clone();
    assert!(
        req.starts_with("GET /rest/v1/devices?select=id,name,created_at,last_seen,revoked_at"),
        "{req}"
    );
    let lower = req.to_ascii_lowercase();
    assert!(lower.contains("authorization: bearer user-token"));
    assert!(lower.contains("apikey: anon-key"));
}

#[test]
fn pairing_returns_the_one_time_code_and_hides_it_from_debug() {
    let f = fake(vec![(
        200,
        r#"[{"pairing_id":"p1","code":"rkp_secretsecret","expires_at":"2026-12-05T12:00:00Z"}]"#,
    )]);
    let c = Client::new(&f.url, "k").unwrap();
    let p = c.create_pairing("t", "  Laptop ").unwrap();
    assert_eq!(p.code, "rkp_secretsecret");
    assert_eq!(p.expires_at, "2026-12-05T12:00:00Z");
    assert!(!format!("{p:?}").contains("secretsecret"));
    let req = f.seen.lock().unwrap()[0].clone();
    assert!(
        req.starts_with("POST /rest/v1/rpc/create_pairing "),
        "{req}"
    );
    assert_eq!(body(&req), serde_json::json!({"p_device_name":"Laptop"}));
}

#[test]
fn bad_names_and_ids_never_reach_the_network() {
    let f = fake(vec![]);
    let c = Client::new(&f.url, "k").unwrap();
    for name in ["", "   ", "x\u{1b}y", &"n".repeat(65)] {
        assert!(
            matches!(c.create_pairing("t", name), Err(AuthError::Refused(_))),
            "{name:?}"
        );
    }
    for id in [
        "",
        "x",
        "../../auth",
        "0b9d7a52-6a4e-4a0e-9a53-2d1d7cc0a11",
        "0b9d7a52-6a4e-4a0e-9a53-2d1d7cc0a11g",
    ] {
        assert!(
            matches!(c.revoke_device("t", id), Err(AuthError::Refused(_))),
            "{id}"
        );
    }
    assert!(f.seen.lock().unwrap().is_empty());
}

#[test]
fn revoking_says_whether_it_was_theirs() {
    let f = fake(vec![(200, "true"), (200, "false")]);
    let c = Client::new(&f.url, "k").unwrap();
    assert!(c.revoke_device("t", ID).unwrap());
    assert!(!c.revoke_device("t", ID).unwrap());
    let req = f.seen.lock().unwrap()[0].clone();
    assert!(req.starts_with("POST /rest/v1/rpc/revoke_device "));
    assert_eq!(body(&req), serde_json::json!({"p_device_id": ID}));
}

#[test]
fn a_data_api_refusal_explains_itself_in_one_clean_line() {
    let f = fake(vec![(
        400,
        r#"{"code":"54000","message":"too many pairings waiting; use or wait out an earlier one\u001b[2J"}"#,
    )]);
    let e = Client::new(&f.url, "k")
        .unwrap()
        .create_pairing("t", "x")
        .unwrap_err();
    let text = e.to_string();
    assert!(text.contains("too many pairings waiting"), "{text}");
    assert!(!text.chars().any(|c| c.is_control()));
}

#[test]
fn signing_out_calls_the_server_and_never_fails_the_caller() {
    let f = fake(vec![(204, "")]);
    Client::new(&f.url, "k").unwrap().sign_out("user-token");
    let req = f.seen.lock().unwrap()[0].clone();
    assert!(
        req.starts_with("POST /auth/v1/logout?scope=local "),
        "{req}"
    );
    // A server that is not there is not an error either.
    Client::new("http://127.0.0.1:1", "k")
        .unwrap()
        .sign_out("t");
}
