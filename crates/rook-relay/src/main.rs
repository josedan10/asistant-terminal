//! `rook-relay`: serve the sync relay. Configuration comes from flags or the environment; keys
//! and device tokens are read from files so they never sit on a command line. Logs carry events
//! and ids, never message contents.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use rook_relay::auth::{Auth, MemoryDevices};
use rook_relay::config::load_devices;
use rook_relay::jwt::JwtVerifier;
use rook_relay::server::{Config, Relay};

/// Rook cloud relay: a daemon and its user's viewers meet here.
#[derive(Parser)]
#[command(name = "rook-relay", version, about)]
struct Cli {
    /// Address to listen on. Put TLS in front of it (the platform terminates it).
    #[arg(long, env = "ROOK_RELAY_BIND", default_value = "127.0.0.1:8080")]
    bind: std::net::SocketAddr,
    /// JWKS file with the token-signing public keys (ES256), re-read every 5 minutes.
    #[arg(long, env = "ROOK_RELAY_JWKS_FILE")]
    jwks_file: PathBuf,
    /// Expected `aud` claim of viewer tokens.
    #[arg(long, env = "ROOK_RELAY_AUDIENCE", default_value = "authenticated")]
    audience: String,
    /// Expected `iss` claim of viewer tokens (recommended).
    #[arg(long, env = "ROOK_RELAY_ISSUER")]
    issuer: Option<String>,
    /// Devices file (development store): see docs/SYNC.md.
    #[arg(long, env = "ROOK_RELAY_DEVICES_FILE")]
    devices_file: PathBuf,
}

async fn refresh_jwks(auth: Arc<Auth>, path: PathBuf) {
    let mut tick = tokio::time::interval(Duration::from_secs(300));
    tick.tick().await; // the first tick is immediate and the keys were just loaded
    loop {
        tick.tick().await;
        match std::fs::read_to_string(&path).map(|j| auth.set_jwks(&j)) {
            Ok(Ok(n)) => tracing::info!(keys = n, "jwks refreshed"),
            Ok(Err(e)) => tracing::warn!(error = %e, "jwks not usable; keeping the old keys"),
            Err(e) => tracing::warn!(error = %e, "jwks file unreadable; keeping the old keys"),
        }
    }
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install SIGTERM handler");
        tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stderr)
        .init();

    let mut jwt = JwtVerifier::new(cli.audience, cli.issuer);
    let jwks = std::fs::read_to_string(&cli.jwks_file)
        .with_context(|| format!("reading {}", cli.jwks_file.display()))?;
    let keys = jwt
        .set_jwks(&jwks)
        .with_context(|| format!("no usable signing key in {}", cli.jwks_file.display()))?;
    let devices = Arc::new(MemoryDevices::default());
    let json = std::fs::read_to_string(&cli.devices_file)
        .with_context(|| format!("reading {}", cli.devices_file.display()))?;
    let n = load_devices(&json, &devices)?;

    let auth = Arc::new(Auth::new(jwt, devices));
    tokio::spawn(refresh_jwks(auth.clone(), cli.jwks_file));
    let relay = Relay::new(auth, Config::default());
    let listener = tokio::net::TcpListener::bind(cli.bind)
        .await
        .with_context(|| format!("binding {}", cli.bind))?;
    tracing::info!(bind = %cli.bind, keys, devices = n, "rook-relay listening");
    axum::serve(listener, relay.service())
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}
