#!/usr/bin/env bash
# Pack a site and publish the archive, reporting failure.
set -euo pipefail

site="$1"
dest="$2"
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT

publish() {
    tar -czf "$stage/site.tar.gz" -C "$site" .
    mv -- "$stage/site.tar.gz" "$dest"
}

if publish; then
    echo "published $dest"
else
    echo 'publish failed' >&2
    exit 1
fi
