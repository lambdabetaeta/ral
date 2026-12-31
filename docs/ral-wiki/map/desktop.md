---
generated_at_commit: 15bf21b56
generated_at_date: 2026-12-30
covers_paths: [desktop/]
---

# Map: desktop

**`desktop` is the GUI shell both `synod` and `exarch-gui` run: a `DesktopApp` over the page, assistant and window modules, plus `desktop/ui/`.** Each app passes a `&'static DesktopApp` to `desktop::run`; the shell is a window on one exarchate, in a process of its own ([[design/window|window]]). Products are mapped on [[map/synod|synod]] and [[map/exarch|exarch]].

The layers depend downward only: page messages < assistant < page narration and IPC < window. `test_fixture.rs` holds the `WORKSPACE` product tests run.

## Desktop app

- `lib.rs` exports `DesktopApp` and `run` (or `run_unavailable` where no window builds: macOS, Windows, and glibc Linux under `--features linux-gui`).
- `desktop_app.rs`: `DesktopApp` holds a `Product` ([[map/exarch|exarch]]) and desktop settings: `live_pages`, `mid_session_model_switch`, `profiles`, `logins`. It also defines `RuntimeMode` and `StartOptions`.
- `bundle.just`: the build and bundle recipes of both apps, imported by each one's `mod.just`.

## Page messages

- `page/messages.rs`: every `#[derive(TS)]` type, exported to `desktop/ui/js/bindings/`; `ConversationUpdate`, whose `Blocks` and `Live` are all that is drawn, `PageBlock`, `Entry`, `Withdrawal::of`, `FolderOutcome::of`, `SharedFolderDto`, `SharedFolderId`, `shared_folders`, `FolderRequestId`, `ConversationRow`, `ElsewhereRow`.
- A pasted file's bytes are made to fit in Rust, off the window's thread. The page holds the `Picture` that comes of it and sends it back as it is, so nothing is decoded twice.

## Assistant

- `assistant/accounts.rs`: `list`; `menu.rs`: the page's model menu, of the cached listings or, by `menu_of`, of what an exarchate elsewhere answered.
- `assistant/starting.rs`: `begin`, the dialog's choices as the flags of `exarch::window::begin`.
- `assistant/attend.rs`: `Request`, `InboxMessage`, `Location`, `End` and `converse`, one conversation to its end on a thread of its own. `attend/driver.rs`: `ConversationDriver` holds what is `Starting`, `Drawing` or `OpenWindow`, the picture, what waits, and the `Location`, here or a place; it never blocks on work.

How a change flows through these is [[internals/a-folder-change|a-folder-change]].

## Page narration and IPC

- `page/page_view.rs`: `PageView` steps the fold that the terminal has, `exarch::record::Blocks`, and `news` says which places of it have changed ([[invariants/a-block-is-known-by-its-place|a-block-is-known-by-its-place]]). **It alone decides what the page is silent about**: the root's records are folded, of any other agent only what it changed, surfaced and spent. A slot says what is drawn where the kind of a block does not: a picture under its message, a file with a Save (only where the exarchate's folder is on this computer), an urgent failure, what a request cost. `live` is what no line says: the unfinished answer, the state, how many helpers work. The page reads a cost at the foot of the last dial since the prompt, or else beside the answer's copy button.
- `page/ipc.rs`: the `desktop:*` event names (`CONVERSATION_EVENT`, `MODELS_REFRESHED`, `SIGN_IN_STEP`, `SIGN_IN_DONE`).

## Window

- `window/app.rs`: `run`, which reads the accounts before any thread, `open_main_window`, `navigation_guard`, `is_own_page`, `is_live_frame`, `is_dev_server`; registers every command.
- `window/state.rs`: `CurrentConversation`, `Handle` and `Accounts`; a `Handle` leads to the thread of its conversation.
- `window/conversation.rs`: the commands (`bootstrap`, `send_message`, `change_folder`, `rewind`, `stop_job`, ...), each of which puts one `Request` there, and `Emitter`, which publishes only while its attempt has the slot, words that come back excepted. `converse` gives the slot to what `start_conversation` or `open_conversation` begins, and has the one before it left. `list_conversations`, `close_conversation`, `remove_conversation`, `save_file` (into the system's Downloads) and `keep_open` go to `exarch::exarchates`, `exarch::window` and the `AccountStore`, and need no conversation; `list_elsewhere` dials a place. `open_conversation` takes one here by its folder, or one at a place by its name there. `choose_folders` gives each folder's resolved path, so what is shown is what is shared.
- `window/links.rs`: `open_url`, `link_to_follow`.
- `window/accounts.rs`: key, endpoint and sign-in commands, each of which has the exarchate read the accounts anew (`tell`), and `list_accounts`, which tells what is known, and with `anew` reads the stores first, so that a vault that does not answer is told and holds up no sign-in; `window/highlight.rs`: ral source cut into coloured slices.
- `window/live.rs`: the `ral-live` scheme (`serve`, `route`, `may_serve_shell`, `POLICY`); `window/seal.rs`: macOS only, `NetworkSeal`, `configuration`.

## UI

- `ui/js/`: ES modules without a bundler, served as each product's `frontendDist`; `just ui` type-checks and tests them with Deno (`ui/tests/`, where `page.ts` stands in for the page and the shell).
- `ipc.js` alone holds the Tauri bridge; `app.js`, `conversation.js`, `conversations.js`, `pictures.js` (the strip of pictures in the box), `folders.js`, `sign-in.js`, `live.js`, `live-frame.js`, `accounts.js`, `splash.js`, `welcome.js`, `pickers.js` and `model-menu.js` are the screens and pieces; `chat-document.js` (the list of blocks, and the window's own words under them), `projector.js` (an element for each group of them), `card-renderer.js`, `prose.js`, `math.js`, `code-highlight.js` and `ral-highlight.js` render the transcript; `ui/vendor/` holds the vendored libraries.
- **An answer's own HTML is prose and nothing else.** `math.js` admits by a list the tags and attributes that Markdown needs (`PROSE`): none names an element, takes input, or has a class or a style. `$` (`dom.js`) knows the app's elements as they stood in `index.html`, so nothing drawn later can stand for one. Pictures from elsewhere are not fetched, by the page's own policy (`tauri.conf.json`).
- `conversations.js` draws the column beside every screen but the failed one: the app's conversations (open one, Close, Remove, "Keep open for"), read again on focus, once a minute and at any attempt's opening, job or end, only the latest answer drawn. Below it is a heading for each place, asked when it is opened (`askPlace`); `keyOf` names what lives there. `conversation.js` holds the one attempt in the window: a new draft or another row leaves the one before, which goes on by itself; only Close ends it.

## Rules

- [[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]], [[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]], [[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]], [[invariants/what-was-asked-back-is-never-shared-again|what-was-asked-back-is-never-shared-again]].
- [[invariants/no-webview-leaves-the-app-origin|no-webview-leaves-the-app-origin]], [[invariants/no-live-page-is-served-unsealed|no-live-page-is-served-unsealed]].
- [[invariants/folders-change-only-while-nobody-else-works|folders-change-only-while-nobody-else-works]] for when a change is made.

## See also

[[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]], [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[design/window|window]], [[design/live-page-egress|live-page-egress]].
