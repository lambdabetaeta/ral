set windows-shell := ['powershell.exe', '-NoLogo', '-NoProfile', '-Command']

mod vm 'vm-image/mod.just'
mod synod 'synod/mod.just'
mod exarch-gui 'exarch-gui/mod.just'

# Warnings fail every recipe, rustdoc and clippy included.  Cargo denies them
# after compiling, so unlike `RUSTFLAGS=-D warnings` this leaves fingerprints
# alone: a bare `cargo` call reuses the artifacts a recipe built, and the
# rustflags in a machine's cargo config are not overridden.
export CARGO_BUILD_WARNINGS := env('CARGO_BUILD_WARNINGS', 'deny')

# What releases ship, so CI compiles what ships.
features := 'ral/allutils'

# Where `cargo install` puts binaries.
cargo_home := env('CARGO_HOME', home_directory() / '.cargo')

[private]
default:
    @just --list --list-submodules

# Build all workspace targets.
build:
    cargo build --workspace --all-targets --features {{features}} --keep-going

# Run runtime tests, optionally only those whose path matches, e.g. `just test corpus::`.
test *filter:
    cargo test --workspace --features {{features}},ral-core/test-util,exarch/test-util --no-fail-fast -- {{filter}}

# Run unit tests alone: the fast inner loop.
test-unit:
    cargo test --workspace --lib --bins --features {{features}},ral-core/test-util,exarch/test-util

# Rewrite the run corpus's goldens (tests/run/**/*.out) from current output.
bless: (_bless '1')

_bless $RAL_BLESS:
    cargo test -p ral --features {{features}} --test integration -- corpus::run

# Rustfmt, clippy, and the source's structural laws.
lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --features {{features}} --keep-going
    # As released: with the tests come features that hide a missing item.
    cargo check -p ral -p exarch
    cargo check -p synod -p exarch-gui
    cargo test -p ral-lint

# Generate Rust documentation and check its links.
rustdoc:
    cargo doc --workspace --no-deps --document-private-items --features {{features}}

# Clippy for the platforms an x86-64 host does not build: x86-64 musl and Windows (needs clang, lld, cargo-xwin).
check-x86 $CC_x86_64_unknown_linux_musl='clang':
    rustup -q target add x86_64-unknown-linux-musl x86_64-pc-windows-msvc
    cargo clippy -p ral-core -p ral --all-targets --features {{features}} --target x86_64-unknown-linux-musl
    cargo xwin clippy --workspace --all-targets --features {{features}} --target x86_64-pc-windows-msvc --keep-going

# Clippy for the platforms an arm64 host does not build: arm64 musl and macOS (needs clang, lld; macOS needs a Mac for its C sysroot).
check-arm64 $CC_aarch64_unknown_linux_musl='clang' $CC_aarch64_apple_darwin='clang':
    rustup -q target add aarch64-unknown-linux-musl aarch64-apple-darwin
    cargo clippy -p ral-core -p ral --all-targets --features {{features}} --target aarch64-unknown-linux-musl
    cargo clippy -p ral-core -p ral -p vm-manager --all-targets --features {{features}} --target aarch64-apple-darwin

# Build the site and the wiki into site/.
docs: site wiki

# ts-rs emits extensionless imports, hence sloppy imports.

# Type-check desktop's renderer against the TypeScript its Rust types export.
[working-directory('desktop/ui')]
ui: _bindings
    deno check --unstable-sloppy-imports js/*.js tests/*.ts
    deno test --no-check --unstable-sloppy-imports --allow-read tests/

# Test the editor grammars against their fixtures (needs tree-sitter and node).
[unix]
editors:
    cd editors/tree-sitter-ral && tree-sitter generate && tree-sitter test
    bash editors/ral-syntax/tests/run.sh

_bindings:
    cargo test -p desktop --quiet export_bindings

# Render the static site into site/ (needs uv, tree-sitter, node and a C compiler).
[private]
site:
    uv run website/build.py

# Run the transcripts that the site shows, and write what they print into website/pages/ (needs ral on PATH).
[private, unix]
site-replay:
    uv run website/build.py --replay

# Build the wiki into site/wiki/ with Quartz; `just wiki --serve` previews it.
[private]
wiki *args:
    bash scripts/wiki/build.sh {{args}}

# CI's recipes on this host, bar the notices check.
ci: lint rustdoc test docs ui

# Run recipes in the Linux container, e.g. `just box lint test`.
[unix]
box +recipes:
    #!/bin/sh
    set -eu
    engine=$(command -v docker || command -v podman) || { echo 'box: needs docker or podman on PATH' >&2; exit 1; }
    "$engine" build -q -t ral-linux-box -f scripts/linux-box.Dockerfile scripts >/dev/null
    # A fresh named volume is root-owned.
    "$engine" run --rm --user root -v ral-linux-target:/workspace/.target-linux ral-linux-box chown dev:dev /workspace/.target-linux
    # --privileged: bwrap needs an unmasked /proc and a fresh devpts.  --init
    # reaps orphaned sandbox trees.  A tmpfs /tmp: fuse-overlayfs answers
    # ENOENT for ENAMETOOLONG.
    exec "$engine" run --rm --privileged --init -e RAL_REQUIRE_SANDBOX=1 -e CARGO_BUILD_JOBS \
        --tmpfs /tmp:rw,exec,mode=1777 \
        -v "$PWD:/workspace" \
        -v ral-linux-cargo:/home/dev/.cargo \
        -v ral-linux-rustup:/usr/local/rustup \
        -v ral-linux-target:/workspace/.target-linux \
        ral-linux-box sh -c 'rustup -q target add "$(uname -m)-unknown-linux-musl" && exec just "$@"' box {{recipes}}

# Write the third-party notices of PACKAGE, as built for TARGET with FEATURES, to OUT in an existing directory (needs cargo-about 0.9.3).
third-party package target out *features:
    cargo about generate --fail --locked --config packaging/about/about.toml --manifest-path {{package}}/Cargo.toml --target {{target}} {{ if features == '' { '' } else { '--features ' + quote(features) } }} --name notices --output-file {{quote(out)}} packaging/about

# Build and install ral and exarch from source.
[unix]
install: _install-crates
    #!/bin/sh
    set -eu
    cargo_home={{quote(cargo_home)}}
    # ral-sh is a name, not a binary: the POSIX bridge lives in ral and keys on argv[0].
    ln -sfn ral "$cargo_home/bin/ral-sh"
    # Ad-hoc signing is a macOS ritual; exarch's carries the entitlement `exarch --vm` needs.
    if [ "$(uname -s)" = Darwin ]; then
        codesign -s - "$cargo_home/bin/ral"
        codesign -s - -f --entitlements exarch/Entitlements.plist "$cargo_home/bin/exarch"
    fi

# Build and install ral and exarch from source.
[windows]
install: _install-crates

# Install ral for every user too, as a login shell they may choose (asks for sudo).
[unix]
install-system: install
    #!/bin/sh
    set -eu
    new={{quote(cargo_home)}}/bin/ral
    bin=/usr/local/bin
    # Only a ral that runs may replace a login shell.
    "$new" -c 'echo ok' > /dev/null
    sudo mkdir -p "$bin"
    # Renamed into place: open sessions keep the file they run.
    sudo install -m 755 "$new" "$bin/.ral.new"
    sudo mv "$bin/.ral.new" "$bin/ral"
    sudo ln -sfn ral "$bin/ral-sh"
    # A newline first, for the file may not end in one.
    grep -qxF "$bin/ral-sh" /etc/shells || printf '\n%s\n' "$bin/ral-sh" | sudo tee -a /etc/shells > /dev/null
    echo "To make it your login shell: chsh -s $bin/ral-sh"

_install-crates:
    cargo +stable install --root {{quote(cargo_home)}} --force --locked --path ral
    cargo +stable install --root {{quote(cargo_home)}} --force --locked --path exarch

# Build release and time the bench/*.ral benchmarks with hyperfine.
bench:
    cargo run -p ral --quiet -- scripts/bench.ral
