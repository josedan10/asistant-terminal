#!/bin/sh
set -eu
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
policy="$dir/policy.json"
update=$(dirname "$0")/../allow-antigravity.sh
echo '{"rules":[],"tools":[{"tool":"Edit","decision":"ask"}]}' > "$policy"
sh "$update" "$policy"
sh "$update" "$policy"
jq -e '. == {"rules":[{"command":"agy","decision":"allow"}],"tools":[{"tool":"Edit","decision":"ask"}]}' "$policy" >/dev/null
for input in '{"rules":[{"command":"agy","decision":"deny"}]}' '{"rules":[{"command":"agy","decision":"ask"}]}' 'invalid'; do
    echo "$input" > "$policy"
    if sh "$update" "$policy" 2>/dev/null; then exit 1; fi
    test "$(cat "$policy")" = "$input"
done
