#!/usr/bin/env bash
# Print the JSON value at a dotted path: json-get servers.json 0.host
set -euo pipefail

jq -c ".$2" "$1"
