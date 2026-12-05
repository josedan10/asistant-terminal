//! The loopback listener that catches the browser's redirect after GitHub sign-in.
//!
//! It binds 127.0.0.1 on a random port, answers one useful request and stops. There is no `state`
//! check on purpose: PKCE already makes a code that this process did not ask for useless.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum CallbackError {
    #[error("could not listen on the loopback address: {0}")]
    Bind(String),
    #[error("sign-in was not finished in time")]
    Timeout,
    #[error("the provider refused the sign-in: {0}")]
    Denied(String),
}

pub struct Loopback {
    listener: TcpListener,
    port: u16,
}

const PAGE: &str = "<!doctype html><meta charset=utf-8><title>Rook</title>\
<body style=\"font:16px system-ui;margin:3rem\"><p>Signed in. You can close this tab and return to Rook.</p>";
const REQUEST_LIMIT: usize = 8 * 1024;

impl Loopback {
    pub fn bind() -> Result<Self, CallbackError> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .map_err(|e| CallbackError::Bind(e.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|e| CallbackError::Bind(e.to_string()))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| CallbackError::Bind(e.to_string()))?;
        Ok(Self { listener, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The address to register as the redirect (no secret in it).
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.port)
    }

    /// Wait for `GET /callback?code=...`. Anything else gets a 404 and the wait goes on.
    pub fn wait_for_code(&self, timeout: Duration) -> Result<String, CallbackError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(outcome) = handle(stream) {
                        return outcome;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(CallbackError::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

fn handle(mut stream: TcpStream) -> Option<Result<String, CallbackError>> {
    // The accepted socket must block (with a short leash), whatever the listener does.
    stream.set_nonblocking(false).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok()?;
    let mut buf = [0u8; REQUEST_LIMIT];
    let mut len = 0;
    while len < buf.len() {
        match stream.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => {
                len += n;
                if buf[..len].windows(2).any(|w| w == b"\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&buf[..len]);
    let line = text.lines().next().unwrap_or("");
    let outcome = parse_request_line(line);
    let (status, body) = match &outcome {
        Some(Ok(_)) => ("200 OK", PAGE),
        Some(Err(_)) => ("200 OK", "Sign-in was refused. Return to Rook."),
        None => ("404 Not Found", "not found"),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    outcome
}

fn parse_request_line(line: &str) -> Option<Result<String, CallbackError>> {
    let mut parts = line.split(' ');
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let query = target.strip_prefix("/callback?")?;
    let mut code = None;
    let mut error = None;
    let mut detail = None;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "code" => code = Some(v.to_string()),
            "error_description" => detail = Some(decode(v)),
            "error" => error = Some(decode(v)),
            _ => {}
        }
    }
    if let Some(c) = code.filter(|c| !c.is_empty() && c.len() <= 512) {
        return Some(Ok(c));
    }
    detail
        .or(error)
        .map(|e| Err(CallbackError::Denied(e.chars().take(120).collect())))
}

/// Minimal percent-decoding for the short error text; control characters are dropped.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && s.is_char_boundary(i + 1) && s.is_char_boundary(i + 3) => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out)
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(port: u16, target: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(s, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn catches_the_code_and_answers_the_browser() {
        let l = Loopback::bind().unwrap();
        let port = l.port();
        assert_eq!(
            l.redirect_uri(),
            format!("http://127.0.0.1:{port}/callback")
        );
        let t = std::thread::spawn(move || get(port, "/callback?code=abc123"));
        assert_eq!(l.wait_for_code(Duration::from_secs(5)).unwrap(), "abc123");
        let page = t.join().unwrap();
        assert!(page.starts_with("HTTP/1.1 200"));
        assert!(page.contains("no-store"));
    }

    #[test]
    fn ignores_stray_requests_until_the_real_one_arrives() {
        let l = Loopback::bind().unwrap();
        let port = l.port();
        let t = std::thread::spawn(move || {
            let a = get(port, "/favicon.ico");
            let b = get(port, "/callback");
            let c = get(port, "/callback?code=real");
            (a, b, c)
        });
        assert_eq!(l.wait_for_code(Duration::from_secs(5)).unwrap(), "real");
        let (a, b, _) = t.join().unwrap();
        assert!(a.starts_with("HTTP/1.1 404"));
        assert!(b.starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn a_refusal_from_the_provider_is_reported_without_control_characters() {
        let l = Loopback::bind().unwrap();
        let port = l.port();
        let t = std::thread::spawn(move || {
            get(
                port,
                "/callback?error=access_denied&error_description=User%20said%20no%1B%5B2J",
            )
        });
        let err = l.wait_for_code(Duration::from_secs(5)).unwrap_err();
        t.join().unwrap();
        assert_eq!(err, CallbackError::Denied("User said no[2J".into()));
    }

    #[test]
    fn gives_up_after_the_timeout() {
        let l = Loopback::bind().unwrap();
        assert_eq!(
            l.wait_for_code(Duration::from_millis(100)),
            Err(CallbackError::Timeout)
        );
    }

    #[test]
    fn only_loopback_is_bound_and_oversized_codes_are_ignored() {
        let l = Loopback::bind().unwrap();
        assert!(l.listener.local_addr().unwrap().ip().is_loopback());
        let huge = "a".repeat(600);
        assert!(parse_request_line(&format!("GET /callback?code={huge} HTTP/1.1")).is_none());
        assert!(parse_request_line("POST /callback?code=x HTTP/1.1").is_none());
    }
}
