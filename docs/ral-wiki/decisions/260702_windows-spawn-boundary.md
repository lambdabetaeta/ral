---
status: fixed
verified_at_commit: 019b14962
verified_at_date: 2026-12-25
anchors: [lock_inheritance, Created::enter, AttributeList::update_handle_list, InheritableHandles, reject_batch, windows_args, ContainerToken, ProgramLaunch::spawn]
---

# Windows process creation is the authority boundary

**On Windows, process creation is the authority boundary: a child inherits only its named handles and joins its job before its code runs.** ral drives `CreateProcessW` itself, because both facts must be properties of the creation call, not repairs made around it.

## Context

Unix has two points between `fork` and `exec` where the launcher acts on the child alone: it clears `FD_CLOEXEC` on exactly the descriptors the launch names, and it places the child in its process group, both before any of the program's code runs. The safe `std::process::Command` on Windows offers neither in that form.

- **Handle inheritance is parent-global.** A handle is made inheritable in the parent and the creation call then inherits every inheritable handle. A concurrent spawn on another thread can inherit a channel that was meant for one child, and a stray copy of a pipe's write end keeps its EOF from arriving, so a collector waits on a process that does not own the stream.
- **Job Object membership follows creation.** A child assigned to a job after `CreateProcessW` returns can fork first, leaving descendants outside the job, so `TerminateJobObject` does not end the tree ral meant to launch.

Both holes belong to launch, not to collection: a collector can only wait on and kill what it was handed.

## Decision

Launch every child with raw `CreateProcessW` and an extended startup attribute list.

- **Handles cross by explicit list.** The child receives exactly its three standard handles, through `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` ([[invariants/a-child-inherits-only-named-handles|a-child-inherits-only-named-handles]]). The Win32 ABI needs the listed handles inheritable at the instant of creation, so setting the flag, creating the process and clearing the flag are one critical section under a process-wide inheritance lock. Standard `Command::spawn`s take the same lock, because a handle list constrains only the child it is given to.
- **The child is placed before it runs.** Where a Job Object must hold the child (its group's, or one made for it alone to carry a process budget) it is created `CREATE_SUSPENDED`, assigned with `AssignProcessToJobObject`, then resumed with `ResumeThread`; a failure at either step kills it ([[invariants/a-child-is-placed-before-it-runs|a-child-is-placed-before-it-runs]]).
- **The creation call carries the confinement.** A confined launch adds the AppContainer's `SECURITY_CAPABILITIES` to the same attribute list, read from a `ContainerToken` the launch holds ([[internals/windows-appcontainer|windows-appcontainer]]). Only `CreateProcessW`'s own error is the program's; every other step is a typed refusal ([[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]).
- **Policy stays with the caller.** The shared layer owns command-line construction, inheritable-stdio setup, the attribute list's lifetime and the suspended-process cleanup. Callers choose which job and which capabilities: the sandbox mints the AppContainer token at `ProgramLaunch::spawn`, under its own lock and before the launch takes the spawn lock, and the launch only carries it.
- **The environment block is built from checked names.** A name in the block ends at its first `=`, so an overlay's name that is empty or holds `=` is refused with the launch, by its name and never its value. Windows' own `=C:` entries, one drive's current directory each, pass through from the host.
- **Command lines are built by a local module** derived from Rust std's Windows argument rules, not by a shell-lexing or third-party quoting crate. Argument zero is quoted whole and without escapes, as the C runtime reads it, so one that is empty or holds `"` is refused. `.bat` and `.cmd` images are refused: `cmd.exe` re-parses the command line under its own rules on top of `CreateProcessW`'s, and no general quoting is safe.

## Rejected

- **Keep `std::process::Command` and clear inheritance after the child starts.** The parent-side window remains, and any unrelated concurrent spawn can inherit the channel in it.
- **Assign the job after creation.** The child can fork before it is assigned.

## Consequences

- EOF on a stream means every admitted owner is done or dropped, not that some other child inherited a copy.
- An external cannot fork outside its job before assignment, so teardown recovers the whole tree.
- Windows and Unix agree at the level of the invariant: the child begins life with exactly the authority and group membership the parent decided.

## Where

`core/src/process/launch/windows.rs`: the `CreateProcessW` call, `ContainerToken`, `AttributeList::update_handle_list`, `InheritableHandles`, `Created::enter` (`AssignProcessToJobObject` then `ResumeThread`), `reject_batch`; `core/src/process/launch/windows_args.rs`: the command-line quoting. `core/src/authority/sandbox/launch.rs`: `ProgramLaunch::spawn`, which mints the token. `core/src/process/spawn_lock.rs`: `lock_inheritance`. Pinned by `raw_launch_and_standard_spawn_serialize_inheritance_until_eof` and `failed_raw_creation_restores_inheritance_and_allows_subsequent_launches` (`core/src/process/launch/windows/tests/inheritance.rs`).
