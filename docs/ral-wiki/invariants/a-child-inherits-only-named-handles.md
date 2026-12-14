# A child inherits only the handles its launch names

**A launched child inherits exactly the descriptors and handles its launch names, never one another thread made inheritable concurrently.** A stray copy of a pipe's write end in an unrelated child keeps EOF from arriving, so a reader waits on a process that does not own the stream.

## Why

Inheritance is a window: a descriptor is created and only then marked close-on-exec (Apple has neither `pipe2` nor `SOCK_CLOEXEC`), and a Windows handle is made inheritable in the parent before the creation call. A spawn on another thread that falls in the window inherits what was meant for one child. So the windows are closed by serialising, and the descriptors a child is meant to have are named explicitly.

## Where

- **One path for creation.** Every spawn and every non-atomic pipe or socketpair goes through `crate::process` (`spawn`, `cloexec_pipe`, `cloexec_socketpair`, `core/src/process/spawn_lock.rs`). `clippy.toml` bans `std::process::Command::spawn`, `os_pipe::pipe`, `UnixStream::pair` and `libc::fork` elsewhere. Linux needs no lock: its pipes and socketpairs are created close-on-exec atomically. Spawns inside dependencies take no lock, a residual ([[decisions/260902_stages-are-threads|stages-are-threads]]).
- **Apple.** A process-wide `RwLock`: a fork takes the exclusive side, every non-atomic descriptor creation the shared side.
- **Windows.** The child is created with `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` naming its handles, and setting the inherit flag, `CreateProcessW` and clearing it happen under `lock_inheritance`; standard spawns take the same lock.
- **Unix confined children** receive their descriptors at fixed slots and the trampoline sweeps everything else before the program starts.
- Pinned by `raw_launch_and_standard_spawn_serialize_inheritance_until_eof` (`core/src/process/launch/windows/tests/inheritance.rs`), `pipe_ends_are_cloexec` and `socketpair_ends_are_cloexec` (`core/src/process/spawn_lock.rs`), and `a_confined_file_inherits_only_stdio_even_above_a_lowered_soft_limit` (`core/tests/integration/assurance/warrants.rs`).

## See also

[[decisions/260702_windows-spawn-boundary|windows-spawn-boundary]], [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]], [[invariants/a-child-is-placed-before-it-runs|a-child-is-placed-before-it-runs]].
