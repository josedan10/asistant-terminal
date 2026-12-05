//! Fetching the signing keys from an address, against a scripted stand-in server on loopback.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use rook_relay::keys::{KeyError, KeySource};

const KEY: &str = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"k","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;

struct Fake {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

/// Answers each connection with the next (status, extra header, body) and records the request line.
fn fake(answers: Vec<(u16, &'static str, String)>) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    thread::spawn(move || {
        for (status, header, body) in answers {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            log.lock()
                .unwrap()
                .push(head.lines().next().unwrap_or("").to_string());
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\n{header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Fake {
        url: format!(
            "{}127.0.0.1:{port}/auth/v1/.well-known/jwks.json",
            "http://"
        ),
        requests,
    }
}

fn load(f: &Fake) -> Result<String, KeyError> {
    KeySource::url(&f.url).unwrap().load()
}

#[test]
fn fetches_the_keys_from_the_address() {
    let f = fake(vec![(200, "", KEY.to_string())]);
    assert_eq!(load(&f).unwrap(), KEY);
    assert_eq!(
        f.requests.lock().unwrap()[0],
        "GET /auth/v1/.well-known/jwks.json HTTP/1.1"
    );
}

#[test]
fn a_server_error_is_an_error_not_empty_keys() {
    let f = fake(vec![(500, "", "oops".into())]);
    let e = load(&f).unwrap_err();
    assert!(matches!(e, KeyError::Fetch(_)), "{e}");
}

#[test]
fn a_redirect_is_not_followed() {
    let f = fake(vec![
        (
            302,
            "Location: http://127.0.0.1:1/elsewhere\r\n",
            String::new(),
        ),
        (200, "", KEY.to_string()),
    ]);
    assert!(load(&f).is_err());
    assert_eq!(
        f.requests.lock().unwrap().len(),
        1,
        "only the first address was asked"
    );
}

#[test]
fn something_too_big_to_be_a_key_set_is_refused() {
    let f = fake(vec![(200, "", "x".repeat(70 * 1024))]);
    assert!(matches!(load(&f), Err(KeyError::Fetch(_))));
}

#[test]
fn an_address_nobody_answers_is_an_error() {
    let src = KeySource::url(&format!("{}127.0.0.1:1/jwks.json", "http://")).unwrap();
    assert!(matches!(src.load(), Err(KeyError::Fetch(_))));
}

#[test]
fn the_address_must_be_https_or_this_computer() {
    assert!(KeySource::url("https://abc.supabase.co/auth/v1/.well-known/jwks.json").is_ok());
    assert!(KeySource::url(&format!("{}localhost:9/j", "http://")).is_ok());
    for bad in [
        format!("{}abc.supabase.co/j", "http://"),
        format!("{}127.0.0.1.evil.com/j", "http://"),
        format!("{}localhost@evil.com/j", "http://"),
        "ftp://x/j".to_string(),
        "https://a b/j".to_string(),
        String::new(),
    ] {
        assert!(
            matches!(KeySource::url(&bad), Err(KeyError::Insecure)),
            "{bad}"
        );
    }
}

#[test]
fn a_file_source_reports_a_missing_file() {
    let src = KeySource::File("/nonexistent/jwks.json".into());
    assert!(matches!(src.load(), Err(KeyError::File(_))));
}
