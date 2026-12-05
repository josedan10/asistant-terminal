# ASVS Level 2 checklist for sync (Phase 5)

Scope: everything Phase 5 added that crosses the machine boundary: the relay (`rook-relay`), the
daemon's sync client (`rookd::sync`), the terminal viewer (`rook-remote`), the Supabase schema
(`supabase/`) and the desktop's Remote access menu. It is checked against OWASP ASVS 4.0.3, Level 2.
Chapter numbers are ASVS's; the rows say what we do and where a test proves it, not a copy of the
requirement text.

Status: **Met** (a test or a platform setting proves it), **Delegated** (Supabase Auth or the host does
it; we verify it on the way in), **Open** (not done yet, with the reason), **N/A**.

This is a self-assessment by the people who wrote the code, not an audit. Nothing here is claimed for
parts that do not exist yet (sign-in with GitHub or Google on the desktop and web viewer).

## V1 Architecture, design and threat modelling

| Control                                                                      | Status | How                                                                                                                                                                                                                           |
| ---------------------------------------------------------------------------- | ------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Trust boundaries are drawn and the relay is treated as untrusted for content | Met    | The computer sends minimized cards only (`minimize.rs`); no path, error text, env or terminal output. Test: `secrets_in_paths_and_errors_never_leave`, and end to end `the_terminal_sees_the_real_board_and_nothing_private`. |
| Remote actions are a closed list                                             | Met    | Five commands (approve, deny, stop, kill, stop all), refused by the wire decoder and again by the daemon. Tests: `each_role_can_only_send_its_own_messages`, `tests/remote_commands.rs`.                                      |
| The computer only ever connects out                                          | Met    | No listener in `rookd` for sync; the viewer and the daemon both dial the relay.                                                                                                                                               |
| Sync is off until the owner turns it on                                      | Met    | `sync.enable` / `sync.pair`; test `sync_is_off_until_enabled_and_never_echoes_the_token`.                                                                                                                                     |

## V2 Authentication

| Control                                                                | Status    | How                                                                                                                                                                                                                                                                                                                      |
| ---------------------------------------------------------------------- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Human sign-in, password policy, breached-password checks               | Delegated | Supabase Auth (GitHub and Google). Rook stores no passwords. Desktop sign-in (PKCE) is **Open**: it needs the project's URL and anon key.                                                                                                                                                                                |
| Multi-factor for viewers                                               | Met       | The relay requires `aal2` in the viewer's token. Test: `a_login_without_two_factor_is_refused_with_a_clear_message`. Enabling TOTP in the Supabase project is a setup step.                                                                                                                                              |
| Device credentials are random, high entropy, stored hashed, shown once | Met       | `rkd_` + 64 hex (CSPRNG); only the sha256 is stored (`supabase/` tests `30_pairing.sql`); the relay returns the token once. Tests: `a_valid_code_is_traded_for_a_token_once_and_the_token_works`.                                                                                                                        |
| Pairing codes are single use, short lived, hashed                      | Met       | `rkp_` + 64 hex, five minutes, one use, at most five waiting (`30_pairing.sql`, `a_memory_pairing_is_single_use_expires_and_creates_the_device`).                                                                                                                                                                        |
| Online guessing of pairing codes is limited                            | Met       | Five attempts per client address, then one a minute (`pairing_attempts_are_limited_per_address`); wrong, used and expired codes look identical (`unknown_expired_and_malformed_codes_are_refused`). Behind a proxy the address header must be configured (`a_forwarded_address_header_is_trusted_only_when_configured`). |
| A lost device can be cut off                                           | Met       | Revocation deletes the token hash, is refused at sign-in and drops live connections (`a_revoked_device_is_disconnected_and_cannot_come_back`, `a_device_revoked_while_connected_is_disconnected_by_the_sweep`, `40_revocation.sql`).                                                                                     |
| Secrets are not in source or files                                     | Met       | The device token lives in the OS keychain only; the relay's database URL comes from the environment. Tests: `errors_never_contain_the_token`, `errors_never_echo_the_connection_string`, `just audit`, gitleaks in CI.                                                                                                   |
| The terminal viewer's token file                                       | Met       | Must be mode 0600 (`token.rs` tests); the token is never printed (`a_login_without_two_factor_is_refused_with_a_clear_message`).                                                                                                                                                                                         |

## V3 Session management

| Control                                                 | Status    | How                                                                                                                                                                                 |
| ------------------------------------------------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Tokens are short lived and verified on every connection | Met       | `exp`, `nbf` (30 s skew), `aud`, `iss` checked (`checks_expiry_and_not_before_with_a_small_skew`, `checks_audience_and_issuer`). Lifetimes are Supabase's.                          |
| Only strong algorithms, taken from the verifier         | Met       | ES256 only; `none` and HS* refused before any key is read (`refuses_other_algorithms_before_looking_at_keys`).                                                                      |
| Sessions end when idle                                  | Met       | 60 s without traffic closes the connection (`an_idle_connection_is_closed`); clients ping every 20 s.                                                                               |
| Logout and revoking a human session                     | Delegated | Supabase Auth. A viewer connection is re-checked only when it connects, so a revoked human session ends at its token's expiry. **Open** (documented limit; tokens are short lived). |

## V4 Access control

| Control                                                   | Status    | How                                                                                                                                                                                                                                          |
| --------------------------------------------------------- | --------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Access is enforced on the server, per user                | Met       | The hub keys everything by (user, computer); another user's computer answers like a missing one (`users_never_see_each_others_data_or_commands`, `users_are_isolated_over_the_wire`).                                                        |
| Database access is owner-only, anon none                  | Met       | Row level security on every table; a test fails if a table is added without it (`20_isolation.sql`, `10_structure.sql`, CI job "database").                                                                                                  |
| No insecure direct object references                      | Met       | Ids are validated (`valid_id`) and a viewer can only name sessions and approvals of a computer it already owns.                                                                                                                              |
| Least privilege for the relay's database role             | Delegated | The relay uses the service role. Setup: keep that connection string only on the relay host.                                                                                                                                                  |
| What a person at the keyboard can do that a viewer cannot | Met       | Starting sessions, running commands, reading files, policy changes and "always allow" are not remote commands; a request offered no one-time allow can only be denied remotely (`a_deny_only_request_cannot_be_approved_from_the_terminal`). |
| Folders a viewer may see                                  | Met       | Project registry (`docs/SYNC.md`); tests in `tests/sync.rs`. A visibility control for the owner's own viewers, not a boundary against the owner.                                                                                             |

## V5 Validation, sanitization and encoding

| Control                                             | Status | How                                                                                                                                                                                                                                                                                                       |
| --------------------------------------------------- | ------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Input is validated positively and strictly typed    | Met    | Serde types with `deny_unknown_fields`, frames capped at 64 KiB, ids and codes by pattern (`bad_handshakes_are_closed_with_the_right_code_and_route_nothing`, `an_oversize_frame_closes_the_connection`).                                                                                                 |
| Output to a terminal cannot inject escape sequences | Met    | `rook-remote` strips control characters from agent-written text (`agent_written_text_cannot_inject_terminal_escapes`).                                                                                                                                                                                    |
| Database queries are parameterized                  | Met    | `rook-relay/src/pg.rs` calls the schema's functions with bound parameters; no string-built SQL.                                                                                                                                                                                                           |
| Web output encoding                                 | Met    | The web viewer builds nodes and sets `textContent` only; hostile task and approval text stays text (`apps/web/test/app.test.ts` "never turns agent-written text into markup"); a relay test fails if a script uses `innerHTML`, `eval` or similar (`the_page_never_writes_html_or_runs_strings_as_code`). |

## V6 Stored cryptography

| Control                                       | Status | How                                                                                                                                                                                                                                                            |
| --------------------------------------------- | ------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Standard algorithms only, no home-made crypto | Met    | ES256 verification (p256), sha256 hashes, rustls, the OS keychain.                                                                                                                                                                                             |
| Random values are from a CSPRNG               | Met    | Tokens and codes come from the OS generator (`pairing.rs`, `new_token`).                                                                                                                                                                                       |
| Key material                                  | Met    | Only public verification keys are held by the relay, loaded atomically from a JWKS file, re-read every five minutes, a bad document keeps the old keys (`jwks_replaces_keys_and_a_bad_document_keeps_the_old_ones`). Fetching the JWKS from a URL is **Open**. |

## V7 Error handling and logging

| Control                                          | Status | How                                                                                                                                                                                                                                                                    |
| ------------------------------------------------ | ------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| No secrets or message contents in logs or errors | Met    | Logs carry events, ids and counts; errors name the SQLSTATE, never the connection string; RPC replies never contain a token. Tests above plus `sync_pair_refuses_bad_input_without_echoing_it`.                                                                        |
| Security events are recorded                     | Met    | Every remote command ends in one audit row on the relay (`audit_log`) and one on the computer (`remote_audit`), refused ones included (`the_relay_writes_each_command_and_its_outcome_to_the_audit_sink`, `approve_from_the_terminal_tells_the_agent_and_is_audited`). |
| Failures are safe                                | Met    | A database outage closes daemons with 4503 and never admits anyone; the sweep disconnects nobody on a store outage (`a_database_outage_is_told_apart_from_bad_credentials_and_viewers_carry_on`, `a_store_outage_during_the_sweep_disconnects_nobody`).                |
| Log retention and tamper protection              | Open   | Users can only read their own audit rows and only the relay writes them, but there is no retention, export or tamper-evidence policy yet.                                                                                                                              |

## V8 Data protection

| Control                                            | Status | How                                                                                                                                               |
| -------------------------------------------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| Sensitive data is classified and minimized         | Met    | See V1; what leaves is the list in `docs/SYNC.md` ("What leaves the computer").                                                                   |
| Data is cleared when not needed                    | Met    | Approvals and snapshots are cached only while the computer is connected (`approvals_are_private_to_the_user_and_cleared_when_the_daemon_leaves`). |
| The pairing code and token do not linger in the UI | Met    | Password fields cleared on submit; never echoed in errors (desktop tests "pairs with a one-time code, trims it, and forgets it at once").         |

## V9 Communications

| Control                         | Status          | How                                                                                                                                                                                                                                                                                                                                     |
| ------------------------------- | --------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| TLS for every connection        | Met / Delegated | Clients require `wss://` and verify against the system roots; plain WebSocket only to localhost (`plain_websocket_is_only_for_loopback`, `a_plain_websocket_to_another_host_is_refused_before_connecting`). The relay speaks plain WebSocket behind the host's TLS termination (Fly.io), so the platform's TLS settings are what apply. |
| The relay's database connection | Met             | TLS required except to this computer, verified against system roots plus an optional CA file (`an_unencrypted_connection_is_only_allowed_to_this_computer`).                                                                                                                                                                            |

## V10 Malicious code and V14 Configuration

| Control                                      | Status | How                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| -------------------------------------------- | ------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Dependencies are pinned and scanned          | Met    | Exact pins, cargo-deny, osv-scanner, CodeQL, semgrep and zizmor in CI; Actions pinned by SHA (`just audit`).                                                                                                                                                                                                                                                                                                                                    |
| Hardened response headers for the web viewer | Met    | Strict CSP (no inline, no eval, same origin only), nosniff, frame denial, no-referrer, HSTS, COOP, permissions policy, no-store (`every_file_is_served_with_the_hardening_headers`, `the_policy_allows_only_this_origin_and_no_inline_or_eval`, `the_page_has_no_inline_script_style_or_event_handlers`). Also run once in a real headless browser against the relay binary: no CSP violations, sign-in works, a bad token returns to the form. |
| Debug and default accounts                   | Met    | None exist; the relay refuses to start with an unusable key, devices file or database.                                                                                                                                                                                                                                                                                                                                                          |

## V11 Business logic and V13 API / WebSocket

| Control                          | Status | How                                                                                                                                                                                                                                                                                                                                                                                                     |
| -------------------------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Anti-automation and flood limits | Met    | 20 msg/s (burst 40) per connection, 4 connections per user, 8 watchers per computer, 32 pending commands per viewer, 10 commands a minute per user (kill switch exempt), a slow reader is dropped (`a_flood_is_throttled_then_closed`, `connections_per_user_are_capped_but_other_users_are_unaffected`, `a_slow_reader_is_dropped_without_blocking_others`, `pending_commands_per_viewer_are_capped`). |
| Handshake is strict              | Met    | The first frame must be `hello`, within 10 s, at the supported version (`silence_before_hello_and_binary_frames_are_closed`).                                                                                                                                                                                                                                                                           |
| Whole-chain behaviour            | Met    | `crates/rook-remote/tests/real_daemon.rs` runs the real daemon sync client, relay and `rook-remote` binary together: board, approve, deny-only, stop and the kill switch.                                                                                                                                                                                                                               |

## Known gaps, in order of how much they matter

1. **Desktop sign-in** keeps its session in memory only, so it is asked again after each launch; a
   keychain-held refresh token and a QR code for pairing are not built.
2. **Web viewer sign-in** works when the relay is given the Supabase URL and anon key (GitHub, then
   TOTP). Google is not offered, and the page keeps the pasted-token form as a fallback. The relay
   does not check the WebSocket's `Origin`; that is safe because the token travels in the first
   frame, never in a cookie, so another site cannot ride a signed-in browser.
3. **JWKS from a URL** is not implemented; the file is re-read every five minutes.
4. **Audit retention** on the relay has no policy.
5. **Memory with sync on** is not measured separately yet; the budget gate covers the desktop with sync
   off.
