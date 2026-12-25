---
generated_at_commit: 1077f1371
generated_at_date: 2026-12-25
covers_paths: [ral/src/main.rs, ral/src/bridge.rs, ral/src/login.rs, core/src/host/login_env.rs, core/src/role.rs, core/src/invocation.rs, ral/src/startup.rs, ral/src/cli.rs, ral/src/batch.rs, ral/src/engine.rs, ral/src/protocol/boot.rs, ral/src/platform.rs, ral/build.rs]
---

# Map: repl / startup

**`startup.rs` classifies the process, `cli.rs` makes a `Mode`, `main.rs` dispatches it, and `batch.rs` runs scripts through the [[design/engine-protocol|engine protocol]] against an engine booted from a definition in `engine.rs`.**

- `main.rs` — `refuse_setuid`, then the POSIX bridge, then `startup::identify`; the `Mode` it returns is run as the REPL (`repl::run_interactive`) or as a batch (`batch::run_file`, `run_stdin`, `run_source`). A login interactive shell adopts the POSIX profile environment first, before any thread exists.
- `bridge.rs` — `ral` invoked as `ral-sh` (`docs/SPEC.md` §26), consulted before argv is read as text.
  - `decide` is pure, over the arguments after argv[0]: any short cluster containing `c`, or any argument that is neither a short cluster nor `--login`, goes to `/bin/sh`; otherwise a cluster containing `l` or `i`, `--login`, or no arguments with stdin and stdout both terminals goes to ral, and anything else to `/bin/sh`. So `-l script.sh` reaches `/bin/sh` and `-l` alone reaches ral.
  - `/bin/sh` is a literal path, resolved through no environment; argv is forwarded as `OsString` untouched; a leading dash on argv[0] becomes `-sh`. The ral branch does not exec: the process continues as `ral`. The one exec is the silent site `Silent::RespawnPosixSh`.
- `startup.rs` — `identify` serves a hidden role if argv names one, else reads argv as text (a non-UTF-8 argument is refused with status 125) and answers `Invocation::Session(Mode)` or `Invocation::Exit(code)`. The roles it serves boot `engine::ENGINE_DEFINITIONS`.
- `engine.rs` — `ENGINE_DEFINITIONS` holds the two `EngineDefinition`s, `repl` and `batch`. The batch surface is core plus `watch` and `surface`; the REPL surface adds the `_ed-*` builtins. `boot_repl` seats the interactive session and `boot_batch` decodes `BatchConfig` for the script's arguments; each registers the `boot` session hook and returns no ceiling layer, and `boot_repl` also registers the `external-editor` hook. `_ral-boot` and `_external-editor` are hook-only natives, in neither surface. Both definitions refuse a child engine's grant (`no_child_engines`). The rest of the engine half is mapped with what it serves ([[map/repl/loop|loop]], [[map/repl/plugins|plugins]], [[map/repl/frontend|frontend]]).
- `cli.rs` — `Mode::from_argv` is the one entry through clap: `Interactive(InteractiveOpts)`, `Script`, or `Command`. Login is a flag on `InteractiveOpts`, so `-l -c …` and `-l script` still resolve to `Command` and `Script`. `reads_stdin_as_script` orders `-s`, then `-i`, then whether stdin is a terminal, which core's one probe (`stdin_is_terminal`, a console-handle check on Windows) answers; `adopts_login_env` needs login, no `--norc`, and a REPL. `--norc` also skips the rc and `plugins.ral`.
- `batch.rs` — `run_source` is the one place line endings are normalised. It boots an `IdentityTransport` from the `batch` definition (`repl` under `-i --check`, so the check sees the `_ed-*` builtins; `-i` does nothing else to a script), dispatches the boot hook, then dispatches the script as `Program::Source` (`--check`: `Program::Check`; `--audit`: with a trail). Both dispatches use the mute `&mut ()` host. The terminal is `Leased` only if the process started in the foreground. The exit status is `Report::code`.
- `protocol/boot.rs` — the definition tags `REPL` and `BATCH`, `BatchConfig` (`FreshSession.host_config` for batch), `Boot` (the front-end's request: `no_rc`, `recursion_limit`, `capabilities`) and `BootAnswer` (`Settled(RcSettings)` or `CapabilitiesRefused`). `Boot::profiles` anchors each `--capabilities` profile at the invocation cwd; `Boot::program` is the `Program::Hook` dispatch; `settle` maps the report to settings or an exit status. The native that answers is in [[map/repl/loop|loop]].
- `platform.rs` — `probe_terminal`, `local_attach` (an in-process engine's `Attach` at this process's cwd), `load_exit_hints`.
- `login.rs`, `core/src/host/login_env.rs` — `adopt_posix_profile` sets and unsets the variables `/bin/sh -l` changes, ignoring `SHLVL`, `PWD`, `OLDPWD` and `_`; failure warns and keeps the starting environment ([[decisions/261027_the-login-environment-is-the-posix-profiles|login environment]]).
- `build.rs` — stamps `RAL_VERSION` (`scripts/version_stamp.rs`, which exarch's build script shares) and writes the baked prelude that `crate::PRELUDE` loads ([[map/core/prelude|prelude]]).

## Pre-main dispatch

**One pure classifier names the hidden role a process was started for, and one dispatch serves it.** `ral_core::classify` (`core/src/role.rs`) reads only the first argument against `Role::ALL`; `ral_core::invocation::serve` (`core/src/invocation.rs`) serves the answer. `ral` calls it from `identify`, exarch from `serve_process`, and test binaries from a constructor, `serve_process_before_main` ([[map/exarch|exarch]]).

- `Warrant` (Unix) — `serve_warrant`, unpinned: the trampoline enters its confinement, runs the image and reports its ending ([[map/core/sandbox|sandbox]]).
- `EnvReport` (Unix) — writes the host environment on fd 3 and exits, unpinned.
- `PipelineAnchor` — holds a pipeline's process group open; spawns nothing, so unpinned.
- `Engine` (Unix), `GuestEngine` (Linux with seccomp) — `authority::sandbox::boot`, then `carrier::run_engine(ENGINE_DEFINITIONS)`; the guest engine first installs its jail domain and exits 125 if that is refused ([[internals/the-guest|the-guest]]).
- `BundledTool` — `authority::sandbox::pin`, then the tool runs in this child ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]]).
- `Shell` — `authority::sandbox::boot`, then `identify` reads argv with clap.

## See also

[[map/repl|repl]], [[map/repl/loop|loop]], [[map/core/engine-protocol|engine-protocol]], [[invariants/ral-is-one-executable|ral-is-one-executable]].
