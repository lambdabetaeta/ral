#!/usr/bin/env bash
# Join compressed logs into one file, unless it is already built.
set -euo pipefail

out="$1"
shift

if [[ -e $out ]]; then
    echo "$out already built"
    exit 0
fi

gzip -dc -- "$@" > "$out"
echo "built $out"
