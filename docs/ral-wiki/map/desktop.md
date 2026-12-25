---
generated_at_commit: 7e3e0408c
generated_at_date: 2026-12-25
covers_paths: [desktop/]
---

# Map: desktop

**`desktop` is the GUI shell both `synod` and `exarch-gui` run: a product value over five layers — folder, wire, assistant, seam, window — plus `desktop/ui/`; this page names their files and entry symbols.** A product is a `&'static Product` of plain data and function pointers; the shell runs one assistant, in a machine or on the host, over the folders a person shares. Products are mapped on [[map/synod|synod]] and [[map/exarch|exarch]].

The layers depend downward only: folder < wire < assistant < seam < window. `site.rs` holds the layers' typed I/O sites; `test_fixture.rs` holds the `OFFICE` and `WORKSPACE` products tests run.

## Product

- `lib.rs` exports `Product`, `RuntimeMode`, `Runtimes`, `Shared`, `StartOptions`, `TerritoryPolicy`, and `run` (or `run_unavailable` where no window builds: macOS, Windows, and glibc Linux under `--features linux-gui`).
- `product.rs`: `Product` (switches `live_pages`, `diff_review`, `mid_session_model_switch`; `profiles`, `logins`, `runtimes`, and five function pointers `vm_ceiling`, `net_policy`, `vm_prompt`, `host_workspace`, `host_prompt`); `Product::normalize_options` gives every function options whose runtime and profile the product grants.

## Folder

- `folder/grant.rs`: `admit` wraps `exarch::vm::Folder::admit` and, under `StrictOffice`, refuses home, what holds it, and settings trees.
- `folder/manifest.rs`: `Manifest::of_folder_via` is the stat-only walk (`Walk::all` under `StrictOffice`, `Walk::work_tree` under `Workspace`); `Manifest::unread`.
- `folder/changes.rs`: `job_report` compares two manifests into `JobReport`; `Change::{Modified, Touched, Renamed, ..}`.
- `folder/diff.rs`: `diffs` is the diff review, bounded by `FILE_CAP` (512 KiB), `FOLDER_CAP` (32 MiB), `REPORT_CAP` (8 MiB); `GRAIN_NS` (2 s) is the timestamp grain below which a diff is never reused; `Undiffed` says why a file has none.

## Wire

- `wire.rs`: every `#[derive(TS)]` type, exported to `desktop/ui/js/bindings/`; `WindowReport::of`, `ConversationUpdate::Events`, `DesktopEvent` (including `DesktopEvent::Warning`), `FolderAccount::{Kept, Unavailable}`, `Withdrawal::of`, `FolderOutcome`, `TenureDto`, `RequestId`, `open_as` (the `OPENABLE` list).

## Assistant

- `assistant/accounts.rs`: `wallet`, exarch's `Wallet` prepared once before any thread; `menu.rs`: cached model listings.
- `assistant/attend.rs`: `converse`, both sides of one conversation to its joined end, each a thread. `attend/words.rs` is all that crosses between them: `Ask`, `Chore`, `Done`, `Heard`, `End`.
  - `attend/page.rs`, the page's side: `Page` holds the window on the run ([[design/window|window]]), the picture and what waits; it never blocks on work.
  - `attend/host.rs`, the host's side: one chore at a time, the start, a walk, a folder change, admitting the next job.
- `assistant/conversation.rs`: `Conversation::begin` and `start_vm` open a fresh run ([[map/exarch|exarch]]); `Shares`, its `Tenure`s and their `Ledger`s account for the shared folders and make the changes. A conversation may begin with no folder: the assistant then has its scratch alone (in a VM, an empty `/work`), and its run is filed under the relative name `NO_FOLDER`, which is no folder's project.
- `assistant/runtime.rs`: `Runtime` and `HostRuntime` hold the guest with its `RunLock` or the host with its `Scratch`; `Runtime::end` orders shutdown. `Proof`, `Unmade` and `apply_rebind_outcome` project folder changes.
- `assistant/prompt.rs`: `brief`, what the agent is told of the folders.
- `assistant/baseline.rs`: `Baseline`, one opening walk's thread; `take`.

How a change flows through these is [[internals/a-folder-change|a-folder-change]].

## Seam

- `seam/narration.rs`: `Picture` draws a window's news as batches of `DesktopEvent`s: each slice of the root and its helpers, and of the present the root's unfinished text and state and how many helpers are at work.
- `seam/ipc.rs`: the `desktop:*` event names (`CONVERSATION_EVENT`, `MODELS_REFRESHED`, `SIGN_IN_STEP`, `SIGN_IN_DONE`).

## Window

- `window/app.rs`: `run`, `open_main_window`, `navigation_guard`, `is_own_page`, `is_live_frame`, `is_dev_server`; registers every command and the single close.
- `window/state.rs`: `Running`, `Owner`, `Handle`, `Review` and `Accounts`; a `Handle` leads to the page's side of its conversation.
- `window/conversation.rs`: the commands (`bootstrap`, `start_conversation`, `send_message`, `change_folder`, `rewind`, `stop_job`, ...), each of which puts one `Ask` there, and `Emitter`, which publishes only while its generation owns the slot, words that come back excepted.
- `window/files.rs`: `open_file`, `open_url`, `link_to_follow`.
- `window/accounts.rs`: key, endpoint and sign-in commands; `window/highlight.rs`: ral highlighting in UTF-16 offsets.
- `window/live.rs`: the `ral-live` scheme (`serve`, `route`, `may_serve_shell`, `POLICY`); `window/seal.rs`: macOS only, `Sealed`, `configuration`.

## UI

- `ui/js/`: ES modules without a bundler, served as each product's `frontendDist`; `just ui` type-checks and tests them with Deno (`ui/tests/`).
- `ipc.js` alone holds the Tauri bridge; `app.js`, `conversation.js`, `projector.js`, `folders.js`, `change-report.js`, `sign-in.js`, `live.js`, `live-frame.js`, `accounts.js`, `splash.js`, `welcome.js`, `pickers.js` and `model-menu.js` are the screens and pieces; `chat-document.js`, `card-renderer.js`, `prose.js`, `math.js`, `code-highlight.js` and `ral-highlight.js` render the transcript; `ui/vendor/` holds the vendored libraries.

## Rules

- [[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]], [[invariants/a-folder-account-is-whole-or-unavailable|a-folder-account-is-whole-or-unavailable]], [[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]], [[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]].
- [[invariants/no-webview-leaves-the-app-origin|no-webview-leaves-the-app-origin]], [[invariants/no-live-page-is-served-unsealed|no-live-page-is-served-unsealed]].
- [[invariants/a-root-is-rebound-only-under-the-hold|a-root-is-rebound-only-under-the-hold]] for the hold a change runs under.

## See also

[[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]], [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]], [[design/window|window]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]], [[design/live-page-egress|live-page-egress]].
