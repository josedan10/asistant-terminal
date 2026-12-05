# Sync protocol and relay

How a computer's daemon and its owner's viewers (phone, web page, CLI) meet through the relay.
The computer only makes an outbound connection. See `REMOTE_AND_MOBILE.md` for the product goal and
`SECURITY.md` for the threat model.

> First time against a real Supabase project? Follow [FIRST_RUN.md](FIRST_RUN.md).

## Roles

- **daemon**: `rookd` on a computer. Authenticates with a **device token** (issued at pairing, only its
  SHA-256 is stored by the relay). Sends board snapshots and deltas, receives commands.
- **viewer**: a person's phone, web page or CLI. Authenticates with the user's **access token**
  (ES256 JWT, Supabase-style) that passed MFA (`aal2`). Watches the user's computers, sends commands.

The two credential kinds cannot be swapped: a viewer cannot present a device token and a daemon cannot
present a user token.

## Wire protocol (v1)

One WebSocket (`/ws`), one JSON message per text frame, at most 64 KiB. Types are in
`crates/rook-protocol/src/sync.rs` (TypeScript generated into `packages/protocol`).

1. The first frame must be `{"type":"hello","v":1,"role":"daemon"|"viewer","token":"…"}` within 10 s.
2. The relay answers `ready {userId, deviceId?}` or closes. Close codes:

| Code | Meaning                                                        |
| ---- | -------------------------------------------------------------- |
| 4400 | Bad frame (not JSON, unknown field or type, too large, binary) |
| 4401 | Unauthorized (bad, expired or revoked credentials, or no MFA)  |
| 4403 | Message not allowed for this connection's role                 |
| 4408 | Idle: nothing received for 60 s (send `ping`)                  |
| 4409 | Replaced by a newer connection of the same device              |
| 4426 | Unsupported protocol version                                   |
| 4429 | Rate limit, connection cap, or a client too slow to keep up    |
| 4503 | The relay cannot reach its database right now: retry later     |

| Direction       | Messages                                                                                                |
| --------------- | ------------------------------------------------------------------------------------------------------- |
| daemon -> relay | `snapshot {seq, cards}`, `delta {seq, cards, removed}`, `command_result {id, ok, reason?}`, `ping`      |
| viewer -> relay | `watch {computerId}`, `command {id, computerId, command}`, `ping`                                       |
| relay -> viewer | `computers {computers}` (and again on presence changes), `snapshot`, `delta`, `command_result`, `error` |
| relay -> daemon | `command {id, command}`, `error`                                                                        |

A viewer that watches a computer gets the relay's cached latest snapshot first, then live deltas. A
delta that is not newer than the last `seq` is dropped. When a daemon disconnects its cache is cleared
(a stale board is worse than none), viewers are told it is offline, and commands still waiting for it
fail with "the computer went offline".

### Commands

Only these, and nothing else can be expressed on the wire:
`approve {approvalId}`, `deny {approvalId}`, `stop {sessionId}`, `kill {sessionId}`, `stop_all`.
There is no way to start a session, run a command or read a file remotely. Ids are limited to
`[A-Za-z0-9-_:.]`, 128 characters.

## What leaves the computer

A `RemoteCard` is a minimized session card: id, parent, root, agent, state, task and step (each cut to
120 characters), timestamps, token counts, costs, number of pending approvals and a project id. It has
**no working directory, no error text, no environment and no terminal output**, and unknown fields are
rejected in both directions. Full output and diffs are never sent unless a viewer asks while the
computer is online (a later phase).

## Isolation and limits

- The hub keys everything by `(user, computer)`. Asking about, watching or commanding another user's
  computer returns exactly what a missing computer returns (`unknown_computer`).
- Per connection: 20 messages/s (burst 40), 60 s idle timeout, 10 s to say hello.
- Per user: 4 connections. Per computer: 8 watchers. Per viewer: 32 commands awaiting an answer.
- A client that cannot keep up (its queue of 256 messages fills) is closed with 4429 and never blocks
  the others.
- Message contents are never logged; logs carry events, ids and counts.

## Tokens

Viewer tokens are verified by `jwt.rs`: only `ES256` is accepted and the algorithm is taken from the
verifier, never from the token (so `none`, `HS256` and similar are refused before any key is read).
`exp`, `nbf` (30 s skew), `aud` and, when configured, `iss` are checked; `aal2` is required. Signing
keys come from a JWKS and are replaced atomically (a bad JWKS keeps the old keys).

## The daemon side

`rookd` syncs only after `sync.enable` (see `RPC.md`). Then it:

1. connects out to the relay (`wss://`, the system trust store; the unencrypted scheme only for localhost),
   says `hello` with its device token and waits for `ready`;
2. sends the board as a snapshot (split into more frames when it is bigger than 64 KiB; at most the
   newest 500 cards), minimized as described above;
3. forwards changes as deltas, **at most one update per session per second** (removals go at once,
   the newest version of a card wins);
4. pings every 20 s so the relay's idle timeout never fires;
5. on any failure waits (1 s doubling to 60 s, plus jitter; a connection that lasted 30 s resets it)
   and starts again.

State-based sync means there is nothing to replay: after every reconnect the daemon sends a **fresh
snapshot**, so a long outage costs no memory and a restarted relay is whole again at once. Commands from
viewers are carried out as described below. The device token lives only in the OS keychain, under an
entry keyed by the daemon's home directory.

## Remote commands

A viewer can do five things and no others: approve, deny, stop, kill, and stop everything.

- **Two walls.** The wire cannot express anything else (unknown kinds and fields are refused by the
  relay's decoder), and the computer re-validates ids and runs the command through the same code a person
  at the keyboard uses. The agent's own rules still apply: a request the agent offered no one-time allow
  for can only be denied, from anywhere. Approving answers one request, once; "always allow" (a policy
  rule) is not a remote command.
- **Who asked.** The relay stamps each command with the authenticated user's id (`by`); a viewer cannot
  choose it. The computer's timeline shows the decision as made by `remote`.
- **Rate limit.** Ten commands a minute per user, refilled steadily. Stop-everything is exempt, so the
  kill switch always works.
- **Audit.** Every command the computer receives, refused or not, is written to its own store before
  the answer goes back: time, who, kind, target, result and reason (the newest 10,000 are kept). The
  desktop reads it with `sync.audit`.
- **What a viewer sees to decide.** The relay carries the computer's waiting approvals to the user's
  viewers: the tool and the action (cut to 120 characters), the risk, whether it can be allowed, and when
  it expires. That text is exactly what the person is asked to decide on; it is cached only while the
  computer is connected and cleared when it leaves.
- **Not here.** Starting sessions, running commands, reading files and policy changes are not remote
  commands.

## Accounts, pairing and revocation (schema)

The cloud schema lives in `supabase/` (see its README) and is tested against a real Postgres in
Docker by `just db-test` and a CI job. In short:

- A signed-in user starts a pairing (`create_pairing`): a one-time code, shown once (as a QR code on a
  device that is already signed in), valid five minutes and for one use, at most five waiting. Only the
  sha256 of the code is stored.
- The computer redeems it through the relay (`redeem_pairing`), which creates the device and stores the
  sha256 of the new device token. Clients can never read either hash.
- The owner revokes a computer (`revoke_device`): its token hash is deleted at once, it cannot be
  revived, and the relay (`find_device`) refuses it; the relay also closes its live connection.
- Row level security isolates users on every table, and a test fails if a table is added without it.

The relay talks to that schema as the service role (`rook-relay --database-url`):

- **Pairing** goes over the same WebSocket: a new computer connects, sends one `pair` frame with its
  code, gets one `paired` frame with its device id and token (shown once; only the hash is kept) and the
  relay closes the connection. Unknown, used and expired codes are not told apart (close 4401). Attempts
  are limited per client address (5, then one a minute); behind a proxy set `--client-ip-header`
  (`fly-client-ip` on Fly.io) or every client shares the proxy's address.
- **Sign-in** looks the device token's hash up with `find_device`. If the database is down the daemon
  is closed with 4503 and retries; viewers are unaffected (they are checked by token signature).
- **Revocation** is enforced twice: `find_device` refuses a revoked device, and a sweep every minute
  disconnects computers that were revoked while connected.
- **Audit**: every forwarded command ends in exactly one `audit_log` row (kind and target id only,
  never the command's text), whether the computer answered, went offline, or stayed silent for two
  minutes, and even if the viewer that sent it has left.
- The connection string is only accepted with TLS (certificates verified against the system roots and
  an optional `--database-ca-file`); plain text is allowed only to this computer. Errors name the
  SQLSTATE, never the connection string.

`just relay-db-test` runs the relay's database tests against a throwaway Postgres, and CI does too.

## Running the relay

```sh
rook-relay --bind 127.0.0.1:8080 --devices-file devices.json \
  --jwks-url https://<project>.supabase.co/auth/v1/.well-known/jwks.json \
  --audience authenticated --issuer https://<project>.supabase.co/auth/v1
```

Flags can also come from `ROOK_RELAY_BIND`, `ROOK_RELAY_JWKS_URL` (or `ROOK_RELAY_JWKS_FILE`), `ROOK_RELAY_AUDIENCE`,
`ROOK_RELAY_ISSUER`, `ROOK_RELAY_DEVICES_FILE`, `ROOK_RELAY_DATABASE_URL`,
`ROOK_RELAY_DATABASE_CA_FILE`, `ROOK_RELAY_AUDIT_RETENTION_DAYS`, `ROOK_RELAY_CLIENT_IP_HEADER`. Give the database URL through the
environment (it holds a password); `--database-url` and `--devices-file` are alternatives. TLS is terminated in front of it (the hosting
platform); the relay itself speaks plain WebSocket. `GET /healthz` returns `ok`, and `GET /` serves the
web viewer (below).

`devices.json` is the development store: `[{"tokenHash": "<sha256 hex of the token>", "id", "userId",
"name"}]`. The relay refuses to start with an unusable signing key, a malformed devices file, or a
database it cannot reach or that lacks the schema. The signing keys (public keys) come from
`--jwks-url` (Supabase publishes them at `/auth/v1/.well-known/jwks.json`) or from `--jwks-file`, one
of the two, and are re-read every five minutes, so rotating a key needs no restart. The address must be
https (plain http only to this computer); the fetch has a 10 second timeout, follows no redirects and
accepts at most 64 KB; a fetch that fails or returns nothing usable keeps the keys already held.

### Housekeeping and audit retention

With a database, the relay does housekeeping once a day (and at startup): it forgets pairings that ended
more than a day ago, and deletes audit rows older than `--audit-retention-days` (default **90**). The
setting is `0` (keep forever) or at least 7, and the database function `purge_audit` refuses fewer than
7 days itself, so a typo cannot wipe the log. Only the relay's role can run it. The log carries counts
only (`housekeeping done`, with `pairings` and `audit`); a failed run is a warning and is tried again the
next day. The migration `20261205000000_audit_retention.sql` must be applied to the project first.

### Memory with sync on

`rookd-bench --sync` starts a relay in the bench's own process, turns sync on in a throwaway daemon,
waits until it is connected, then samples the daemon's memory idle and with ten sessions, against
`[rookd_sync]` in `bench/rookd.toml`. The device token goes into the real system keychain (that is the
code path being measured) and is removed afterwards. On a headless Linux box wrap the command in
`bench/sync-bench.sh`, which starts a private D-Bus session with an unlocked gnome-keyring. Measured
(2026-12-05): macOS 11.6 MB idle without sync and 15.7 MB with it; Linux (Ubuntu 24.04 container)
7.8 MB and 10.0 MB; about +0.1 to +0.2 MB per session either way.

### Deploying the relay (Fly.io)

`deploy/relay/` has the image and the app settings. Nothing secret is in them; secrets go in with
`fly secrets`, and only you handle the values.

```sh
# once: pick a unique app name and fill the <project-ref> placeholders in deploy/relay/fly.toml
fly apps create <your-app-name>
fly secrets set --app <your-app-name> \
  ROOK_RELAY_DATABASE_URL='<service connection string, from your password manager>' \
  ROOK_RELAY_WEB_SUPABASE_ANON_KEY='<anon public key>'
# every deploy, from the repository root
fly deploy . --config deploy/relay/fly.toml --dockerfile deploy/relay/Dockerfile
```

- **Image:** built from the lockfile with the pinned toolchain, then copied onto a distroless base
  (no shell) that runs as a non-root user. Both base images are pinned by digest.
- **Machine:** one always-on `shared-cpu-1x` with 256 MB (computers hold WebSockets open, so it is
  never stopped for being idle); HTTPS is forced; `/healthz` is the health check.
- **Keys:** the relay fetches the signing keys from Supabase's JWKS address (`ROOK_RELAY_JWKS_URL`)
  every five minutes, so there is no key file to copy and rotating a signing key needs no redeploy.
- **Client addresses:** `fly-client-ip` is trusted because Fly's proxy sets it and strips copies.
- **Supabase dashboard:** add `https://<your-app-name>.fly.dev/` to the redirect URLs for the web page.

`tools/checks/test/deploy.test.ts` keeps these files honest: digests pinned, non-root, no secrets in
the file, only real relay settings, the port agreeing between the image and the app, and the keys coming from an https address.

## The terminal viewer (`rook-remote`)

`rook-remote` watches a computer and answers its approvals from any terminal.

```sh
export ROOK_REMOTE_RELAY=wss://relay.example.com
export ROOK_REMOTE_TOKEN=...        # or: --token-file ~/.config/rook/token (mode 600)
rook-remote computers
rook-remote watch my-mac            # live; --once prints the board and exits
rook-remote approve my-mac <approval-id>
rook-remote deny|stop|kill my-mac <id>
rook-remote stop-all my-mac         # the kill switch
```

- The token is your Supabase access token (it must be a two-factor, `aal2`, session). It is read
  from a private file or the environment, never from an argument, and never printed. A token file
  that other users can read is refused.
- Until the sign-in flow ships, you obtain the token from a signed-in Rook client; the viewer does
  not log in by itself yet.
- TLS (`wss`) is required; the unencrypted scheme is accepted for localhost only.
- Everything a computer sends (task, step, tool, action) is agent-written text. The viewer strips
  control characters before printing, so an escape sequence in a task name cannot rewrite your
  screen or title.
- A computer is named by its id or, when only one has it, its name.

## Pairing a computer with a code

On a signed-in device you create a pairing (a one-time code, 244 bits, valid five minutes, used
once). On the computer, `sync.pair {relayUrl, code}` presents it to the relay over the relay's
pairing frame; the relay answers once with the new device token and closes. The daemon puts that
token in the keychain and starts syncing. No token is ever typed, shown or returned by an RPC.
A wrong, used and expired code look the same. The relay limits attempts per address (five, then one
a minute), so a code cannot be guessed.

## Remote access in the desktop app

The header's **Remote access** menu shows whether this computer is syncing (off, connecting,
online, or offline and retrying, with the last problem), turns it on (relay address plus a
one-time pairing code, or a device token) or off, and lists the remote commands this computer handled, newest first, with who-was-it
refusals marked. It reads the same `sync.status` / `sync.audit` the daemon already serves.

- Nothing is requested from the daemon until the menu is opened.
- **Pairing code** is the normal way in: the menu sends the code to the daemon (`sync.pair`), which
  redeems it at the relay and keeps the device token it gets back in the system keychain. The token
  never passes through the page, so only the single-use code is ever typed.
- The device token field (under "Have a device token instead?") still works. Both fields are
  password fields, handed to the daemon once and cleared from the page at once; neither is shown
  again.
- Still to come: signing in.

### Desktop sign-in and your computers

The **Remote access** menu has an **Account** section. Set `VITE_SUPABASE_URL` and
`VITE_SUPABASE_ANON_KEY` (both public) in a gitignored `.env.local` and restart the app; without them
the section says so and offers nothing.

- **Sign in with GitHub** opens the browser (PKCE, loopback redirect, like `rook-remote login`), then
  asks for the authenticator code; a first sign-in shows the secret to add to the app, as text.
- **Pair this computer** makes a one-time pairing and hands it to the local daemon in one step
  (`account_pair_this_computer`); the code goes from the server to the daemon inside the app and never
  reaches the page. It needs the relay address filled in above it.
- **Pair another computer** shows a one-time code (five minutes, one use) for a name you choose.
- **Your computers** lists them (last seen, revoked), with **Revoke** asking twice. Revoking cuts the
  computer off at once (see "Accounts, pairing and revocation").
- **Sign out** forgets the session here and ends it on the server.

The access token lives in the Rust side's memory only. The **refresh token** is kept in the operating
system's keychain (service `dev.rook.desktop`) and nowhere else, never in a file: the next launch picks
the session up without GitHub or a code, so long as the refreshed session is still two-factor (`aal2`).
Supabase rotates the refresh token on every refresh and each new one replaces the old; **Sign out**, a
refusal from the server, or a session that is not `aal2` deletes it. A server that cannot be reached
keeps it for next time. If the keychain refuses to store it, you stay signed in for this launch and the
menu says you will sign in again next time. The page sees stages and results, never a token. A QR code
for pairing is not built (the text code works). Add `http://127.0.0.1:*/callback` to Supabase's redirect
URLs.

## The web viewer

The relay serves a small page at `/` (files in `apps/web/site`, compiled into the relay, nothing read
from disk at run time). It opens the relay's own WebSocket on the same origin, signs in as a viewer,
lists the user's computers, and shows one computer's approvals and sessions live, with the same five
commands as the terminal viewer: **Approve once** (disabled when the request can only be denied),
**Deny**, **Stop**, **Kill** and **Stop everything** (which asks twice).

- **Sign-in.** With `ROOK_RELAY_WEB_SUPABASE_URL` and `ROOK_RELAY_WEB_SUPABASE_ANON_KEY` set on the
  relay (both public by design), the page offers **Sign in with GitHub**: PKCE in the browser with
  plain `fetch` to the project's auth API, then the authenticator code (a first sign-in shows the
  secret to add to the app). The tokens live in the page's memory only. The one thing that crosses
  the trip to GitHub and back is the one-time PKCE verifier, kept in `sessionStorage` and deleted as
  it is used; the code leaves the address bar at once. After a dropped connection a **Reconnect**
  button refreshes the session. The page reads the settings from `/config.json` (404 when not
  configured, and then the page only offers the paste-a-token form, kept behind "Have an access token
  instead?" when GitHub is on). Add the relay's address (`https://<relay host>/`) to Supabase's
  redirect URLs.
- **Strict CSP on every file:** `default-src 'none'; script-src 'self'; style-src 'self'; connect-src
  'self'` (plus the one Supabase origin when sign-in is configured, validated as a bare `https` origin
  so nothing else can be injected into the policy); `img-src 'self'; base-uri 'none'; form-action
  'none'; frame-ancestors 'none'; object-src 'none'`, plus `nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer`, HSTS, `Cross-Origin-Opener-Policy: same-origin`, a locked-down
  `Permissions-Policy` and `Cache-Control: no-store`. No inline script or style, no `eval`, no
  third-party content.
- **Text from agents is never markup.** Every string is put on the page with `textContent` after
  control and bidirectional-override characters are replaced.
- **Checked by tests:** `crates/rook-relay/tests/web.rs` (headers, the policy, no inline script, no
  `innerHTML`/`eval`/`localStorage` in the scripts, `sessionStorage` only in `auth.js`, every referenced file is served) and `apps/web/test`
  (board folding, the connection, rendering hostile text, commands and refusals).

## Which folders viewers may see (the project registry)

By default sync shares every session. Register a folder with `projects.add {name, path}` (or in
the desktop's Remote access menu) and that changes: **once at least one folder is registered, only
sessions working inside a registered folder are shared**, together with their approvals. A session
in a git worktree rookd made for it counts as its repository. Cards carry the project's _name_;
the folder path never leaves the computer. Nested folders pick the deepest match. Registering or
removing a folder makes the sync client reconnect so the relay's copy is rebuilt from the new rules.

This is a visibility control for your own remote viewers, not a boundary against you: the kill
switch (`stop_all`) always works, and commands name ids a viewer can only learn from what it is
shown. The list lives in `<ROOK_HOME>/projects.json` (mode 0600); a damaged file stops the daemon
from starting instead of silently sharing everything.

## Sign-in (`rook-auth`)

Clients sign in with GitHub through Supabase, then answer a TOTP code to reach `aal2` (the relay
refuses anything lower). The `rook-auth` crate holds the shared parts:

- **PKCE** (S256): the verifier never leaves the process, so a code injected by someone else cannot be
  exchanged. That is why there is no separate `state` check on the callback.
- **Loopback callback**: binds `127.0.0.1` on a random port, accepts `GET /callback?code=` once and
  stops; other requests get a 404; it gives up after a timeout.
- **Auth client**: code exchange, refresh, TOTP enroll/verify against `<project>/auth/v1`. The URL must be
  `https` (plain http only for localhost). Tokens and TOTP secrets are redacted in `Debug` and never put
  in an error message. Calls block, so async callers use `spawn_blocking`.

The project URL and anon key go in a gitignored `.env.local` (see `.env.example`). Both are public by
design; the `service_role` key never goes in a client or in this repository.

### `rook-remote login`

```sh
export ROOK_REMOTE_SUPABASE_URL=https://<project-ref>.supabase.co   # or --supabase-url
export ROOK_REMOTE_SUPABASE_ANON_KEY=<anon public key>               # or --anon-key
rook-remote login          # GitHub in the browser, then the code from your authenticator app
rook-remote computers      # uses the saved session, refreshing it when it is about to expire
rook-remote logout         # forgets the session on this computer
```

The first login also enrolls the authenticator app (it prints the secret and an `otpauth://` address
once). Three wrong codes end the attempt and save nothing. The session is a private file
(`~/.config/rook/remote-session.json`, mode 600, written atomically); `ROOK_REMOTE_TOKEN` and
`--token-file` still win when given. `logout` only forgets the local copy; to end other sessions, sign
out of GitHub/Supabase.

In the Supabase dashboard (Authentication → URL Configuration), add `http://127.0.0.1:*/callback` to
the redirect URLs: the login listens on a random loopback port.
