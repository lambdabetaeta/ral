#!/usr/bin/env bash
# Back up each file and write a manifest of the backups.
set -euo pipefail

manifest="$1"
shift

back_up() {
    cp -v -- "$1" "$1.bak"
    printf '%s\n' "$1.bak"
}

: > "$manifest"
for f in "$@"; do
    saved=$(back_up "$f")
    printf '%s\n' "$saved" >> "$manifest"
done
