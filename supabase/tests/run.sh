#!/usr/bin/env bash
# Row level security tests: a throwaway Postgres in Docker, the shim, the migrations, then every
# test file. No cloud, no Supabase CLI. Usage: supabase/tests/run.sh
set -euo pipefail

. "$(dirname "$0")/lib.sh"
start_db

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
