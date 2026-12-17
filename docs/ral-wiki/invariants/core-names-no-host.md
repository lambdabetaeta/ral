# Core names no host builtin, environment variable, or host failure taxonomy

**Production code in `ral-core` names no host builtin and no `$EXARCH_` variable, and downstream host failures live in their own crates behind `HostCause`.**

## Why

- `ral-core` is the language engine shared by every host (`ral`, `exarch`, and any future embedder); host-specific builtin names, error enums, third-party provider faults, and host environment variables belong to the host crate that defines them.
- Downstream failures cross into core through `HostCause` (`HostFailure { host, message, advice }`), computed once at `HostFailure::of` with no `Datum` supertrait, keeping `ral::protocol::failure` and `exarch::failure` out of core.
- Situational advice for host builtins is attached at the host's own call site via `Error::with_hint` or `HostCause::advice`, never matched by builtin name inside core.

## Where

- `HostCause` and `HostFailure` (`core/src/fact/error/host.rs`); `ral::protocol::failure::RalFailure` (`ral/src/protocol/failure.rs`); `exarch::failure::{ExarchFailure, DecodeRefusal}` (`exarch/src/failure.rs` and `exarch/src/failure/`).
- Pinned by `ral_core_names_no_host_builtin` in `lint/tests/arch/seams.rs`: walks production ASTs of `ral` and `exarch` to extract every name passed to `BuiltinEntry::{new, boundary, base_frame}` (literals, `Cow` wrappers, and local `const` chains), verifies sentinels (`exarch-agents`, `exarch-pins`, `exarch-transcript`, `view-text`, `_ed-state`, `_external-editor`, `_ral-boot`), and fails if any production string literal in `core/src` equals a host builtin name or contains `$EXARCH_`.
- Extractor and scanner unit tests: `host_builtin_extractor_resolves_literals_cow_and_consts` and `core_literal_scan_catches_builtins_and_exarch_vars_ignoring_docs_and_tests` (`lint/tests/arch/seams.rs`).

## See also

[[decisions/261105_the-error-record|the-error-record]], [[invariants/core-is-layered|core-is-layered]], [[invariants/ral-is-a-dag|ral-is-a-dag]], [[invariants/exarch-is-a-dag|exarch-is-a-dag]], [[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]].
