#!/usr/bin/env bash
# The relay against a real Postgres: the same throwaway database as run.sh, with the shim and
# migrations applied, then the relay's database tests (crates/rook-relay/tests/pg.rs) as the
# service role, the way production connects. Usage: supabase/tests/relay.sh
set -euo pipefail
. "$(dirname "$0")/lib.sh"
start_db publish

for f in "$HERE/00_shim.sql" "$HERE"/../migrations/*.sql; do
  docker exec -i "$NAME" psql -X -U postgres -d rook -v ON_ERROR_STOP=1 -q < "$f" >/dev/null
done
# The service role can log in here (in Supabase the pooler does that for us).
docker exec "$NAME" psql -X -U postgres -d rook -v ON_ERROR_STOP=1 -q \
  -c "alter role service_role login password 'service'" >/dev/null

port="$(docker port "$NAME" 5432/tcp | head -n1 | sed 's/.*://')"
export ROOK_TEST_ADMIN_URL="postgres://postgres:rook@127.0.0.1:$port/rook?sslmode=disable"
export ROOK_TEST_DATABASE_URL="postgres://service_role:service@127.0.0.1:$port/rook?sslmode=disable"
export ROOK_REQUIRE_DB=1
cd "$HERE/../.."
cargo test -p rook-relay --test pg
