#!/usr/bin/env bash
# Run a command inside a private D-Bus session whose Secret Service (gnome-keyring) is unlocked, so
# the daemon can keep a device token in a real keychain on a headless Linux box.
#   bench/sync-bench.sh target/release/rookd-bench --rookd target/release/rookd --sync
# The keyring lives only in this session and is thrown away with it. It is created with a fixed
# placeholder password because gnome-keyring will not create a keyring without one (an empty password
# opens a graphical prompt); nothing it protects outlives the command.
set -euo pipefail
exec dbus-run-session -- bash -c '
  set -euo pipefail
  export $(printf "%s" "throwaway-ci-keyring" | gnome-keyring-daemon --unlock --components=secrets)
  exec "$@"
' bash "$@"
