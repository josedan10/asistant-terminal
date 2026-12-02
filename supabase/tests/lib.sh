# Shared by run.sh and relay.sh: a throwaway Postgres in Docker, with the Supabase shim and the
# migrations applied. Sourced, not executed.

# Postgres 17 (alpine), pinned by digest so CI and laptops run the same thing.
IMAGE="postgres@sha256:f9cf3e1f0066f0eb0c48707d864f0ac5941e9ff454a072077d97a4d278d07d73"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Start the container (name in $NAME, optionally publishing 5432 on a random loopback port) and
# wait until it really serves.
start_db() {
  NAME="rook-db-$$"
  # (a plain string, not an array: macOS bash 3.2 calls an empty array unbound under set -u)
  local publish=""
  [ "${1:-}" = "publish" ] && publish="127.0.0.1::5432"
  docker run -d --rm --name "$NAME" -e POSTGRES_PASSWORD=rook -e POSTGRES_DB=rook \
    ${publish:+-p "$publish"} --tmpfs /var/lib/postgresql/data "$IMAGE" -c fsync=off >/dev/null
  trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT

  # The image starts, initializes, restarts once, then serves: wait for three answers in a row.
  local ready=0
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
}
