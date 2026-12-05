//! The relay's Postgres side: it looks up devices, redeems pairings and writes the audit log by
//! calling the functions and tables of `supabase/migrations` as the service role.
//!
//! One connection, opened on first use and again after it breaks. TLS is required (certificates
//! are verified against the system roots and an optional extra CA file) except to loopback.
//! Nothing here logs a connection string, a token or a code.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustls_pki_types::{CertificateDer, pem::PemObject};
use tokio::sync::Mutex;
use tokio_postgres::config::{Host, SslMode};
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Config, NoTls};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::audit::AuditSink;
use crate::auth::{BoxFut, Device, DeviceStore, StoreError};
use crate::hub::AuditRecord;
use crate::pairing::PairingStore;

const TIMEOUT: Duration = Duration::from_secs(5);

pub struct Postgres {
    config: Config,
    tls: Option<MakeRustlsConnect>,
    client: Mutex<Option<Arc<Client>>>,
}

fn is_loopback(host: &Host) -> bool {
    match host {
        Host::Tcp(h) => {
            h == "localhost"
                || h.parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }
        #[cfg(unix)]
        Host::Unix(_) => true,
    }
}

fn store_err(what: &str, e: &tokio_postgres::Error) -> StoreError {
    // The SQLSTATE says what went wrong without echoing anything a server might put in a message.
    let code = e.code().map_or("none", SqlState::code);
    StoreError(format!("{what} failed (sqlstate {code})"))
}

impl Postgres {
    /// `url` is a `postgres://` connection string. `extra_ca` is a PEM file of additional roots
    /// (for example a provider's CA that the system does not know).
    pub fn new(url: &str, extra_ca: Option<&Path>) -> Result<Self, StoreError> {
        let mut config: Config = url
            .parse()
            .map_err(|_| StoreError("the database url is not valid".into()))?;
        let hosts = config.get_hosts();
        if hosts.is_empty() {
            return Err(StoreError("the database url has no host".into()));
        }
        let plain_ok = hosts.iter().all(is_loopback);
        let tls = match config.get_ssl_mode() {
            SslMode::Disable if plain_ok => None,
            SslMode::Disable => {
                return Err(StoreError(
                    "an unencrypted database connection is only allowed to this computer".into(),
                ));
            }
            _ => {
                // Never fall back to plain text: `prefer` is treated as `require`.
                config.ssl_mode(SslMode::Require);
                Some(make_tls(extra_ca)?)
            }
        };
        Ok(Self {
            config,
            tls,
            client: Mutex::new(None),
        })
    }

    async fn connect(&self) -> Result<Client, StoreError> {
        let attempt = async {
            match &self.tls {
                Some(tls) => {
                    let (client, conn) = self.config.connect(tls.clone()).await?;
                    tokio::spawn(async move {
                        let _ = conn.await;
                    });
                    Ok::<_, tokio_postgres::Error>(client)
                }
                None => {
                    let (client, conn) = self.config.connect(NoTls).await?;
                    tokio::spawn(async move {
                        let _ = conn.await;
                    });
                    Ok(client)
                }
            }
        };
        match tokio::time::timeout(TIMEOUT, attempt).await {
            Ok(Ok(c)) => Ok(c),
            Ok(Err(e)) => Err(store_err("connecting to the database", &e)),
            Err(_) => Err(StoreError("connecting to the database timed out".into())),
        }
    }

    /// The live connection, opening a new one if there is none or it has closed.
    async fn client(&self) -> Result<Arc<Client>, StoreError> {
        let mut slot = self.client.lock().await;
        if let Some(c) = slot.as_ref()
            && !c.is_closed()
        {
            return Ok(c.clone());
        }
        let c = Arc::new(self.connect().await?);
        *slot = Some(c.clone());
        Ok(c)
    }

    /// Housekeeping: forget pairings that ended long ago and, when `audit_days` is given, audit rows
    /// older than that. Returns (pairings, audit rows) removed.
    pub async fn purge(&self, audit_days: Option<u32>) -> Result<(i64, i64), StoreError> {
        let c = self.client().await?;
        let ask = |what: &'static str, sql: &'static str, days: Option<i32>| {
            let c = c.clone();
            async move {
                let row = match days {
                    Some(d) => tokio::time::timeout(TIMEOUT, c.query_one(sql, &[&d])).await,
                    None => tokio::time::timeout(TIMEOUT, c.query_one(sql, &[])).await,
                }
                .map_err(|_| StoreError("the database timed out".into()))?
                .map_err(|e| store_err(what, &e))?;
                Ok::<i64, StoreError>(row.get(0))
            }
        };
        let pairings = ask("purging pairings", "select public.purge_pairings()", None).await?;
        let audit = match audit_days {
            Some(d) => {
                let d = i32::try_from(d).map_err(|_| StoreError("too many days".into()))?;
                ask(
                    "purging the audit log",
                    "select public.purge_audit($1)",
                    Some(d),
                )
                .await?
            }
            None => 0,
        };
        Ok((pairings, audit))
    }

    /// Can the database be reached and does it have the schema? (`/readyz`, startup check.)
    pub async fn check(&self) -> Result<(), StoreError> {
        let c = self.client().await?;
        tokio::time::timeout(
            TIMEOUT,
            c.query_one("select count(*) from public.devices", &[]),
        )
        .await
        .map_err(|_| StoreError("the database timed out".into()))?
        .map_err(|e| store_err("checking the schema", &e))?;
        Ok(())
    }
}

fn make_tls(extra_ca: Option<&Path>) -> Result<MakeRustlsConnect, StoreError> {
    let mut roots = rustls::RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    roots.add_parsable_certificates(native.certs);
    if let Some(path) = extra_ca {
        let certs = CertificateDer::pem_file_iter(path)
            .and_then(|it| it.collect::<Result<Vec<_>, _>>())
            .map_err(|_| StoreError("the extra CA file is not valid PEM".into()))?;
        let (added, _) = roots.add_parsable_certificates(certs);
        if added == 0 {
            return Err(StoreError("the extra CA file holds no certificate".into()));
        }
    }
    if roots.is_empty() {
        return Err(StoreError(
            "no trusted certificate authorities were found".into(),
        ));
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| StoreError("no usable TLS version".into()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

impl DeviceStore for Postgres {
    fn find<'a>(&'a self, token_hash: &'a str) -> BoxFut<'a, Result<Option<Device>, StoreError>> {
        Box::pin(async move {
            let c = self.client().await?;
            let row = tokio::time::timeout(
                TIMEOUT,
                c.query_opt(
                    "select id::text, user_id::text, name from public.find_device($1)",
                    &[&token_hash],
                ),
            )
            .await
            .map_err(|_| StoreError("the database timed out".into()))?
            .map_err(|e| store_err("looking up a device", &e))?;
            Ok(row.map(|r| Device {
                id: r.get(0),
                user_id: r.get(1),
                name: r.get(2),
            }))
        })
    }

    fn gone<'a>(&'a self, device_ids: &'a [String]) -> BoxFut<'a, Result<Vec<String>, StoreError>> {
        Box::pin(async move {
            if device_ids.is_empty() {
                return Ok(Vec::new());
            }
            let c = self.client().await?;
            let rows = tokio::time::timeout(
                TIMEOUT,
                c.query(
                    "select x from unnest($1::text[]) as x \
                      where not exists (select 1 from public.devices d \
                                         where d.id::text = x and d.revoked_at is null)",
                    &[&device_ids],
                ),
            )
            .await
            .map_err(|_| StoreError("the database timed out".into()))?
            .map_err(|e| store_err("checking for revoked devices", &e))?;
            Ok(rows.iter().map(|r| r.get(0)).collect())
        })
    }
}

impl PairingStore for Postgres {
    fn redeem<'a>(
        &'a self,
        code_hash: &'a str,
        token_hash: &'a str,
    ) -> BoxFut<'a, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            let c = self.client().await?;
            let res = tokio::time::timeout(
                TIMEOUT,
                c.query_one(
                    "select public.redeem_pairing($1, $2)::text",
                    &[&code_hash, &token_hash],
                ),
            )
            .await
            .map_err(|_| StoreError("the database timed out".into()))?;
            match res {
                Ok(row) => Ok(Some(row.get(0))),
                // The function refuses unknown, used and expired codes with 28000.
                Err(e) if e.code() == Some(&SqlState::INVALID_AUTHORIZATION_SPECIFICATION) => {
                    Ok(None)
                }
                Err(e) => Err(store_err("redeeming a pairing", &e)),
            }
        })
    }
}

impl AuditSink for Postgres {
    fn record<'a>(&'a self, rec: AuditRecord) -> BoxFut<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let c = self.client().await?;
            let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
            let command_id = cut(&rec.command_id, 128);
            let target = rec.target.as_deref().map(|t| cut(t, 128));
            let reason = rec.reason.as_deref().map(|r| cut(r, 500));
            tokio::time::timeout(
                TIMEOUT,
                c.execute(
                    "insert into public.audit_log (user_id, device_id, command_id, kind, target, ok, reason) \
                     values ($1::text::uuid, $2::text::uuid, $3, $4, $5, $6, $7)",
                    &[
                        &rec.user_id,
                        &rec.computer_id,
                        &command_id,
                        &rec.kind,
                        &target,
                        &rec.ok,
                        &reason,
                    ],
                ),
            )
            .await
            .map_err(|_| StoreError("the database timed out".into()))?
            .map_err(|e| store_err("writing an audit record", &e))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_that_are_not_valid_or_have_no_host_are_refused() {
        assert!(Postgres::new("not a url", None).is_err());
        assert!(Postgres::new("postgres://", None).is_err());
    }

    #[test]
    fn an_unencrypted_connection_is_only_allowed_to_this_computer() {
        assert!(Postgres::new("postgres://u:p@127.0.0.1/db?sslmode=disable", None).is_ok());
        assert!(Postgres::new("postgres://u:p@localhost/db?sslmode=disable", None).is_ok());
        let err = Postgres::new("postgres://u:p@db.example.com/db?sslmode=disable", None)
            .err()
            .unwrap();
        assert!(err.0.contains("only allowed to this computer"), "{err:?}");
    }

    #[test]
    fn errors_never_echo_the_connection_string() {
        let url = "postgres://rook:hunter2-secret@db.example.com/db?sslmode=disable";
        let err = Postgres::new(url, None).err().unwrap();
        assert!(
            !err.0.contains("hunter2") && !err.0.contains("db.example.com"),
            "{err:?}"
        );
        let bad = Postgres::new("postgres://rook:hunter2-secret@[::1/db", None)
            .err()
            .unwrap();
        assert!(!bad.0.contains("hunter2"), "{bad:?}");
    }

    #[test]
    fn a_missing_or_empty_extra_ca_file_is_refused() {
        let url = "postgres://u:p@db.example.com/db";
        assert!(Postgres::new(url, Some(Path::new("/nonexistent/ca.pem"))).is_err());
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "not a certificate\n").unwrap();
        assert!(Postgres::new(url, Some(&empty)).is_err());
    }
}
