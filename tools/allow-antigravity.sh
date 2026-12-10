#!/bin/sh
# Run with Rook stopped so the daemon reloads the policy on startup.
set -eu
policy=${1:-"${ROOK_HOME:-$HOME/Library/Application Support/Rook}/policy.json"}
if [ ! -f "$policy" ]; then
    echo "No saved policy at $policy. Rook's default policy already allows agy." >&2
    exit 1
fi
if [ -L "$policy" ]; then
    echo "Supply the policy file itself instead of a symlink." >&2
    exit 1
fi
tmp=$(mktemp "$policy.XXXXXX")
trap 'rm -f "$tmp"' EXIT
jq -es '
    if length != 1 or (.[0].rules | type) != "array" then error("expected a policy with a rules array")
    else .[0] end
    | [.rules[] | select(.command == "agy")] as $existing
    | if ($existing | length) == 0 then .rules += [{"command":"agy","decision":"allow"}]
      elif $existing[0].decision == "allow" then .
      else error("existing agy rule requires a manual decision") end
' "$policy" > "$tmp"
mv "$tmp" "$policy"
