#!/usr/bin/env bash
# Refuse to publish an archive that holds a .env file.
set -euo pipefail

if tar -tzf "$1" | grep -qE '(^|/)\.env$'; then
    echo "$1 holds a .env file: not publishing" >&2
    exit 1
fi
echo "$1 is clean: publishing"
