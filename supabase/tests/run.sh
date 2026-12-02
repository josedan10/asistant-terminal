#!/usr/bin/env bash
# Row level security tests: a throwaway Postgres in Docker, the shim, the migrations, then every
# test file. No cloud, no Supabase CLI. Usage: supabase/tests/run.sh
set -euo pipefail

# Postgres 17 (alpine), pinned by digest so CI and laptops run the same thing.
IMAGE="postgres@sha256:f9cf3e1f0066f0eb0c48707d864f0ac5941e9ff454a072077d97a4d278d07d73"
HERE="$(cd "$(dirname "$0")" && pwd)"
NAME="rook-rls-$$"

docker run -d --rm --name "$NAME" -e POSTGRES_PASSWORD=rook -e POSTGRES_DB=rook \
  --tmpfs /var/lib/postgresql/data "$IMAGE" -c fsync=off >/dev/null
cleanup() { docker rm -f "$NAME" >/dev/null 2>&1 || true; }
trap cleanup EXIT

# The image starts, initializes, restarts once, then serves: wait for two answers in a row.
ready=0
for _ in $(seq 1 90); do
  if docker exec "$NAME" pg_isready -U postgres -d rook >/dev/null 2>&1; then
    ready=$((ready + 1))
    [ "$ready" -ge 3 ] && break
  else
    ready=0
  fi
  sleep 1
done
[ "$ready" -ge 3 ] || { echo "postgres did not come up" >&2; exit 1; }

passed=0
for f in "$HERE/00_shim.sql" "$HERE/01_helpers.sql" "$HERE"/../migrations/*.sql "$HERE"/[1-9][0-9]_*.sql; do
  [ -e "$f" ] || continue
  echo "== $(basename "$f")"
  status=0
  out="$(docker exec -i "$NAME" psql -X -U postgres -d rook -v ON_ERROR_STOP=1 -q < "$f" 2>&1)" || status=$?
  printf '%s\n' "$out" | sed -n 's/^psql:[^ ]* *NOTICE:  //p; s/^NOTICE:  //p'
  passed=$((passed + $(printf '%s\n' "$out" | grep -c 'NOTICE:  ok - ' || true)))
  if [ "$status" -ne 0 ] || printf '%s\n' "$out" | grep -q 'not ok - '; then
    echo "FAILED in $(basename "$f")" >&2
    printf '%s\n' "$out" | grep -vE 'NOTICE:  ok - ' >&2
    echo "row level security tests FAILED ($passed assertions passed before the failure)" >&2
    exit 1
  fi
done
echo "row level security tests passed: $passed assertions"
