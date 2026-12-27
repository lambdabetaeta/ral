#!/usr/bin/env bash
# Fetch a file from whichever mirror responds first.
set -euo pipefail
path=$1; shift
tmp=$(mktemp -d)
declare -A out=()
trap 'kill "${!out[@]}" 2>/dev/null || true; rm -rf -- "$tmp"' EXIT
for m in "$@"; do
    file="$tmp/${#out[@]}"
    curl -fsSL --max-time 20 -o "$file" -- "$m/$path" &
    out[$!]=$file
done
wait -n -p won
cat -- "${out[$won]}"
