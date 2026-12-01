---
generated_at_commit: 24f73cd8
generated_at_date: 2026-12-01
covers_paths: [desktop/]
---

# Map: desktop

**`desktop` is the shared GUI shell crate over [[map/exarch|exarch]] and [[map/synod|vm-manager]], instantiated at compile time by `&'static Product` rather than a dynamic object trait.** Both `synod` and `exarch-gui` compile against it as thin binary crates supplying branding, capability policies, prompts, rootfs selection, and feature switches.

## Layer order and product seam

`desktop/src/` is organized as five internal layers, **folder < wire < assistant < seam < window**, with `site.rs` as a leaf holding typed I/O sites:

| Layer | Files | Responsibility |
|---|---|---|
| Product | `product.rs` | `&'static Product`, `TerritoryPolicy`, `RuntimeMode`, `StartOptions`, `ProfileId`, `ProfileDescriptor`, `Shared` |
| L0 folder | `folder/{grant,manifest,changes}.rs` | Territory-aware folder admission and baseline/closing walks; diff accounts without file contents |
| L1 wire | `wire.rs` | All `#[derive(TS)]` bindings exported to `desktop/ui/js/bindings/`, DTOs, normalized `MarkDto::Diff`, `WindowReport::of`, `open_as` |
| L2 assistant | `assistant/{runtime,accounts,menu,prompt,conversation,gate,baseline,signin}.rs` | Unified `Runtime::{Vm, Host}`, single-boot conversation setup, gated ingress, credential resolution, multi-service OAuth |
| L3 seam | `seam/{narration,ipc}.rs` | Role-indexed `DesktopEvent` narration, `TenureContext` diff-path normalization, `desktop:*` channel constants |
| L4 window | `window/{app,state,conversation,files,accounts,highlight,live,seal}.rs` | Feature-gated Tauri shell, window lifecycle, `ral-live` protocol, MotW handling, commands |

- **`linux-gui` feature gating.** `window/` and `run()` compile unconditionally on macOS and Windows, and on Linux-gnu only under `--features linux-gui`. Headless Linux builds and musl targets omit WebKitGTK dependencies and expose `run_unavailable`.
- **`Product` switches.** Each binary provides `ProductCapabilities` flags (`live_pages`, `diff_review`, `mid_session_model_switch`), `TerritoryPolicy::{StrictOffice, Workspace}`, `vm_manager::RootfsFlavor`, `default_runtime`, `profiles`, `logins`, `think_tool`, `allow_schedule`, and plain function pointers (`vm_ceiling`, `host_workspace`, `vm_prompt`, `host_prompt`, `net_policy`).
- **Workspace bootstrap without booting.** `window/conversation.rs::bootstrap` checks `exarch::vm` boot media via `vm_manager::detect` for `product.rootfs` without inflating or starting a VM, returning `ProductBootstrap` with `vm_available` and fallback to `RuntimeMode::Host` when unavailable.

## Folder policies and diff normalization

- **`TerritoryPolicy` branching.** `folder/grant.rs::Grant::open` enforces full home/ancestor/settings/hidden-directory refusals under `StrictOffice`, while `Workspace` admits dotfiles and code repositories while still blocking `/`, non-directories, overlaps (`Grant::clear_of`), and vacated tenures (`Grant::meets`).
- **Ignore-aware walks.** `folder/manifest.rs::Manifest::of_folder_via` runs `Walk::all` under `StrictOffice` and `Walk::respecting_ignores` under `Workspace` so `.git/`, `target/`, and `node_modules/` never stall developer workspace snapshots.
- **Metadata accounts and diff correlation.** `seam/narration.rs::normalize_diff_path` uses `TenureContext` (`RuntimeMode`, host `cwd`, active tenures) to strip `/work/<name>/`, VM `/work`-relative `<name>/`, host share prefixes, `cwd`-relative host paths, or single-tenure relative paths into `(Option<TenureId>, rel_path)` on `MarkDto::Diff` across root `Card` and helper `ProcessCard` events.

## Dual runtime: `Runtime::{Vm, Host}`

- **Single-boot startup.** `Conversation::begin` settles all initial grants and opening baselines (`Baseline`) first, while VM detection/boot runs in parallel when selected, and boots `Runtime::Vm` (`exarch::vm::Guest::start` + sequential mounts) or `Runtime::Host` **once** directly with the resolved `(GrantStack, CwdPath)` and prompt (`shell_restarted == false` on turn 1).
- **Live sharing and withdrawal.** `assistant/runtime.rs` unifies `share` and `withdraw` across `Guest::{mount, unmount}` and `Host::rebind_engine` (`RebindMode::SpareBusy` on `share` and `Survivors::Spare`; `RebindMode::DismissAll` on `Survivors::Stop`), passing updated `(GrantStack, CwdPath, system)` so prompt context refreshes across rebinds:
  - `RebindOutcome::Busy` refuses folder additions or asks to confirm withdrawal when workers or unjoined helpers are still running.
  - `RebindOutcome::Failed` leaves the live engine untouched (`Refused`).
  - `RebindOutcome::Rebound` sets `shell_restarted = true` for the next human preface; empty `teardown_failures` yields `Withdrawn::Removed`, while non-empty failures end the conversation with Law-2 `StopEvidence::Unconfirmed` (never `Vacated`).
- **Profile read-only lock.** `Product::forces_read_only` locks every chosen and later-added folder to read-only whenever `ProfileId::ReadOnly` is selected.
- **Windows provenance.** `window/files.rs` gates `:Zone.Identifier` Mark-of-the-Web stamping strictly on `TerritoryPolicy::StrictOffice`.

## `desktop/ui/` — shared static frontend

Pure ES modules without a bundler, type-checked and tested with Deno (`just ui`):

- **`js/product.js`** fetches `ProductBootstrap` once at boot (`initProduct`), renders product chrome and wordmark, resolves `StartOptions` fallback (`resolveStartOptions`, `isProfileReadOnly`), picks OAuth login methods, flattens listed models (`flattenModelOptions`), and accumulates `(tenure, rel_path)` diff hunks (`accumulateDiffs`).
- **`js/start-screen.js` & `js/sign-in.js` & `js/accounts.js`** render the `In VM` / `On this computer` toggle with inline VM unavailability reasons, optional capability profile selector, and multi-service OAuth controls (`openai-chatgpt`, `openai-codex` browser + device, `xai-grok` device).
- **`js/conversation.js` & `js/status.js`** keep the read-only folder lock in sync with `"Add folder"` (`#add-writable` hidden), provide the interactive topbar `/model` and effort switcher (`ipc.switchModel` → `ConversationUpdate::ModelChanged`) when `mid_session_model_switch` is true, and route updates by generation-safe attempt tokens.
- **`js/prose.js` & `js/live.js`** gate live-frame rendering on `capabilities.live_pages`, serving settled `live-html` blocks only on the `ral-live` scheme (`desktop/src/window/live.rs`, sealed on macOS by `seal.rs`).
- **`js/change-report.js`** shows stat-only changes when `capabilities.diff_review` is false (`synod`), and attaches collapsible inline `MarkDto::Diff` cards (`renderMarkCard`) to matching `ChangeFile` rows when `capabilities.diff_review` is true (`exarch-gui`).

## See also

[[map/synod|synod]], [[map/exarch|exarch]], [[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]], [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[design/live-page-egress|live-page-egress]].
