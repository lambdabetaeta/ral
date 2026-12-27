set windows-shell := ['powershell.exe', '-NoLogo', '-NoProfile', '-Command']

# A product's mod.just sets `package`; its recipes run in that directory.
#
# Guest media are resources of tauri.bundle.conf.json alone, its
# third-party notices of tauri.bundle.notices.conf.json alone, and OpenVMM of
# tauri.bundle.windows.conf.json alone, so a checkout without them still
# compiles the product. Linux has no VM backend, so its bundle carries no guest media.

notices := justfile_directory() / 'target' / 'third-party' / 'THIRDPARTY-' + uppercase(package)

# Bundle into a .app and .dmg (needs the Tauri CLI, cargo-about and an arm64 guest image).
[macos]
bundle:
    mkdir -p {{quote(parent_directory(notices))}}
    {{quote(just_executable())}} --justfile {{quote(justfile())}} third-party {{package}} "$(rustc --print host-tuple)" {{quote(notices)}}
    cargo tauri build --config tauri.bundle.notices.conf.json --config tauri.bundle.conf.json

# Bundle into an .msi (needs the Tauri CLI, cargo-about, an amd64 guest image and a staged OpenVMM).
[windows]
bundle: _openvmm
    New-Item -ItemType Directory -Force {{quote(parent_directory(notices))}} > $null
    & {{quote(just_executable())}} --justfile {{quote(justfile())}} third-party {{package}} (rustc --print host-tuple) {{quote(notices)}}
    cargo tauri build --config tauri.bundle.notices.conf.json --config tauri.bundle.conf.json --config tauri.bundle.windows.conf.json

# The files scripts/build-openvmm.ps1 stages, which the .msi installs beside the product's .exe.
[windows]
_openvmm:
    foreach ($file in 'openvmm.exe', 'LICENSE-OPENVMM', 'THIRDPARTY-OPENVMM') { $path = Join-Path '{{justfile_directory() / 'target' / 'openvmm'}}' $file; if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "OpenVMM is not staged: $path is missing; run scripts/build-openvmm.ps1 from the repository root first" } }

# Compile with the Linux window, which `just build` leaves out.
[linux]
build:
    cargo build --features linux-gui

# Bundle for Linux (needs the Tauri CLI and cargo-about; host runtime only).
[linux]
bundle:
    mkdir -p {{quote(parent_directory(notices))}}
    {{quote(just_executable())}} --justfile {{quote(justfile())}} third-party {{package}} "$(rustc --print host-tuple)" {{quote(notices)}}
    cargo tauri build --features linux-gui --config tauri.bundle.notices.conf.json
