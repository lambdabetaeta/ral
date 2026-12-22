# No loader variable reaches a confined child

**Under a restrictive grant, no dynamic-loader variable (`LD_PRELOAD`, `LD_AUDIT`, `LD_LIBRARY_PATH`, any `DYLD_*`) reaches a launched child, from the host environment or from a `within [env:]`.**

- A stack is restrictive when some layer's axis denotes less than everything; a layer that restricts nothing (`[]`, full verb lists) strips nothing.
- The overlay's loader variables are not set and the host's are unset in the child.
- Every other variable passes: the strip is by loader name, not by overlay.

## Why

A loader variable can make an admitted program load code the grant never admitted, and the loader reads it, not the program, so no exec rule sees it. On macOS it would also reach the re-exec trampoline before that enters Seatbelt.

## Where

- `EnvVars::for_child` (`core/src/environ.rs`) drops every name `is_loader_var` accepts (`LOADER_VARS`, `LOADER_PREFIX`) when `restricted`, which `Command::prepare` (`core/src/shell/exec/command.rs`) takes from `GrantStack::is_restrictive`.
- Tests: `a_restricted_child_receives_no_loader_variable_from_host_or_overlay` (`environ.rs`); `loader_overrides_never_reach_a_confined_child`, `within_overrides_never_reach_a_confined_child`, `a_withheld_verb_strips_loader_overrides` (`core/tests/integration/assurance/loader_env.rs`, the `DYLD_*` set on macOS and the `LD_*` set on Linux); the first covers the `LD_*` set in `ral/tests/integration/assurance/bundled.rs`, by each of those routes.

## See also

[[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]], [[design/exec|exec]], [[internals/linux-envelope|linux-envelope]].
