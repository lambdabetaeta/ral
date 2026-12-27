#!/usr/bin/env bash
# Run several check scripts at once; fail as soon as one does.
set -euo pipefail

trap 'kill $(jobs -p) 2>/dev/null || true' EXIT

for check in "$@"; do
    sh -- "$check" &
done

for _ in "$@"; do
    wait -n
done

echo 'all checks passed'
