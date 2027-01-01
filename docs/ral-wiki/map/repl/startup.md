---
generated_at_commit: bcb49aa32
generated_at_date: 2027-01-01
covers_paths: [ral/src/main.rs, ral/src/bridge.rs, ral/src/login.rs, core/src/host/login_env.rs, core/src/role.rs, core/src/invocation.rs, ral/src/startup.rs, ral/src/cli.rs, ral/src/batch.rs, ral/src/engine.rs, ral/src/protocol/boot.rs, ral/src/platform.rs, ral/build.rs]
---

# Map: repl / startup

**`main.rs` is the order of a start: `startup.rs` ends a process that is no shell, `cli.rs` makes a `Mode` of argv, and `batch.rs` or `repl.rs` runs it through the [[design/engine-protocol|engine protocol]] against an engine booted from a definition in `engine.rs`.**

- `main.rs` — `run` is the order: `refuse_setuid`, `serve_if_no_shell`, `Mode::from_argv`, the POSIX profile environment for a login REPL (before any thread exists), then `repl::run` or `batch::run`. Each step that may end the process answers `Result<_, ExitCode>`, `Err` being the status of one that ended before it had a session.
- `bridge.rs` — `ral` invoked as `ral-sh`, served by `serve_if_no_shell` before argv is read as text. `decide` is the table of `docs/SPEC.md` §26, pure over the arguments after argv[0] and whether stdin and stdout are terminals. The one exec, of `/bin/sh` by that literal path, is the silent site `Silent::RespawnPosixSh`.
- `startup.rs` — `refuse_setuid`; `serve_if_no_shell`, which serves the bridge by its name or a hidden role by its first argument, the roles booting `engine::ENGINE_DEFINITIONS`; and `warn_unreadable_env`, for a `PATH` or `HOME` that is not UTF-8.
- `engine.rs` — `ENGINE_DEFINITIONS` holds the two `EngineDefinition`s, `repl` and `batch`. `batch_builtins` provides core plus `watch` and `surface`; `repl_builtins` adds the `_ed-*` builtins. `load_exit_hints` reads the user's or the bundled ones for both. `boot_repl` seats the interactive session; it and `boot_batch` each register the `boot` session hook and return no ceiling layer, and `boot_repl` also registers the `external-editor` hook. `_ral-boot` and `_external-editor` are hook-only natives, in neither set. Both definitions refuse a child engine's grant (`no_child_engines`). The rest of the engine half is mapped with what it serves ([[map/repl/loop|loop]], [[map/repl/plugins|plugins]], [[map/repl/frontend|frontend]]).
- `cli.rs` — `Mode::from_argv` is the one entry through clap, and refuses a non-UTF-8 argument with status 125. It answers `Interactive(InteractiveOpts)`, always a REPL, or `Batch(BatchOpts)`, whose `Script` is a `File`, `Code` (`-c`) or `Stdin`. A file or `-c` wins over all else, so `-l -c …` and `-l script` run their script; then `-s`, then `-i`, then whether stdin is a terminal, which core's one probe (`stdin_is_terminal`, a console-handle check on Windows) answers. `adopts_login_env` needs a REPL, login, and no `--norc`. `--norc` also skips the rc and `plugins.ral`.
- `batch.rs` — `run` reads the script, takes the signals over, boots the `batch` engine (`repl` under `-i --check`, so the check sees the `_ed-*` builtins; `-i` does nothing else to a script), dispatches the boot hook, then dispatches the script as `Program::Source` (`--check`: `Program::Check`; `--audit`: with a trail). `conclude` says the report on stderr, which `told` renders: its diagnostics, or the `--audit` envelope. Both dispatches use the mute `&mut ()` host. The terminal is `Leased` only if the process started in the foreground. The exit status is `Report::code`.
- `protocol/boot.rs` — the definition tags `REPL` and `BATCH`, `Boot` (the front-end's request: `args`, `no_rc`, `recursion_limit`, `capabilities`) and `BootAnswer` (`Settled(RcSettings)` or `CapabilitiesRefused`). `Boot::profiles` anchors each `--capabilities` profile at the invocation cwd; `Boot::program` is the `Program::Hook` dispatch; `settle` maps the report to settings or an exit status. The native that answers is in [[map/repl/loop|loop]].
- `platform.rs` — `probe_terminal`; `boot_engine`, which boots a definition in this process at its own cwd, for both front-ends; `own_failure`, which says why ral itself could not carry a session through, and is its status.
- `login.rs`, `core/src/host/login_env.rs` — `changes` is what `/bin/sh -l` changes in the environment, less that shell's own bookkeeping and any name std refuses; `adopt_posix_profile` sets and unsets it. A failure warns and keeps the starting environment ([[decisions/261027_the-login-environment-is-the-posix-profiles|login environment]]).
- `build.rs` — stamps `RAL_VERSION` (`scripts/version_stamp.rs`, which exarch's build script shares) and writes the baked prelude that `crate::PRELUDE` loads ([[map/core/prelude|prelude]]).

## Pre-main dispatch

**One pure classifier names the hidden role a process was started for, and one dispatch serves it.** `ral_core::classify` (`core/src/role.rs`) reads only the first argument against `Role::ALL`; `ral_core::invocation::serve` (`core/src/invocation.rs`) serves the answer. `ral` calls it from `serve_if_no_shell`, exarch from `serve_process`, and test binaries from a constructor, `serve_process_before_main` ([[map/exarch|exarch]]).

- `Warrant` (Unix) — `serve_warrant`, unpinned: the trampoline enters its confinement, runs the image and reports its ending ([[map/core/sandbox|sandbox]]).
- `EnvReport` (Unix) — writes the host environment on fd 3 and exits, unpinned.
- `PipelineAnchor` — holds a pipeline's process group open; spawns nothing, so unpinned.
- `Engine` (Unix), `GuestEngine` (Linux with seccomp) — `authority::sandbox::pin`, then `carrier::run_engine(ENGINE_DEFINITIONS)`; the guest engine first installs its jail domain and exits 125 if that is refused ([[internals/the-guest|the-guest]]).
- `BundledTool` — `authority::sandbox::pin`, then the tool runs in this child.
- `Shell` — `authority::sandbox::pin`, then `Mode::from_argv` reads argv with clap.

## See also

[[map/repl|repl]], [[map/repl/loop|loop]], [[map/core/engine-protocol|engine-protocol]], [[invariants/ral-is-one-executable|ral-is-one-executable]].
