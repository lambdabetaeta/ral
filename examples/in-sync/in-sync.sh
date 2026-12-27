#!/usr/bin/env bash
# Check that a replica serves the same document as the primary.
set -euo pipefail

if diff <(curl -fsS -- "$1") <(curl -fsS -- "$2"); then
    echo 'in sync'
else
    echo "$2 differs from $1" >&2
    exit 1
fi
