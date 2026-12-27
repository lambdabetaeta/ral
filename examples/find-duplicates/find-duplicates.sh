#!/usr/bin/env bash
# Group files with identical content (by sha256) and print duplicate sets.
set -euo pipefail

root="$1"

find "$root" -type f -exec sha256sum {} + \
    | sort \
    | uniq -w64 --all-repeated=separate
