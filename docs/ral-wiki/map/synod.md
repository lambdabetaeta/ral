---
generated_at_commit: 115e5ed78
generated_at_date: 2026-12-27
covers_paths: [synod/]
---

# Map: synod

**Synod is the office product over the [[map/desktop|desktop]] shell: its crate supplies persona, grants and prompts; the machine it runs in is mapped in [[map/vm|vm]].** It passes `&DESKTOP_APP` to `desktop::run`. Why it is a crate: [[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]]; the machine: [[design/guest-machine|guest-machine]]; folders: [[decisions/261125_hot-shared-folders|hot-shared-folders]]; engine replacement, `GuestReaper` and `ports::INIT` (`Reap` and one-way `Halt`): [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]].

- `src/lib.rs` — `DESKTOP_APP`, and in it Synod's `Product` ([[map/exarch|exarch]]): `exarch::app::SYNOD`, `providers.ral`, `RootfsFlavor::Office`, `only_in_machine`, five minutes of `exarchate_idle`, its own grants (`takes_base` is not set, so `--base` is refused), `exarch::net_policy::load()` for a machine; live pages on, mid-session model switching off, no profiles, ChatGPT login only.
- `src/admission.rs` — `admit_documents`, which uses `ProtectedPaths` to decide whether to admit a folder: `exarch::folders::Folder::admit`, and besides it refuses home, what holds it, and settings trees (`ral_core::path::settings_trees`), of which a Mac's `~/Library` spares iCloud Drive and nothing else; each `~/.name` counts as one of those trees, and a temp folder spares only what lies under it within a tree that holds it; where no home is found it refuses every folder.
- `src/grant.rs` — `vm_ceiling` (guest `/work` and scratch, no editor, GPU withheld, no `run`: the machine names no program, [[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]; golden `src/golden/ceiling-grant.md`); `host_stack` (shared folders and scratch, the office `TOOLBOX` and bundled tools, `ShellVerb::Chdir` only, offline, sealed by `exarch::policy::secure_host_stack`).
- `examples/guest-acceptance.rs` — boots the office or development product, attaches with its guest ceiling and network policy, or with no grant (`open`), and checks runs through `dispatch_to_report` with a mute host. `TUNNELS` are the network cases of every product; `Origin` is a server on the host that the gate dials for one name.
- `src/prompt.rs` — `assemble_vm`, `assemble_host` over `data/*.md`, `exarch::prompt::{RAL_REFERENCE, EDIT_REPLACE}` and the optional `house-rules.md` from trusted config.
- `data/` — prompt text: `system.md` (persona), `toolbox.md`, `folder.md`, `host.md`, `network.md` and `host-network.md`, `live.md`, `surface.md`, `office-examples.md`.
- `src/main.rs` — `exarch::main(&DESKTOP_APP.product)` first, which returns only where there is a window to open, then `desktop::run`; `desktop::run_unavailable` where no window builds.
- `build.rs` — `tauri_build::build()` on macOS, Windows and Linux under `linux-gui` only.
- `tauri.conf.json`, `tauri.windows.conf.json` — the window and its CSP (`frame-src` per platform, [[design/live-page-egress|live-page-egress]]).
- `tauri.bundle.conf.json` — the office guest media, and `check-media` as `beforeBuildCommand` ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]); `tauri.bundle.windows.conf.json` stages `openvmm.exe`; `tauri.bundle.notices.conf.json` the third-party notices.
- `mod.just` — names the package for the `just synod::` recipes of [[map/desktop|desktop]]'s `bundle.just`.
- `capabilities/`, `gen/`, `icons/` — Tauri inputs and generated schemas.

See [[map/exarch|exarch]] for the library synod embeds and [[design/exarch-architecture|exarch-architecture]] for the loop both products run.
