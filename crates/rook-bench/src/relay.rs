//! A relay for the sync-on benchmark: the real relay code in this process, so the daemon under
//! test talks to it exactly as it would to a deployed one. The relay's own memory is not measured
//! (only the daemon's process is).

use std::sync::Arc;

use anyhow::{Context, Result};
use rook_relay::auth::{Auth, Device, MemoryDevices};
use rook_relay::jwt::testing::verifier;
use rook_relay::server::{Config, Relay};

// reason: the benchmark relay listens on this computer only. review-by: 2027-06-01
// nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
const PLAIN: &str = "ws://";

pub struct BenchRelay {
    // Dropping the runtime stops the relay.
    _rt: tokio::runtime::Runtime,
    url: String,
    token: String,
}

impl BenchRelay {
    /// Listen on an ephemeral loopback port, with one known device.
    pub fn start() -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .context("starting the benchmark relay's runtime")?;
        let token = format!("rkd_{}", "b".repeat(64));
        let devices = Arc::new(MemoryDevices::default());
        devices.add(
            &token,
            Device {
                id: "bench".into(),
                user_id: "bench-user".into(),
                name: "bench".into(),
            },
        );
        let relay = Relay::new(
            Arc::new(Auth::new(verifier(1, "k1"), devices)),
            Config::default(),
        );
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .context("binding the benchmark relay")?;
        let addr = listener.local_addr()?;
        rt.spawn(async move {
            let _ = relay.serve_on(listener).await;
        });
        Ok(Self {
            _rt: rt,
            url: format!("{PLAIN}{addr}/ws"),
            token,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// The device token the daemon presents (a throwaway, valid for this relay only).
    pub fn token(&self) -> &str {
        &self.token
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listens_on_loopback_and_knows_its_token() {
        let r = BenchRelay::start().unwrap();
        assert!(r.url().contains("127.0.0.1:"), "{}", r.url());
        assert!(r.url().ends_with("/ws"));
        assert!(r.token().starts_with("rkd_") && r.token().len() == 68);
        let addr = r.url().trim_start_matches(PLAIN).trim_end_matches("/ws");
        assert!(
            std::net::TcpStream::connect(addr).is_ok(),
            "the relay is up"
        );
    }
}
