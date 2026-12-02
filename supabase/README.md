# Supabase schema for sync (phase 5D)

The cloud side of Rook's sync: who a user's computers are, how a new one is paired, which projects
it allows, and an audit of remote commands. Nothing here is deployed by CI; applying it to a
Supabase project is a manual step for the account owner (`supabase db push`, see
`docs/SYNC.md`).

```text
migrations/   the schema, row level security and the functions (apply in order)
tests/        a throwaway Postgres in Docker, a shim for Supabase's auth pieces, and the tests
```

Run the tests with `just db-test` (or `supabase/tests/run.sh`). They need Docker and nothing else:
no Supabase CLI, no account, no network after the image is pulled.

## What is stored

| Table             | Holds                                                            | Clients can                        |
| ----------------- | ---------------------------------------------------------------- | ---------------------------------- |
| `profiles`        | one row per user, made by a trigger                              | read their own                     |
| `devices`         | a user's paired computers (name, last seen, revoked or not)      | read and rename their own          |
| `device_secrets`  | sha256 of each device token                                      | nothing (relay only)               |
| `pairings`        | pairings waiting or used (name, expiry)                          | read their own                     |
| `pairing_secrets` | sha256 of each one-time pairing code                             | nothing (relay only)               |
| `projects`        | projects a computer allows remote work on (a name, never a path) | manage their own, on their devices |
| `audit_log`       | every remote command the relay saw                               | read their own (relay writes)      |

There is deliberately **no table for board snapshots or commands**: the relay holds the latest
board in memory only, so the cloud keeps no copy of what agents are doing.

## How the rules hold

- Every table has row level security, and the migration revokes the platform's default grants to
  `anon` and `authenticated` before granting back only what is listed above. Tests fail if any
  table lacks RLS, if `anon` holds any table privilege, or if a signed-in user can touch a secrets
  table.
- Security state changes only through functions: `create_pairing` (signed-in users; a 244-bit code
  returned once, only its hash kept, five minutes, one use, at most five waiting), `redeem_pairing`
  and `find_device` (relay only), `revoke_device` (the owner; the token hash is deleted at once and
  a revoked device cannot be revived). All are `security definer` with a pinned `search_path`.
- Deleting a user cascades to everything of theirs and touches nothing of anyone else's.

## Tests

`10_structure` (properties of the whole schema, so a table or function added later cannot skip
them), `20_isolation` (two users, every table, reads and writes, anon, the relay), `30_pairing`,
`40_revocation`, `50_cascade`. The suite was checked by breaking the schema on purpose (RLS off,
readable secrets, visible-to-all policy, reusable code, revoked device still found); each is caught.
