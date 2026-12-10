//! The relay with its real Postgres store: pairing a computer, signing in with its token,
//! revocation and the audit log. Runs against the database that `supabase/tests/relay.sh` starts
//! (`ROOK_TEST_DATABASE_URL` as the service role, `ROOK_TEST_ADMIN_URL` to seed and inspect).
//! Without them the database tests skip, unless `ROOK_REQUIRE_DB` is set (CI sets it).

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rook_protocol::{ClientMsg, RemoteCommand, ServerMsg, SyncRole};
use rook_relay::auth::{Auth, DeviceStore, token_hash};
use rook_relay::hub::close;
use rook_relay::jwt::testing::{claims, sign, verifier};
use rook_relay::pg::Postgres;
use rook_relay::server::{Config, Relay};
use tokio_postgres::NoTls;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

struct Db {
    admin: tokio_postgres::Client,
    relay_url: String,
}

/// The test database, or `None` (and a note) when there is none to use.
async fn db() -> Option<Db> {
    let (Ok(relay_url), Ok(admin_url)) = (
        std::env::var("ROOK_TEST_DATABASE_URL"),
        std::env::var("ROOK_TEST_ADMIN_URL"),
    ) else {
        assert!(
            std::env::var("ROOK_REQUIRE_DB").is_err(),
            "ROOK_REQUIRE_DB is set but the test database variables are not"
        );
        eprintln!("skipped: no test database (run supabase/tests/relay.sh)");
        return None;
    };
    let (admin, conn) = tokio_postgres::connect(&admin_url, NoTls).await.unwrap();
    tokio::spawn(conn);
    Some(Db { admin, relay_url })
}

impl Db {
    /// A user with a pairing waiting for `code` (valid for `minutes`); returns the user id.
    async fn seed(&self, code: &str, minutes: i32) -> String {
        let row = self
            .admin
            .query_one(
                "insert into auth.users (email) values ($1) returning id::text",
                &[&format!("{}@example.test", &token_hash(code)[..12])],
            )
            .await
            .unwrap();
        let user: String = row.get(0);
        self.admin
            .execute(
                "with p as (insert into public.pairings (user_id, device_name, expires_at) \
                   values ($1::text::uuid, 'Test Mac', now() + make_interval(mins => $2)) returning id) \
                 insert into public.pairing_secrets (pairing_id, code_hash) \
                   select id, $3 from p",
                &[&user, &minutes, &token_hash(code)],
            )
            .await
            .unwrap();
        user
    }

    fn store(&self) -> Arc<Postgres> {
        Arc::new(Postgres::new(&self.relay_url, None).unwrap())
    }

    async fn relay(&self) -> std::net::SocketAddr {
        let pg = self.store();
        let auth = Arc::new(Auth::new(verifier(1, "k1"), pg.clone()));
        let relay = Relay::with_parts(auth, Some(pg.clone()), Some(pg), Config::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { relay.serve_on(listener).await.unwrap() });
        addr
    }
}

struct Client(WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>);

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Client {
        // reason: test relay on loopback only; production is behind TLS. review-by: 2027-06-01
        // nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
        let (ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
        Client(ws)
    }

    async fn send(&mut self, m: &ClientMsg) {
        let _ = self
            .0
            .send(Message::text(serde_json::to_string(m).unwrap()))
            .await;
    }

    /// The next server message, or the close code if the connection ended.
    async fn next(&mut self) -> Result<ServerMsg, Option<u16>> {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(5), self.0.next())
                .await
                .expect("timed out waiting for the relay");
            match m {
                Some(Ok(Message::Text(t))) => return Ok(serde_json::from_str(t.as_str()).unwrap()),
                Some(Ok(Message::Close(f))) => return Err(f.map(|f| u16::from(f.code))),
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return Err(None),
            }
        }
    }
}

fn code(n: u64) -> String {
    format!("rkp_{n:064x}")
}

async fn pair(addr: std::net::SocketAddr, code: &str) -> Result<(String, String), Option<u16>> {
    let mut c = Client::connect(addr).await;
    c.send(&ClientMsg::Pair { code: code.into() }).await;
    match c.next().await? {
        ServerMsg::Paired { device_id, token } => Ok((device_id, token)),
        other => panic!("{other:?}"),
    }
}

async fn daemon(addr: std::net::SocketAddr, token: &str) -> Result<Client, Option<u16>> {
    let mut c = Client::connect(addr).await;
    c.send(&ClientMsg::Hello {
        v: 1,
        role: SyncRole::Daemon,
        token: token.into(),
    })
    .await;
    match c.next().await? {
        ServerMsg::Ready { .. } => Ok(c),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_pairing_code_makes_a_device_whose_token_signs_in_and_only_once() {
    let Some(db) = db().await else { return };
    let user = db.seed(&code(1), 5).await;
    let addr = db.relay().await;

    let (device_id, token) = pair(addr, &code(1)).await.unwrap();
    assert!(token.starts_with("rkd_") && token.len() == 68);

    // The database holds only the hash of the token, and the device belongs to the user.
    let row = db
        .admin
        .query_one(
            "select d.user_id::text, s.token_hash from public.devices d \
               join public.device_secrets s on s.device_id = d.id where d.id = $1::text::uuid",
            &[&device_id],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), user);
    assert_eq!(row.get::<_, String>(1), token_hash(&token));
    assert_ne!(row.get::<_, String>(1), token);

    daemon(addr, &token).await.expect("the new token signs in");
    assert_eq!(
        pair(addr, &code(1)).await.err(),
        Some(Some(close::UNAUTHORIZED)),
        "single use"
    );
}

#[tokio::test]
async fn expired_and_unknown_codes_are_refused_by_the_database() {
    let Some(db) = db().await else { return };
    db.seed(&code(2), -1).await;
    let addr = db.relay().await;
    assert_eq!(
        pair(addr, &code(2)).await.err(),
        Some(Some(close::UNAUTHORIZED))
    );
    assert_eq!(
        pair(addr, &code(777)).await.err(),
        Some(Some(close::UNAUTHORIZED))
    );
}

#[tokio::test]
async fn the_default_address_limit_blocks_a_valid_code_after_five_wrong_codes() {
    let Some(db) = db().await else { return };
    let valid_code = code(8);
    db.seed(&valid_code, 5).await;
    let addr = db.relay().await;

    for n in 100..105 {
        assert_eq!(
            pair(addr, &code(n)).await,
            Err(Some(close::UNAUTHORIZED)),
            "wrong code on attempt {}",
            n - 99
        );
    }
    assert_eq!(pair(addr, &valid_code).await, Err(Some(close::LIMIT)));

    let fresh_addr = db.relay().await;
    assert!(
        pair(fresh_addr, &valid_code).await.is_ok(),
        "the rate-limited request did not consume the valid code"
    );
}

#[tokio::test]
async fn a_revoked_device_cannot_sign_in() {
    let Some(db) = db().await else { return };
    db.seed(&code(3), 5).await;
    let addr = db.relay().await;
    let (device_id, token) = pair(addr, &code(3)).await.unwrap();
    daemon(addr, &token).await.expect("works before revocation");
    db.admin
        .execute(
            "update public.devices set revoked_at = now() where id = $1::text::uuid",
            &[&device_id],
        )
        .await
        .unwrap();
    assert_eq!(
        daemon(addr, &token).await.err(),
        Some(Some(close::UNAUTHORIZED))
    );
}

#[tokio::test]
async fn a_remote_command_and_its_outcome_land_in_the_audit_log() {
    let Some(db) = db().await else { return };
    let user = db.seed(&code(4), 5).await;
    let addr = db.relay().await;
    let (device_id, token) = pair(addr, &code(4)).await.unwrap();
    let mut d = daemon(addr, &token).await.unwrap();

    let mut v = Client::connect(addr).await;
    let jwt = sign(
        1,
        "ES256",
        Some("k1"),
        &claims(&user, 4_000_000_000, r#","aal":"aal2""#),
    );
    v.send(&ClientMsg::Hello {
        v: 1,
        role: SyncRole::Viewer,
        token: jwt,
    })
    .await;
    v.send(&ClientMsg::Command {
        id: "c1".into(),
        computer_id: device_id.clone(),
        command: RemoteCommand::Stop {
            session_id: "s1".into(),
        },
    })
    .await;
    loop {
        if matches!(d.next().await, Ok(ServerMsg::Command { .. })) {
            break;
        }
    }
    d.send(&ClientMsg::CommandResult {
        id: "c1".into(),
        ok: false,
        reason: Some("no such session".into()),
    })
    .await;

    let mut found = None;
    for _ in 0..100 {
        found = db
            .admin
            .query_opt(
                "select user_id::text, device_id::text, kind, target, ok, reason \
                   from public.audit_log where command_id = 'c1' and user_id = $1::text::uuid",
                &[&user],
            )
            .await
            .unwrap();
        if found.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let row = found.expect("an audit row");
    assert_eq!(row.get::<_, String>(0), user);
    assert_eq!(row.get::<_, String>(1), device_id);
    assert_eq!(row.get::<_, String>(2), "stop");
    assert_eq!(row.get::<_, Option<String>>(3).as_deref(), Some("s1"));
    assert!(!row.get::<_, bool>(4));
    assert_eq!(
        row.get::<_, Option<String>>(5).as_deref(),
        Some("no such session")
    );
}

#[tokio::test]
async fn the_sweep_finds_revoked_and_deleted_devices_but_not_live_ones() {
    let Some(db) = db().await else { return };
    db.seed(&code(5), 5).await;
    db.seed(&code(6), 5).await;
    let addr = db.relay().await;
    let (live, _) = pair(addr, &code(5)).await.unwrap();
    let (revoked, _) = pair(addr, &code(6)).await.unwrap();
    db.admin
        .execute(
            "update public.devices set revoked_at = now() where id = $1::text::uuid",
            &[&revoked],
        )
        .await
        .unwrap();
    let missing = "00000000-0000-0000-0000-000000000000".to_string();
    let gone = db
        .store()
        .gone(&[live.clone(), revoked.clone(), missing.clone()])
        .await
        .unwrap();
    assert!(
        gone.contains(&revoked) && gone.contains(&missing) && !gone.contains(&live),
        "{gone:?}"
    );
    assert!(db.store().gone(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn the_service_role_can_do_its_job_and_the_schema_check_passes() {
    let Some(db) = db().await else { return };
    let pg = db.store();
    pg.check().await.expect("the schema is there");
    assert!(pg.find(&token_hash("rkd_nobody")).await.unwrap().is_none());
}

/// Needs no database: a store that cannot connect says so, quickly and without the password.
#[tokio::test]
async fn an_unreachable_database_is_an_error_not_a_hang_or_a_leak() {
    let pg = Postgres::new(
        "postgres://svc:hunter2-secret@127.0.0.1:1/rook?sslmode=disable",
        None,
    )
    .unwrap();
    let err = pg.find(&token_hash("rkd_x")).await.unwrap_err();
    assert!(!err.0.contains("hunter2"), "{err:?}");
    assert!(pg.check().await.is_err());
}

#[tokio::test]
async fn housekeeping_forgets_old_audit_rows_and_ended_pairings_and_nothing_else() {
    let Some(db) = db().await else { return };
    let user = db.seed("rkp_housekeeping_code", 5).await;
    // One old and one recent audit row, and one pairing that ended long ago.
    db.admin
        .execute(
            "insert into public.audit_log (user_id, command_id, kind, ok, ts) values \
             ($1::text::uuid, 'hk-old', 'stop', true, now() - interval '120 days'), \
             ($1::text::uuid, 'hk-new', 'stop', true, now())",
            &[&user],
        )
        .await
        .unwrap();
    db.admin
        .execute(
            "insert into public.pairings (user_id, device_name, expires_at) \
             values ($1::text::uuid, 'Long gone', now() - interval '3 days')",
            &[&user],
        )
        .await
        .unwrap();
    let pg = Postgres::new(&db.relay_url, None).unwrap();

    // Without a retention setting the audit log is left alone.
    let (pairings, audit) = pg.purge(None).await.unwrap();
    assert!(pairings >= 1);
    assert_eq!(audit, 0);
    let count = |id: &'static str| {
        let admin = &db.admin;
        async move {
            let n: i64 = admin
                .query_one(
                    "select count(*) from public.audit_log where command_id = $1",
                    &[&id],
                )
                .await
                .unwrap()
                .get(0);
            n
        }
    };
    assert_eq!(count("hk-old").await, 1);

    let (_, audit) = pg.purge(Some(90)).await.unwrap();
    assert!(audit >= 1);
    assert_eq!(count("hk-old").await, 0, "older than the retention: gone");
    assert_eq!(count("hk-new").await, 1, "recent: kept");

    // The database refuses a dangerous setting even if the relay were misconfigured.
    assert!(pg.purge(Some(3)).await.is_err());
    assert_eq!(count("hk-new").await, 1);
}
