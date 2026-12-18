---
generated_at_commit: a31af0f9
generated_at_date: 2026-12-18
covers_paths: [exarch/src/lib.rs, exarch/src/main.rs, exarch/src/cli.rs, exarch/src/app.rs, exarch/src/app/, exarch/src/boot.rs, exarch/src/clock.rs, exarch/src/config.rs, exarch/src/failure.rs, exarch/src/failure/, exarch/src/latch.rs, exarch/src/signals.rs, exarch/src/site.rs, exarch/src/net_policy.rs, exarch/src/net_policy/, exarch/src/port.rs, exarch/src/port/, exarch/src/prompt.rs, exarch/src/prompt/, exarch/src/vm.rs, exarch/src/test_helper.rs, exarch/data/system.md, exarch/data/ral.md, exarch/data/context.md, exarch/data/tasks.md, exarch/data/surface.md, exarch/data/grant-legend.md, exarch/data/edit-hash.md, exarch/data/edit-replace.md, exarch/data/agents.md, exarch/data/spawned.md, exarch/data/reply.md, exarch/data/roles.md, exarch/data/skills/, exarch-gui/]
---

# Map: exarch

**exarch's entry point settles the model, composes policy, assembles the prompt and hands the founded host to one frontend; this page maps those files and the public `host`, `port` and `vm` boundary.** exarch embeds [[map/core|ral-core]] and ships as one executable ([[invariants/ral-is-one-executable|ral-is-one-executable]]); the argument is [[design/exarch-architecture|exarch-architecture]].

## Entry

- `main.rs` calls `exit_if_re_exec_child`, then `lib.rs::run`, then `ral_core::authority::sandbox::teardown_session`. Which role a re-exec child serves is [[map/repl/startup|startup]]'s; `INSTALLERS` is exarch's recipe table and `pre_main_ctor!` the test form of the dispatch.
- `lib.rs::run` is the session path, lifted out of `main` so tests link the whole crate: parse `cli::Cli`; run a subcommand and return; else settle the provider (`prepare_provider`, [[map/exarch/provider|provider]]), compose policy (`policy::for_invocation`, [[map/exarch/policy|policy]]), assemble the prompt, `Host::found` (or `Host::resume`), hand the host to one frontend, then `Host::end` joins the fleet. `run_vm` is the `--vm` variant over `vm::Guest`.
- `cli.rs`: `Cli` and the subcommands `login`, `logout`, `accounts` and `export`. `--vm` conflicts with `--resume`, `--chat`, `--extend` and `--restrict`.
- The frontend is the inline TUI or the headless runner, chosen by `--headless` or by `--prompt` ([[map/exarch/tui|tui]], [[map/exarch/frontend|frontend]]).

## Boundary

**Other crates reach agents through `host` and `port` only.** The boundary is [[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]'s.

- `host.rs` (mapped on [[map/exarch/agent|agent]]): `Host`, launch and admission types, `Host::rebind_engine`.
- `port.rs`: `Port`, published `AgentRow`s, command and signal types; operations address an `AgentId`. A retained port keeps registry and usage, not the launch or engine factory.
- `vm.rs` (feature `vm`, absent from static musl guest builds): the VM harness for `exarch --vm` and both desktop products: `boot_media`, `available`, `Folder`, `room_for`, `opening_folders` and `Guest`; `MachineFactory` and `GuestReaper`, the guest's engine location, sharing the machine behind one lock and reading each engine's serial prologue ([[design/guest-machine|guest-machine]], [[map/vm|vm]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]).
- Public launch support is `app`, `card`, `clock`, `config`, `failure`, `net_policy`, `policy`, `prompt`, `provider`, `record`, `vm` and `wallet`; the rest of the crate is crate-private.
- `exarch-gui/`: the companion desktop product over [[map/desktop|desktop]], using `policy::for_workspace` and `prompt::{assemble_guest, assemble_workspace}`.

## Modules and layers

The graph is a DAG ([[invariants/exarch-is-a-dag|exarch-is-a-dag]]). `failure` is a leaf module (importing no other `crate::*` module; [[invariants/core-names-no-host|core-names-no-host]]). Its layering, lowest first (`LAYERED` in `lint/tests/arch/exarch_layering.rs`): `provider` < `record` < `bus` < `schedule` < `agent`, with `shell_eval` below `agent`; `agent` and `bus` below `port`; `agent` and `port` below `host`, `tui` and `headless`; `host` and `port` below `vm`; `host` below `tui` and `headless`. Only `lib` depends on `vm`.

- Layered, mapped elsewhere: `provider`, `wallet` ([[map/exarch/provider|provider]]); `record`, `bus`, `headless` ([[map/exarch/frontend|frontend]]); `agent`, `schedule`, `host` ([[map/exarch/agent|agent]]); `shell_eval` ([[map/exarch/shell-eval|shell-eval]], [[map/exarch/builtins|builtins]]); `tui` ([[map/exarch/tui|tui]]).
- Not layered: `policy` ([[map/exarch/policy|policy]]); `card` ([[map/exarch/cards|cards]]); `enquiry`, `skill`, `library` ([[map/exarch/builtins|builtins]]).
- `failure.rs`, `failure/` (`agent`, `context`, `credential`, `edit`, `engine`, `policy`, `provider`, `record`, `recording`, `response`, `schedule`, `skill`): exarch's own `ExarchFailure` and `DecodeRefusal` implementing `ral_core::fact::HostCause` (`HOST = "exarch"`); only the six `record.jsonl` persistence families (`HelperFailure`, `ProviderRefusalCause`, `RecordingFailure`, `RetryableProviderCause`, `ServiceFailure`, `CredentialFailure` and their leaves) implement `Datum`, while all other failure enums are plain Rust; `response.rs` unwraps OpenRouter JSON errors. `failure/engine.rs` holds `LocationError` and `ReapRefusal`, why a location could not make or certifiably reap an engine.
- `app.rs`, `app/slug.rs`: `App` is the product identity (`EXARCH`, `SYNOD`, over `APPS`, so a grant can carve out every product's credential directories). `App::xdg_dir` spells `$XDG_<kind>_HOME/<app>/` as a name, for consumers that take a name: a credential deny, a skill root, the `AGENTS.md` chain. `App::own` is the same directory held as an `OwnDir`, which everything that writes goes through. `App::project` keys per-project state by `slug::project_slug` of the launch cwd, and `App::new_run` makes the per-run log directory. `RunLock`, `resume_candidates` and the time helpers are here. See [[design/exarch-config-dir|exarch-config-dir]], [[decisions/261022_own-files|own-files]], [[invariants/an-xdg-directory-has-one-resolver|an-xdg-directory-has-one-resolver]].
- `app.rs` `Scratch`: the per-session disposable directory under `$XDG_CACHE_HOME/<app>/scratch/`, named to the agent as `EXARCH_SCRATCH`. `TOOL_HOMES` redirects tool caches into it, one table spelled for a host by `scratch_env` and for a guest by `guest_scratch_env`. `Scratch::new` reaps scratches whose lock no live session holds, and `Scratch::spelling` is what the grant's `scratch` place anchors to.
- `boot.rs`: `engine_runtime` (core's `boot_runtime` with exarch's host surface, run by every engine) and `engine_recipe` (the installer's recipe: it returns the decoded ceiling layer, if any, for the engine to install, then installs the agent library, `seed_no_color`, the exit hints, the recipe's environment overlay, which carries the scratch variables and raises `ExarchFailure::Engine` via `Reason::host` if `$EXARCH_SCRATCH` is absent, and `arm_session_ledgers`). `face_process_signals` is the once-per-process signal ceremony.
- `signals.rs`: the cancel chain over ral's handlers ([[internals/signals-and-gestures|signals-and-gestures]]).
- `config.rs`: `config.ral` loading, evaluated under a deny-all grant via `evaluate_closed` (preserving full `LoadError::plain()` compiler diagnostics on failure; [[invariants/config-ral-runs-without-authority|config-ral-runs-without-authority]]); `disk_warn_bytes`.
- `net_policy.rs` and `net_policy/default-policy.ral`: the guest's destination allowlist ([[design/egress|egress]]); `for_base` is offline under `confined`.
- `site.rs`: the crate's `Silent` typed-site enum ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]). `latch.rs`: `Latch`, a once-per-excursion rung counter. `clock.rs`: time as exarch words it. `test_helper.rs` (tests and `test-util`): `FakeFactory`, a wire location whose `Guest` spawns a real engine on a local socket, spawns one no reap certifies (`Lingers`), closes, or refuses, counting dials and reaps.

## Prompt

- `prompt.rs`: `assemble`, `assemble_workspace` and `assemble_guest` build the ordered `(heading, body)` sections that `render` walks; `prompt/assembly.rs` and `prompt/host.rs` build the parts. The per-agent builtin index, name and grant are placeholders (`BUILTIN_INDEX_PLACEHOLDER`, `NAME_PLACEHOLDER`, `GRANT_PLACEHOLDER`) resolved per agent by `BuiltinIndex::apply` (`agent/index.rs`) and `with_grant`; the printed grant is [[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]].
- The text is in `exarch/data/`: the persona `system.md`, the language reference `ral.md`, `edit-hash.md` or `edit-replace.md` (chosen by `--edit`), `tasks.md`, `context.md`, `grant-legend.md`, `surface.md`, `agents.md`, `spawned.md`, `reply.md` and `roles.md`, plus `skills/`. `ral.md` is the prompt's ral reference; `context.md` is the eviction discipline ([[design/context|context]]).
- The `Workspace` section collects `AGENTS.md` files and adds text, never authority ([[design/agents-md-injection|agents-md-injection]]).
