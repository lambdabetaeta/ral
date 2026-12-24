---
status: active
amended_by: [decisions/261212_a-commands-remnants-belong-to-its-session]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [ShellVerb::Detach, GrantStack::permits, Ownership, bwrap_argv, LaunchFailure::DetachInDomain, detach_is_permitted_until_some_layer_withholds_it, only_the_death_tie_distinguishes_a_surrendered_launch]
---

# A survivor is confined by the frame that bore it

**A detached process is born under the confinement of the frame that starts it and keeps it for life; `detach` is a verb of the grant's `shell` set, permitted until some layer omits it.**

## Context

- `detach` under a sandbox looked impossible, because the Linux envelope passed bwrap `--die-with-parent` on every launch.
- That flag is `PR_SET_PDEATHSIG`, armed by bwrap after setup. Against a double fork it is **indeterminate**: the survivor's parent is the intermediate, which exits at once, so whether the survivor is killed depends on whether bwrap's `prctl` or that exit runs first. The receipt then names a process that may not exist.
- The obstacle was a flag, not a property of confinement: mount and network namespaces and the seccomp filter belong to the process from `execve` on, not to a relation with a parent. On macOS, Seatbelt is applied in process and inherited, so survivors were always confinable there.

## Decision

- **`Ownership::{Kept, Surrendered}` decides `--die-with-parent` and nothing else.** A kept child keeps the tie, so a confinement orphaned by a crash still dies with its session; a surrendered one drops it, and its envelope is otherwise identical.
- **Confinement is frozen at birth.** The survivor keeps the frame's fs, net and exec projection for life; no later frame or session can widen it, because none can name the process.
- **The authority is `ShellVerb::Detach`, a verb of the `shell` axis**, which meets like every other axis and is folded at the call by `GrantStack::permits`. **Silence permits**: a frame that says nothing about `shell` leaves the verb alone, and a `shell` set that omits `detach` withholds it irrevocably for every inner frame.
- The verb is folded on the grant stack, not carried in the sandbox projection: it gates a call and nothing about it reaches the OS profile.
- **Absence and refusal are different axes.** A host that cannot detach lacks the name ([[invariants/a-host-lacks-what-it-cannot-run|a-host-lacks-what-it-cannot-run]]): the builtin exists only under `cfg(unix)` and only where a host installs it, so elsewhere the name is unknown. A frame's answer is a refusal, checked before anything is prepared.
- **Inside a guest command's domain, `detach` is refused** (`LaunchFailure::DetachInDomain`): the domain ends with its command or session, so nothing started there could outlive it. A program that daemonises inside a command is adopted by the session ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).

## Rejected

- **Survivors only where no sandbox engages:** every survivor was then born unconfined, and the gate mistook a race the envelope introduced for a property of sandboxes. A survivor confined for life is stronger.
- **A positive authority a frame must opt into, as a lease is:** it would be the only axis where silence denies rather than inherits, and every base wanting survivors would have to restate what it had.
- **Carrying the verb in the projection:** serialises to the sandbox backends a question they have no use for.

## Consequences

- On Linux the survivor keeps its envelope's process namespaces: the receipt's `pid` names the envelope, not the program, and from inside any later grant the survivor is reachable only through what it serves ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]], `docs/SPEC.md` §29.4).
- Permission is tested on the lattice; what a survivor is confined to is tested where the argv is built, not by entering a namespace.

## Where

- `ShellVerb::Detach`, `GrantStack::permits`: `core/src/authority/policy/lattice.rs`; pinned by `detach_is_permitted_until_some_layer_withholds_it` (`core/src/authority/policy/lattice_tests.rs`).
- The check, the domain refusal and `Ownership::Surrendered`: `detach` in `core/src/shell/exec/command/detach.rs`.
- `--die-with-parent` only for `Ownership::Kept`: `bwrap_argv` in `core/src/authority/sandbox/linux.rs`; pinned by `only_the_death_tie_distinguishes_a_surrendered_launch` (`core/src/authority/sandbox/linux/tests/render.rs`).
- See also [[design/exec|exec]], [[design/grant|grant]], `docs/SPEC.md` §12.6, §12.7.
