---
generated_at_commit: 044fc1dd4
generated_at_date: 2026-12-26
covers_paths: [exarch/src/lib.rs, exarch/src/runs.rs, exarch/src/runs/, exarch/src/main.rs, exarch/src/cli.rs, exarch/src/app.rs, exarch/src/app/, exarch/src/boot.rs, exarch/src/clock.rs, exarch/src/config.rs, exarch/src/crash.rs, exarch/src/crash/, exarch/src/failure.rs, exarch/src/failure/, exarch/src/file_lock.rs, exarch/src/latch.rs, exarch/src/signals.rs, exarch/src/site.rs, exarch/src/net_policy.rs, exarch/src/net_policy/, exarch/src/place.rs, exarch/src/place/, exarch/src/port.rs, exarch/src/port/, exarch/src/prompt.rs, exarch/src/prompt/, exarch/src/vm.rs, exarch/src/test_helper.rs, exarch/src/window.rs, exarch/src/window/, exarch/data/system.md, exarch/data/ral.md, exarch/data/context.md, exarch/data/tasks.md, exarch/data/surface.md, exarch/data/grant-legend.md, exarch/data/edit-hash.md, exarch/data/edit-replace.md, exarch/data/agents.md, exarch/data/spawned.md, exarch/data/reply.md, exarch/data/roles.md, exarch/data/place.ral, exarch/data/skills/, exarch-gui/]
---

# Map: exarch

**exarch's entry point selects the frontend and model, composes policy and opens a run through `Host`; frontends reach its agents through the run.** exarch embeds [[map/core|ral-core]] and ships as one executable ([[invariants/ral-is-one-executable|ral-is-one-executable]]); the argument is [[design/exarch-architecture|exarch-architecture]].

## Entry

- `main.rs` calls `exit_if_re_exec_child`, then `lib.rs::run`, then `ral_core::authority::sandbox::teardown_session`. Which role a re-exec child serves is [[map/repl/startup|startup]]'s; `ENGINE_DEFINITIONS` registers exarch's engine definition and `pre_main_ctor!` the test form of the dispatch.
- `lib.rs`: `run` selects `Frontend` (`Headless`, `Terminal`, or `Served`, which has no window of its own); `launch` selects what `--resume` names, faces the signals and takes the accounts once, then routes to `run_local`, `run_at` or `run_vm`. `Launching` is what the three share: `first` begins a new exarchate, in a terminal by the window before it; `host` begins or resumes one whose engines are here or at a place; `config` and `attend` connect provider, policy and frontend ([[map/exarch/provider|provider]], [[map/exarch/policy|policy]], [[map/exarch/tui|tui]], [[map/exarch/frontend|frontend]]). What he takes up in that window (`Taken`) comes back to `launch`, which enters again with it and without the launch's `ModelFlags`, or shows the window on it (`watch`, as `attach` does).
- `runs.rs`: the exarchates of a project's folder, for the terminal and the apps alike. `list` gives an `Entry` for each, reading no further than its first words; `claim` locks, scans and admits one, writing nothing, and `select` finds the one that `--resume` means; `Resume::runnable` asks whether its accounts are there ([[internals/resume|resume]]).
- `cli.rs`: `Cli`, `Launch` (the flags of every run, which `start` takes too), `ModelFlags` in it (what the agents run on), `Cli::is_headless`, `load_seed` and `Command`; `--resume` and `--continue` select recovery and explicit continuation ([[internals/resume|resume]]).

## Boundary

**Other crates reach agents through `host` and `port` only; the TUI reaches them through `window`.** The boundary is [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]'s.

- `host.rs`: `Host` and launch types on [[map/exarch/agent|agent]].
- `port.rs`, private to the crate: `Port::{act, reach, record, model, end_run, certify, usage}` and the feed re-exports. `act` is the one way to act on an agent.
- `vm.rs` (feature `vm`): the VM harness for the CLI and [[map/desktop|desktop]]: `boot_media`, `boot` (opens the app's network audit ledger and boots), `root_engine`, `Folder`, `Tenure`, `Shared` and `shared_of`, `room_for`, `opening_folders`, `Mounts` (a machine as its folders are changed), `Guest::{start, end}`, `MachineFactory` and `GuestReaper` ([[map/vm|vm]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]).
- `exarch-gui/`: the companion desktop product over [[map/desktop|desktop]], using `policy::for_workspace` and `prompt::{assemble_guest, assemble_workspace}`.

## Modules and layers

The module order is in `LAYERED` (`lint/tests/arch/exarch_layering.rs`); see [[invariants/exarch-is-a-dag|exarch-is-a-dag]].

- Layered, mapped elsewhere: `provider`, `wallet` ([[map/exarch/provider|provider]]); `record`, `bus`, `headless` ([[map/exarch/frontend|frontend]]); `agent`, `schedule`, `host` ([[map/exarch/agent|agent]]); `shell_eval` ([[map/exarch/shell-eval|shell-eval]], [[map/exarch/builtins|builtins]]); `tui` ([[map/exarch/tui|tui]]); `window`, above `port`, `record` and `provider` and below `tui`.
- Not layered: `policy` ([[map/exarch/policy|policy]]); `card` ([[map/exarch/cards|cards]]); `enquiry`, `skill`, `library` ([[map/exarch/builtins|builtins]]).
- `failure.rs` and `failure/`: `ExarchFailure` and `DecodeRefusal` (`ral_core::fact::HostCause`); `agent.rs` defines durable `Status<V>`, `Cause` and report `notice`; `record.rs` and `recording.rs` name record and writer failures; `engine.rs` defines `LocationError` and `ReapRefusal`.
- `app.rs`: `App::{xdg_dir, own, project, windows, new_run}`, `run_name`, `parse_run_name`, `resume_candidates`, `ManagedRun::named`, `Unbegun` (a new run's folder, which goes if no log is begun in it; `sweep_unbegun` clears those of launches that were killed), `RunLock` and `RECORD` (`record.jsonl`); `app/slug.rs` supplies `project_slug` ([[design/exarch-config-dir|exarch-config-dir]], [[decisions/261022_own-files|own-files]]).
- `place.rs`: `Place`, `LIVENESS`, and `serve` behind the hidden `exarch place`. `place/link.rs` is the agent's end (`launch`, through `dialler`; `retire` before a resume; `Route`, `Dialler` a `Factory`, `FarReaper` a `Reaper`, `Link` one process, `judge`; on Windows `place/nowhere.rs` has a `Link` that cannot be made), `place/keeper.rs` the far end on Linux (`run`, `end`, `engine`), `place/words.rs` the first line between them ([[design/places|places]]).
- `file_lock.rs`: `FileLock`, the exclusive lock on a file under `RunLock`, the scratch locks, the OAuth store's lease and the prompt history. Its drop unlocks explicitly: a child forked anywhere in the process shares the open file until its `execve`, and a close alone would leave it the lock.
- `app/scratch.rs`: `Scratch::{found, resumed}` hold the `RunLock` and manage the run's `EXARCH_SCRATCH` directory; `TOOL_HOMES`, `scratch_env` and, at a place, `Scratch::far_env` supply its environment. `Ground` is what a place keeps of one run: the scratch that its engines share, and their marks. `Scratch::spelling` anchors the grant's `scratch` place.
- `boot.rs`: `engine_runtime` builds the host surface; `boot_engine` resolves any host-authored ceiling and installs the agent library, exit hints and session ledgers. `face_process_signals` installs signal handling.
- `signals.rs`: `stop` is a scope that they cancel while no run hears them; `face` forwards ral's ambient stops and shutdown to the run's roots ([[internals/signals-and-gestures|signals-and-gestures]]).
- `crash.rs`: `Point`, `hit` and `certified`, which exist in every build and do nothing in production; `crash/harness.rs` (tests and `test-util`) gives them the crash rendezvous and the certification witness.
- `config.rs`: `config.ral` loading, evaluated under a deny-all grant via `evaluate_closed` (a failure is told by `LoadError::unquoted`: placed, never quoting the file; [[invariants/config-ral-runs-without-authority|config-ral-runs-without-authority]]); `disk_warn_bytes`.
- `net_policy.rs` and `net_policy/default-policy.ral`: the guest's destination allowlist ([[design/egress|egress]]); `for_profile` is offline under `confined`.
- `site.rs`: the crate's `Silent` typed-site enum ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]). `latch.rs`: `Latch`, a once-per-excursion rung counter. `clock.rs`: time as exarch words it. `test_helper.rs` (tests and `test-util`): `FakeFactory`, a factory across a wire whose dials are each answered by a `Guest`, which spawns a real engine on a local socket, spawns one no reap certifies (`Lingers`) or one behind a link that a test can freeze (`Freezes`), closes, or refuses, counting dials and reaps.

## Windows

A window is a fold of the run's log and a sender of acts, over a stream of bytes ([[design/window|window]]); the TUI is one.

- `window.rs`: `Window` (`open`, `wait`, `within`, the acts), its `News`, `Now` with the `Unfinished` text, `Dial` and `transcript`; `over`, a window on a `Host` of this process, whose reader tells of news by a call. An agent's slices wait until its birth is certified; a session closed before the greeting is not shown.
- `window/seen.rs`: `Seen`, the ledger folded from the lines, and what it does not keep. `window/send.rs`: `Acts` numbers and settles acts, and gives words back once the line that took them is certified; it reads them off the ledger as it was before that line.
- `window/words.rs`: `Up`, `Down` and `SHAPE`, the one number for the log's lines and these words; `window/words/shape-N.jsonl`, `N` being `SHAPE`, holds one of each kind, and its test fails when a shape changes without the number.
- `window/present.rs`: `Presents`, what no line says of each agent, as a state: its unfinished text, what it is doing, whether it is gone and what went wrong in that.
- `window/serve.rs`: `Hub` follows the host's feed and serves each stream: who is gone, then in rounds the lines read from the file, refusals, how far the log is certified, and what changed of the presents, `Over` last. The thread that follows the feed certifies the last line once every root is gone, and then the run is over. Its lock is never held across a read or a write, so a window that does not read holds up nobody. `Hub::host` serves over `std::io::pipe` while its body runs, and within it `Hub::open_to` whoever comes to the socket; it then ends the run and waits a moment for the windows to hear of it. The threads of a window from elsewhere are never joined, since it may never read.
- `window/socket.rs`: `Socket`, bound under the run's lock, `reach`, `survey`, and `Half`, one direction of a stream, whose end is the end of both; the socket types are `std`'s on Unix and `uds_windows`' on Windows. `window/attach.rs`: `Machine`, here or a place, dials a run and lists those that live; `window` is the hidden `exarch window`, which carries a window's bytes to a socket, or lists the greetings. `window/start.rs` (Unix): `start` runs the hidden `exarch serve` in a session of its own and passes on the one line it says when it is `ready`.

## Prompt

- `prompt.rs`: `assemble`, `assemble_workspace`, `assemble_guest` and `assemble_far` build the ordered `(heading, body)` sections that `render` walks; `prompt/assembly.rs` and `prompt/host.rs` build the parts. `prompt/place.rs`'s `furnish`, for a template that has its placeholder, has a place's first engine read its Host, Workspace and Skills sections with `data/place.ral`. The per-agent builtin index, name and grant are placeholders (`BUILTIN_INDEX_PLACEHOLDER`, `NAME_PLACEHOLDER`, `GRANT_PLACEHOLDER`) resolved per agent by `BuiltinIndex::apply` (`agent/index.rs`) and `with_grant`, which reads the grant probe's platform flags; the printed grant is [[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]].
- The text is in `exarch/data/`: the persona `system.md`, the language reference `ral.md`, `edit-hash.md` or `edit-replace.md` (chosen by `--edit`), `tasks.md`, `context.md`, `grant-legend.md`, `surface.md`, `agents.md`, `spawned.md`, `reply.md` and `roles.md`, plus `skills/`. `ral.md` is the prompt's ral reference; `context.md` teaches gists ([[design/context|context]]).
- The `Workspace` section collects `AGENTS.md` files and adds text, never authority ([[design/agents-md-injection|agents-md-injection]]).
