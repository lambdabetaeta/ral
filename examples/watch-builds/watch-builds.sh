#!/usr/bin/env bash
# Run make in several directories at once, waiting for all to finish.
set -euo pipefail
pids=()
for dir in "$@"; do
    make -C "$dir" &
    pids+=("$!")
done
rc=0
for pid in "${pids[@]}"; do
    wait "$pid" || rc=$?
done
exit "$rc"
