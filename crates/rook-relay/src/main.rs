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
use rook_relay::keys::KeySource;
use rook_relay::pg::Postgres;
use rook_relay::server::{Config, Relay};

/// Rook cloud relay: a daemon and its user's viewers meet here.
#[derive(Parser)]
#[command(name = "rook-relay", version, about)]
struct Cli {
    /// Address to listen on. Put TLS in front of it (the platform terminates it).
    #[arg(long, env = "ROOK_RELAY_BIND", default_value = "127.0.0.1:8080")]
    bind: std::net::SocketAddr,
    /// JWKS file with the token-signing public keys (ES256), re-read every 5 minutes.
    #[arg(long, env = "ROOK_RELAY_JWKS_FILE", conflicts_with = "jwks_url")]
    jwks_file: Option<PathBuf>,
    /// Or fetch the keys from this address (for Supabase:
    /// `https://<project>.supabase.co/auth/v1/.well-known/jwks.json`), every 5 minutes. https only.
    #[arg(long, env = "ROOK_RELAY_JWKS_URL")]
    jwks_url: Option<String>,
    /// Expected `aud` claim of viewer tokens.
    #[arg(long, env = "ROOK_RELAY_AUDIENCE", default_value = "authenticated")]
    audience: String,
    /// Expected `iss` claim of viewer tokens (recommended).
    #[arg(long, env = "ROOK_RELAY_ISSUER")]
    issuer: Option<String>,
    /// Devices file (development store): see docs/SYNC.md. Use this or `--database-url`.
    #[arg(long, env = "ROOK_RELAY_DEVICES_FILE", conflicts_with = "database_url")]
    devices_file: Option<PathBuf>,
    /// Postgres connection string of the Supabase project (service role). Holds a password:
    /// prefer the environment variable, and never put it on a command line you share. Enables
    /// device lookup, pairing and the audit log. TLS is required except to this computer.
    #[arg(long, env = "ROOK_RELAY_DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    /// Extra CA certificates (PEM) to trust for the database, if the provider's is not a system root.
    #[arg(long, env = "ROOK_RELAY_DATABASE_CA_FILE", requires = "database_url")]
    database_ca_file: Option<PathBuf>,
    /// Delete audit rows older than this many days, once a day (at least 7; 0 keeps them forever).
    /// Only applies with `--database-url`.
    #[arg(
        long,
        env = "ROOK_RELAY_AUDIT_RETENTION_DAYS",
        default_value_t = 90,
        value_parser = retention_days
    )]
    audit_retention_days: u32,
    /// Take the client address (for pairing limits) from this header, for example
    /// `fly-client-ip`. Only behind a proxy that sets it and strips any copy from the client.
    #[arg(long, env = "ROOK_RELAY_CLIENT_IP_HEADER")]
    client_ip_header: Option<String>,
    /// Supabase project URL for the web page's sign-in (public). Together with the anon key it
    /// turns on "Sign in with GitHub" on the page and lets the page talk to that one origin.
    #[arg(
        long,
        env = "ROOK_RELAY_WEB_SUPABASE_URL",
        requires = "web_supabase_anon_key"
    )]
    web_supabase_url: Option<String>,
    /// The project's anon key (public by design; never the service_role key).
    #[arg(
        long,
        env = "ROOK_RELAY_WEB_SUPABASE_ANON_KEY",
        requires = "web_supabase_url"
    )]
    web_supabase_anon_key: Option<String>,
}

/// Read the keys without holding up the async runtime.
async fn load_keys(source: KeySource) -> anyhow::Result<String> {
    Ok(tokio::task::spawn_blocking(move || source.load()).await??)
}

async fn refresh_jwks(auth: Arc<Auth>, source: KeySource) {
    let mut tick = tokio::time::interval(Duration::from_secs(300));
    tick.tick().await; // the first tick is immediate and the keys were just loaded
    loop {
        tick.tick().await;
        match load_keys(source.clone()).await.map(|j| auth.set_jwks(&j)) {
            Ok(Ok(n)) => tracing::info!(keys = n, "jwks refreshed"),
            Ok(Err(e)) => tracing::warn!(error = %e, "jwks not usable; keeping the old keys"),
            Err(e) => tracing::warn!(error = %e, "jwks not readable; keeping the old keys"),
        }
    }
}

/// 0 (keep forever) or at least 7 days: a small number is almost certainly a mistake.
fn retention_days(s: &str) -> Result<u32, String> {
    let n: u32 = s
        .parse()
        .map_err(|_| "a whole number of days".to_string())?;
    if n == 0 || n >= 7 {
        Ok(n)
    } else {
        Err("0 (keep forever) or at least 7 days".into())
    }
}

/// Once a day: forget ended pairings and audit rows past the retention. Counts only in the log.
async fn maintain(pg: Arc<Postgres>, audit_days: u32) {
    let mut tick = tokio::time::interval(Duration::from_secs(24 * 60 * 60));
    loop {
        tick.tick().await; // the first tick is immediate: clean up at startup too
        let days = (audit_days > 0).then_some(audit_days);
        match pg.purge(days).await {
            Ok((pairings, audit)) => tracing::info!(pairings, audit, "housekeeping done"),
            Err(e) => tracing::warn!(error = %e, "housekeeping failed; will try again tomorrow"),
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
    let key_source = match (cli.jwks_file, cli.jwks_url) {
        (Some(f), None) => KeySource::File(f),
        (None, Some(u)) => KeySource::url(&u)?,
        _ => anyhow::bail!("give --jwks-file or --jwks-url"),
    };
    let jwks = load_keys(key_source.clone())
        .await
        .with_context(|| format!("reading the signing keys from {}", key_source.describe()))?;
    let keys = jwt
        .set_jwks(&jwks)
        .with_context(|| format!("no usable signing key in {}", key_source.describe()))?;
    let web_auth = match (&cli.web_supabase_url, &cli.web_supabase_anon_key) {
        (Some(u), Some(k)) => {
            Some(rook_relay::web::WebAuth::new(u, k).map_err(|e| anyhow::anyhow!(e))?)
        }
        _ => None,
    };
    let cfg = Config {
        client_ip_header: cli.client_ip_header,
        web_auth,
        ..Config::default()
    };
    let (auth, relay, devices_known);
    if let Some(url) = cli.database_url {
        let pg = Arc::new(Postgres::new(&url, cli.database_ca_file.as_deref())?);
        // Fail at startup, not on the first computer to connect, if the schema is not there.
        pg.check()
            .await
            .context("the database is not reachable or lacks the Rook schema")?;
        devices_known = "database".to_string();
        auth = Arc::new(Auth::new(jwt, pg.clone()));
        relay = Relay::with_parts(auth.clone(), Some(pg.clone()), Some(pg.clone()), cfg);
        tokio::spawn(relay.clone().sweep_revoked_forever(Duration::from_secs(60)));
        tokio::spawn(maintain(pg, cli.audit_retention_days));
    } else {
        let path = cli
            .devices_file
            .context("give --database-url or --devices-file")?;
        let devices = Arc::new(MemoryDevices::default());
        let json = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        devices_known = load_devices(&json, &devices)?.to_string();
        auth = Arc::new(Auth::new(jwt, devices));
        relay = Relay::new(auth.clone(), cfg);
    }

    tokio::spawn(refresh_jwks(auth, key_source));
    let listener = tokio::net::TcpListener::bind(cli.bind)
        .await
        .with_context(|| format!("binding {}", cli.bind))?;
    tracing::info!(bind = %cli.bind, keys, devices = %devices_known, "rook-relay listening");
    axum::serve(listener, relay.service())
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}
