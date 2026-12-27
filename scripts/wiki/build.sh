#!/usr/bin/env bash
# Build the ral/exarch wiki (docs/ral-wiki) into site/wiki/ with Quartz v5.
#
# Run by .github/workflows/pages.yml, and locally to preview the published wiki.
# Quartz is its own Node project, so we clone it (pinned), drop in our config,
# and point its build at the wiki.
#
# Requires Node >= 22 and npm >= 10.9.2 (Quartz v5).  Pass --serve to live-preview
# instead of writing into site/wiki/.
set -euo pipefail

QUARTZ_REF="v5.0.0"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="${TMPDIR:-/tmp}/ral-wiki-quartz"

# An install is reused only if made from these files (Quartz's lockfile pins the
# plugins) by this Node.
STAMP="$(cat "$0" "$ROOT/scripts/wiki/quartz.config.yaml" | git hash-object --stdin) $(node -p 'process.arch + process.version')"

if [[ "$(cat "$WORK/.ral-stamp" 2>/dev/null)" != "$STAMP" ]]; then
  rm -rf "$WORK"
  git clone --depth 1 --branch "$QUARTZ_REF" https://github.com/jackyzha0/quartz.git "$WORK"
  cp "$ROOT/scripts/wiki/quartz.config.yaml" "$WORK/quartz.config.yaml"
  # The installer exits 0 even when a plugin failed; only its last line tells.
  (cd "$WORK" && npm ci && npx quartz plugin install | awk '{ print } /✓ Installed/ { ok = 1 } END { exit !ok }')
  echo "$STAMP" >"$WORK/.ral-stamp"
fi
cd "$WORK"

if [[ "${1:-}" == "--serve" ]]; then
  exec npx quartz build -d "$ROOT/docs/ral-wiki" --serve
fi

npx quartz build -d "$ROOT/docs/ral-wiki" -o "$ROOT/site/wiki"
echo "wiki built → $ROOT/site/wiki"
