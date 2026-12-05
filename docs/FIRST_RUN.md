# First real run: sign in and sync end to end

Everything in the sync and sign-in work is tested against stand-ins. This is the checklist for the first
run against a real Supabase project and a relay on your machine, in the order that avoids dead ends. Each
step says what you should see. Secrets (database connection string, OAuth client secret) go only in the
Supabase dashboard or in your shell; never in a file in this repository.

`<ref>` is your project reference (the part of `https://<ref>.supabase.co`).

## 1. Supabase dashboard (once)

1. **Authentication → Providers**: GitHub enabled (client ID and secret pasted there), and
   **Authentication → Multi-Factor**: TOTP enabled.
2. **Project Settings → JWT Keys**: make the current signing key an **ES256 (P-256)** key (create one and
   rotate to it if the project still signs with HS256). Check it: open
   `https://<ref>.supabase.co/auth/v1/.well-known/jwks.json` in a browser. You should see a key with
   `"kty":"EC"`, `"crv":"P-256"` and `"alg":"ES256"`. The relay reads that address itself; there is no file
   to save.
3. **Authentication → URL Configuration → Redirect URLs**, add:
   - `http://127.0.0.1:*/callback` (the CLI and the desktop listen on a random loopback port)
   - `http://127.0.0.1:8080/` (the web page, when the relay runs locally; add
     `https://<your-app>.fly.dev/` later)
4. The migration (`supabase/migrations/20261202000000_sync_schema.sql`) is applied. You did this already.

## 2. Your environment

Create `.env.local` at the repository root (it is gitignored; copy `.env.example`):

```sh
VITE_SUPABASE_URL=https://<ref>.supabase.co
VITE_SUPABASE_ANON_KEY=<the anon public key: Project Settings → API>
```

Both values are public by design. The `service_role` key and the database password must never be in this
file. The desktop and the CLI read these names (the desktop's build looks in the repository root).

## 3. Run the relay on this computer

The relay needs the database for pairing and revoking (they use the `redeem_pairing` and `find_device`
functions). Take the connection string from **Project Settings → Database** and put it in your shell only:

```sh
export ROOK_RELAY_DATABASE_URL='<connection string with your database password>'
# If TLS verification fails, download the project's CA certificate from the same page and add:
# export ROOK_RELAY_DATABASE_CA_FILE=/path/to/prod-ca-2021.crt
set -a; . ./.env.local; set +a
cargo run -p rook-relay --release -- \
  --bind 127.0.0.1:8080 \
  --jwks-url "https://<ref>.supabase.co/auth/v1/.well-known/jwks.json" \
  --issuer   "https://<ref>.supabase.co/auth/v1" \
  --web-supabase-url "$VITE_SUPABASE_URL" \
  --web-supabase-anon-key "$VITE_SUPABASE_ANON_KEY"
```

You should see a JSON log line `rook-relay listening` with `keys: 1`. `curl http://127.0.0.1:8080/healthz`
prints `ok`. It refuses to start (and says why) if the database is unreachable, lacks the schema, or the
keys address serves no usable key.

If the connection string you have cannot log in directly (some Supabase roles cannot), use the pooler or
direct connection string for the `postgres` user instead; tell me the error and I will adapt the code.

## 4. Sign in from the terminal

```sh
set -a; . ./.env.local; set +a
cargo run -p rook-remote -- login
```

The browser opens GitHub, then a page says you are signed in. The first time, the terminal prints an
authenticator secret: add it to your authenticator app, then type the six-digit code. Then:

```sh
cargo run -p rook-remote -- --relay ws://127.0.0.1:8080/ws computers
```

Expected: `no computers yet`. A `4403` or "needs two-factor" message means the token is not `aal2`: the
code step did not complete.

## 5. Desktop: sign in and pair this computer

```sh
cargo run -p rookd --release -- run          # in one terminal: the daemon
pnpm --filter desktop tauri dev              # in another
```

In the app: **Remote access → Account → Sign in with GitHub**, finish in the browser, enter the code.
Fill in the **Relay address** (`ws://127.0.0.1:8080/ws`), give the computer a name, press
**Pair this computer**. Expected: the menu shows **Online**, and the computer appears under "Your
computers". macOS may ask permission for the daemon to use the keychain: allow it, because that is where
the device token lives.

Back in the terminal, `rook-remote --relay ws://127.0.0.1:8080/ws computers` now lists it as online.

## 6. The web page

Open `http://127.0.0.1:8080/`. **Sign in with GitHub**, enter the code, pick the computer. Start any
agent session on this computer and watch it appear. Try **Stop** on it; the desktop's Remote access menu
lists the command under "Remote commands".

## 7. Revoking

In the desktop's Account section press **Revoke** (twice) on the computer. Within a minute the daemon
shows **Offline**, and the relay's log says it disconnected a revoked device. Pair it again to continue.

## When something fails

| You see                                                         | It means                                                                                         |
| --------------------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| `requested path is invalid` or `redirect_to` error after GitHub | the redirect URL is not in the allow list (step 1.3)                                             |
| `not signed in: the token is wrong or expired` (4401)           | the relay's keys do not match the token: check the ES256 key at the JWKS address, and `--issuer` |
| `the token needs two-factor sign-in` (4403)                     | the session is `aal1`: finish the authenticator step                                             |
| relay exits: `no usable signing key`                            | the JWKS address serves no ES256 key (still on HS256)                                            |
| relay exits: database not reachable                             | connection string, password or CA file (step 3)                                                  |
| desktop says sign-in is not set up                              | `.env.local` missing at the repository root, or the app was not restarted                        |
| `the system keychain is not available`                          | on Linux, no Secret Service is running; the daemon never falls back to a plain file              |
