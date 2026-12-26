---
generated_at_commit: 044fc1dd4
generated_at_date: 2026-12-26
covers_paths: [desktop/]
---

# Map: desktop

**`desktop` is the GUI shell both `synod` and `exarch-gui` run: a product value over five layers — folder, wire, assistant, seam, window — plus `desktop/ui/`; this page names their files and entry symbols.** A product is a `&'static Product` of plain data and function pointers; the shell runs one assistant, in a machine or on the host, over the folders a person shares. Products are mapped on [[map/synod|synod]] and [[map/exarch|exarch]].

The layers depend downward only: folder < wire < assistant < seam < window. `site.rs` holds the layers' typed I/O sites; `test_fixture.rs` holds the `OFFICE` and `WORKSPACE` products tests run.

## Product

- `lib.rs` exports `Product`, `House`, `RuntimeMode`, `Runtimes`, `Shared` (of `exarch::vm`), `StartOptions`, `admit_documents`, and `run` (or `run_unavailable` where no window builds: macOS, Windows, and glibc Linux under `--features linux-gui`).
- `product.rs`: `Product` (switches `live_pages`, `mid_session_model_switch`; `profiles`, `logins`, `runtimes`, three function pointers `vm_ceiling`, `net_policy`, `vm_prompt`, and its `House`, from `assistant/ground.rs`); `Product::normalize_options` gives every function options whose runtime and profile the product grants.

## Folder

- `folder/grant.rs`: `admit_documents`, which Synod's house admits by: `exarch::vm::Folder::admit`, and besides it refuses home, what holds it, and settings trees.

## Wire

- `wire.rs`: every `#[derive(TS)]` type, exported to `desktop/ui/js/bindings/`; `ConversationUpdate::Events`, `DesktopEvent`, `Withdrawal::of`, `FolderOutcome::of`, `TenureDto`, `tenures`, `RequestId`.

## Assistant

- `assistant/accounts.rs`: `wallet`, exarch's `Wallet` prepared once before any thread; `menu.rs`: cached model listings.
- `assistant/attend.rs`: `converse`, both sides of one conversation to its joined end, each a thread. `attend/words.rs` is all that crosses between them: `Ask`, `Done`, `Begun`, `Heard`, `End`.
  - `attend/page.rs`, the page's side: `Page` holds the window on the run ([[design/window|window]]), the picture and what waits; it never blocks on work.
  - `attend/host.rs`, the host's side: begins the run, holds it open to the window, and ends it.
- `assistant/conversation.rs`: `Conversation::begin` and `start_vm` open a fresh run ([[map/exarch|exarch]]); `Runtime` holds the guest with its `RunLock` or the `Host`, and `Runtime::end` orders shutdown. A conversation may begin with no folder: the assistant then has its scratch alone (in a VM, an empty `/work`), and its run is filed under the relative name `NO_FOLDER`, which is no folder's project. `remembered` reads the model last chosen there, for a draft.
- `assistant/ground.rs`: `House` is what a program decides of its folders: `admit`, which may be shared, and `host_workspace` and `host_prompt`, the grants and the prompt over them on this computer. `Shares`, over a `Place`, holds the tenures and implements exarch's `Ground`; `Unmade` is why a change was not made.
- `assistant/ground/brief.rs`: `brief`, what the agent is told of the folders.
- `assistant/stop.rs`: `Stop`, a conversation's stop switch.

How a change flows through these is [[internals/a-folder-change|a-folder-change]].

## Seam

- `seam/narration.rs`: `Picture` draws a window's news as batches of `DesktopEvent`s. **It alone decides what the page is silent about**: the root's records are told, of any other agent only what it changed, surfaced and spent and that it works.
- `seam/ipc.rs`: the `desktop:*` event names (`CONVERSATION_EVENT`, `MODELS_REFRESHED`, `SIGN_IN_STEP`, `SIGN_IN_DONE`).

## Window

- `window/app.rs`: `run`, `open_main_window`, `navigation_guard`, `is_own_page`, `is_live_frame`, `is_dev_server`; registers every command and the single close.
- `window/state.rs`: `Running`, `Owner`, `Handle` and `Accounts`; a `Handle` leads to the page's side of its conversation.
- `window/conversation.rs`: the commands (`bootstrap`, `start_conversation`, `send_message`, `change_folder`, `rewind`, `stop_job`, ...), each of which puts one `Ask` there, and `Emitter`, which publishes only while its generation owns the slot, words that come back excepted.
- `window/links.rs`: `open_url`, `link_to_follow`.
- `window/accounts.rs`: key, endpoint and sign-in commands; `window/highlight.rs`: ral highlighting in UTF-16 offsets.
- `window/live.rs`: the `ral-live` scheme (`serve`, `route`, `may_serve_shell`, `POLICY`); `window/seal.rs`: macOS only, `Sealed`, `configuration`.

## UI

- `ui/js/`: ES modules without a bundler, served as each product's `frontendDist`; `just ui` type-checks and tests them with Deno (`ui/tests/`).
- `ipc.js` alone holds the Tauri bridge; `app.js`, `conversation.js`, `projector.js`, `folders.js`, `sign-in.js`, `live.js`, `live-frame.js`, `accounts.js`, `splash.js`, `welcome.js`, `pickers.js` and `model-menu.js` are the screens and pieces; `chat-document.js`, `card-renderer.js`, `prose.js`, `math.js`, `code-highlight.js` and `ral-highlight.js` render the transcript; `ui/vendor/` holds the vendored libraries.

## Rules

- [[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]], [[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]], [[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]], [[invariants/what-was-asked-back-is-never-shared-again|what-was-asked-back-is-never-shared-again]].
- [[invariants/no-webview-leaves-the-app-origin|no-webview-leaves-the-app-origin]], [[invariants/no-live-page-is-served-unsealed|no-live-page-is-served-unsealed]].
- [[invariants/folders-change-only-while-nobody-else-works|folders-change-only-while-nobody-else-works]] for when a change is made.

## See also

[[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]], [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]], [[design/window|window]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]], [[design/live-page-egress|live-page-egress]].
