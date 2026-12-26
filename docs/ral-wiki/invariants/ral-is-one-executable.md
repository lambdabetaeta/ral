# ral is one executable

**ral ships as one executable and every re-exec is a multicall of it named by a `Role`; the host's `bwrap` and `/bin/sh` are the only external programs it relies on.**

- The lexer, elaborator, checker, evaluator, bundled coreutils and grep, and the sandbox projection are linked into the one binary. A re-exec runs `ral <flag>` for a `Role`: the login-environment reporter, the engine, the guest engine, the pipeline anchor, the warrant trampoline or a bundled tool. Every role ships; none exists for tests.
- Only `argv[1]` selects a role, and a role's own arguments are never read as one, so no script argument can select a supervisor role. A re-exec is launched from a `Role`, never from a string.
- The one by-name multicall is the POSIX bridge: `ral` invoked as `ral-sh`, because an `/etc/shells` entry takes no arguments. Its one reader of the name either replaces the process with `/bin/sh` or continues as ral.
- `bwrap` is the stated exception on Linux: confinement execs a `bwrap` of the host's, pinned at boot ([[invariants/the-envelope-binary-is-pinned-at-boot|the-envelope-binary-is-pinned-at-boot]]). `/bin/sh` is required only to adopt a login environment, and its absence degrades to a warning ([[decisions/261027_the-login-environment-is-the-posix-profiles|the login environment]]).

## Why

Linking the tools in gives one tool surface on every platform, chosen by ral's own resolution rather than by whatever `PATH` holds. A sibling helper would be a second artifact to ship, pin and trust; a role of the same image is the one the sandbox already pins.

## Where

- `Role` and `classify` in `core/src/role.rs`; `serve` in `core/src/invocation.rs`; the launch of a role in `authority::sandbox::reexec::launch`; the name multicall in `ral/src/bridge.rs`; `BWRAP` in `core/src/authority/sandbox/linux.rs`.
- Pinned by `flags_are_distinct_and_each_names_a_role` and `each_role_is_named_by_its_first_argument` in `core/src/role.rs`.

## See also

[[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]], [[map/repl/startup|startup]].
