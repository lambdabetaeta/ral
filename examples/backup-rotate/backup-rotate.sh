#!/usr/bin/env bash
# Keep the N newest backups in a directory; delete the rest.
set -euo pipefail

dir="$1"
keep="$2"
[[ $keep =~ ^\+?[0-9]+$ ]] || { echo "keep must be at least 0, got $keep" >&2; exit 1; }
keep=$((10#${keep#+}))

cd -- "$dir"
ls -t | tail -n +$((keep + 1)) | while IFS= read -r f; do
    echo "removing $f"
    rm -- "$f"
done
