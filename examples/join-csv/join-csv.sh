#!/usr/bin/env bash
# Inner-join two CSVs on a shared key column (given by number).
set -euo pipefail

export LC_ALL=C
left=$1 right=$2 key=$3
join -t, -1 "$key" -2 "$key" <(head -n 1 -- "$left") <(head -n 1 -- "$right")
join -t, -1 "$key" -2 "$key" \
    <(tail -n +2 -- "$left" | sort -t, -k"$key,$key") \
    <(tail -n +2 -- "$right" | sort -t, -k"$key,$key")
