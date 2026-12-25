#!/bin/sh
# The Codex plan hides newer models from older clients: warn, never fail, when
# the version exarch states is behind the latest stable Codex release.
file=exarch/src/provider/oauth/codex.rs
cd "$(dirname "$0")/.." || exit 0
ours=${1:-$(sed -n 's/^const DEFAULT_CODEX_CLIENT_VERSION: &str = "\(.*\)";$/\1/p' "$file")}
if [ -z "$ours" ]; then
  echo "::warning file=$file::scripts/codex-version.sh found no DEFAULT_CODEX_CLIENT_VERSION to check"
  exit 0
fi
# `releases/latest` passes over drafts and prereleases.
release=$(curl -fsS --max-time 20 ${GH_TOKEN:+-H "Authorization: Bearer $GH_TOKEN"} \
  https://api.github.com/repos/openai/codex/releases/latest 2>/dev/null) || exit 0
latest=$(printf '%s' "$release" | jq -r '.tag_name // empty | ltrimstr("rust-v")' 2>/dev/null)
case $latest in
  [0-9]*.[0-9]*.[0-9]*) ;;
  *) exit 0 ;;
esac
oldest=$(printf '%s\n%s\n' "$ours" "$latest" | sort -V | head -n 1)
if [ "$ours" != "$latest" ] && [ "$oldest" = "$ours" ]; then
  echo "::warning file=$file::DEFAULT_CODEX_CLIENT_VERSION is $ours, behind Codex $latest; raise it in $file, or newer models stay hidden"
fi
