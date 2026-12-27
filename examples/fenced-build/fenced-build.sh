#!/usr/bin/env bash
# Run a project's build script; its products go under out/.
set -euo pipefail

cd -- "$1"
mkdir -p out
env -i PATH="$PATH" HOME="$HOME" sh build.sh
