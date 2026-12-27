# A shell never writes its process's cwd or environment

**No shell changes its process's working directory or environment: `cd` and `within [dir:]` move the shell's own cwd, `within [env:]` binds its own variables, and `PWD` and `OLDPWD` can be bound by no overlay.**

## Why

The process cwd and environment are global to every thread, so a write by one shell would race every other and leak out of its scope. Each shell owns its cwd as one cell and its variables as an overlay over the host environment; a child is launched with both stated explicitly. `PWD` is the cell and ral keeps no previous directory, so neither name may be bound ([[decisions/260925_within-dir-is-local-state|within-dir-is-local-state]], [[design/scoping|scoping]]).

## Where

- `clippy.toml` bans `std::env::current_dir` and `set_current_dir`, and every `std::env` reader; the exempt calls are typed sites.
- `EnvVars` refuses `Reserved::{Pwd, Oldpwd}` on insert and on decoding (`Datum for EnvVars`), and a lookup of either reads as unbound (`core/src/environ.rs`; `no_overlay_holds_a_reserved_name`, `a_reserved_name_reads_as_unbound_whatever_the_host_binds`).
- Process-level writes happen only before any shell evaluates, in single-threaded setup: `adopt_posix_profile` (`ral/src/login.rs`), `restore_process_cwd` at engine attach, which writes the directory alone (`core/src/carrier/socket/serve.rs`), and the provider-key scrub in exarch (`exarch/src/provider/credential.rs`). `set_var` is `unsafe` and unbanned: those sites are reviewed.

## See also

[[design/exec|exec]], [[invariants/no-loader-variable-reaches-a-confined-child|no loader variable reaches a confined child]], [[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a banned call is exempt only at a typed site]]
