use assert_cmd::Command;
use predicates::prelude::*;

#[test]
fn prints_version() {
    Command::cargo_bin("rook-relay")
        .unwrap()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn rejects_unknown_flags() {
    Command::cargo_bin("rook-relay")
        .unwrap()
        .arg("--nope")
        .assert()
        .failure();
}

fn files(jwks: &str, devices: &str) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let (j, d) = (
        dir.path().join("jwks.json"),
        dir.path().join("devices.json"),
    );
    std::fs::write(&j, jwks).unwrap();
    std::fs::write(&d, devices).unwrap();
    (dir, j, d)
}

#[test]
fn refuses_to_start_without_a_usable_signing_key() {
    let (_dir, j, d) = files(r#"{"keys":[]}"#, "[]");
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--bind", "127.0.0.1:0", "--jwks-file"])
        .arg(&j)
        .arg("--devices-file")
        .arg(&d)
        .assert()
        .failure()
        .stderr(predicate::str::contains("no usable signing key"));
}

#[test]
fn refuses_to_start_with_a_bad_devices_file() {
    let key = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"k","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;
    let (_dir, j, d) = files(key, "not json");
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--bind", "127.0.0.1:0", "--jwks-file"])
        .arg(&j)
        .arg("--devices-file")
        .arg(&d)
        .assert()
        .failure()
        .stderr(predicate::str::contains("devices file"));
}

#[test]
fn serves_health_and_stops_on_sigterm() {
    use std::io::{Read, Write};
    let key = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"k","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;
    let (_dir, j, d) = files(key, "[]");
    // Find a free port, then hand it to the relay.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("rook-relay"))
        .args(["--bind", &format!("127.0.0.1:{port}"), "--jwks-file"])
        .arg(&j)
        .arg("--devices-file")
        .arg(&d)
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut body = String::new();
    for _ in 0..100 {
        // A reset while the server is still starting is just "not ready yet".
        if let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port))
            && c.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
                .is_ok()
            && c.read_to_string(&mut body).is_ok()
        {
            break;
        }
        body.clear();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
}

#[test]
fn needs_a_device_store_and_refuses_two() {
    let key = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"k","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;
    let (_dir, j, d) = files(key, "[]");
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--bind", "127.0.0.1:0", "--jwks-file"])
        .arg(&j)
        .assert()
        .failure()
        .stderr(predicate::str::contains("--database-url or --devices-file"));
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--jwks-file"])
        .arg(&j)
        .arg("--devices-file")
        .arg(&d)
        .args([
            "--database-url",
            "postgres://u:p@127.0.0.1/db?sslmode=disable",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn an_unreachable_database_stops_startup_without_printing_the_password() {
    let key = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"k","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;
    let (_dir, j, _d) = files(key, "[]");
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--bind", "127.0.0.1:0", "--jwks-file"])
        .arg(&j)
        .env(
            "ROOK_RELAY_DATABASE_URL",
            "postgres://svc:hunter2-secret@127.0.0.1:1/rook?sslmode=disable",
        )
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("not reachable")
                .and(predicate::str::contains("hunter2").not()),
        );
}

#[test]
fn a_plain_database_connection_to_another_host_is_refused() {
    let key = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"k","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;
    let (_dir, j, _d) = files(key, "[]");
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--jwks-file"])
        .arg(&j)
        .env(
            "ROOK_RELAY_DATABASE_URL",
            "postgres://svc:hunter2-secret@db.example.com/rook?sslmode=disable",
        )
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("only allowed to this computer")
                .and(predicate::str::contains("hunter2").not()),
        );
}

fn serve_keys(body: &'static str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut s) = conn else { return };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("{}127.0.0.1:{port}/jwks.json", "http://")
}

const KEY: &str = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"k","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#;

#[test]
fn starts_with_keys_fetched_from_an_address_and_serves_health() {
    use std::io::{Read, Write};
    let url = serve_keys(KEY);
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("devices.json");
    std::fs::write(&d, "[]").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("rook-relay"))
        .args(["--bind", &format!("127.0.0.1:{port}"), "--jwks-url", &url])
        .arg("--devices-file")
        .arg(&d)
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut body = String::new();
    for _ in 0..50 {
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            write!(
                s,
                "GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let _ = s.read_to_string(&mut body);
            if body.ends_with("ok") {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
}

#[test]
fn refuses_to_start_when_the_address_serves_no_usable_key() {
    let url = serve_keys(r#"{"keys":[]}"#);
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("devices.json");
    std::fs::write(&d, "[]").unwrap();
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--bind", "127.0.0.1:0", "--jwks-url", &url])
        .arg("--devices-file")
        .arg(&d)
        .assert()
        .failure()
        .stderr(predicate::str::contains("no usable signing key"));
}

#[test]
fn refuses_a_plain_http_keys_address_that_is_not_this_computer() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("devices.json");
    std::fs::write(&d, "[]").unwrap();
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args([
            "--jwks-url",
            &format!("{}keys.example.com/jwks.json", "http://"),
        ])
        .arg("--devices-file")
        .arg(&d)
        .assert()
        .failure()
        .stderr(predicate::str::contains("https"));
}

#[test]
fn needs_exactly_one_source_of_keys() {
    Command::cargo_bin("rook-relay")
        .unwrap()
        .assert()
        .failure()
        .stderr(predicate::str::contains("--jwks-file or --jwks-url"));
    Command::cargo_bin("rook-relay")
        .unwrap()
        .args(["--jwks-file", "a.json", "--jwks-url", "https://x.example/j"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn audit_retention_is_zero_or_at_least_a_week() {
    for bad in ["1", "6", "-3", "soon"] {
        Command::cargo_bin("rook-relay")
            .unwrap()
            .arg(format!("--audit-retention-days={bad}"))
            .assert()
            .failure()
            .stderr(predicate::str::contains("audit-retention-days"));
    }
    // Valid values get past argument parsing and fail later, for the missing keys.
    for ok in ["0", "7", "90"] {
        Command::cargo_bin("rook-relay")
            .unwrap()
            .arg(format!("--audit-retention-days={ok}"))
            .assert()
            .failure()
            .stderr(predicate::str::contains("--jwks-file or --jwks-url"));
    }
}
