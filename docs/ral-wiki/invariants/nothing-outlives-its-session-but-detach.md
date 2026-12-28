# Nothing outlives its session but detach

**The populated process domain of a script's command passes to its session unless a cause is in force, the session's end kills it, and only a top-level `detach` outlives a session.**

This holds where a command has a domain: the synod guest, where each command's processes live in a cgroup leaf under its engine's `session-<n>` directory.

- When the command's own process ends and no cause is in force, an empty domain is removed and a populated one is adopted by the session: ownership of the leaf moves, the processes do not. The command's status is unchanged; adoption is not a failure.
- An install is the exception: its remnants would be root's, so its domain is killed when it ends ([[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]).
- With a cause in force (a stop, a wall, a sibling's failure or a teardown's own kill) the domain is killed, every stage's included.
- When the engine ends, for any cause, init kills `session-<n>`, remnants included, and removes it.
- `detach` is the one way out: its process joins `ral-exec/detached`. A ral already inside a domain refuses `detach` (`LaunchFailure::DetachInDomain`) rather than promise an escape the kernel would not grant.

Elsewhere no domain exists, and a daemonising command is its own matter: see [[design/sandbox-limits|sandbox-limits]] and [[related/process-lifetime-domains|process-lifetime-domains]].

## Why

In a shell a background process either escapes for good or holds a captured pipe open indefinitely. Adoption makes a daemon visible, reported and bounded by its session without making a command wait for it, and leaves escape an explicit, granted act.

## Where

- Adoption and kill at settlement in `core/src/process/domain.rs` and `core/src/shell/exec/pipeline/collect.rs`; the refusal in `core/src/shell/exec/command/detach.rs`; the session's end in `ral-guest/src/init/engine_table.rs` (`end`).
- Pinned by `with_no_cause_a_populated_domain_is_adopted_not_killed` (`core/src/shell/exec/pipeline/collect/teardown_tests.rs`), `a_detach_refusal_names_its_domain_and_the_way_out` (`core/src/process/domain/tests.rs`) and `an_engines_end_kills_its_session_and_spares_its_siblings` (`ral-guest/src/init/engine_table.rs`).

## See also

[[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]], [[decisions/260727_detach-under-a-grant|detach-under-a-grant]], [[internals/the-guest|the-guest]].
