# A launch's report is the trampoline's alone

**Only the trampoline can write a launch's report: it is a socketpair whose writer the parent drops at the fork and the program never inherits.** The report is the one channel on which a confined, possibly hostile child is believed about itself, so authority over it is structural: the kind of file, the descriptor's inheritance and the parent's copy are each fixed once, not checked when read.

## Why

- A forged `started` would hide a refusal, a forged `ended` would rewrite the program's status, and a forged `group` would aim ral's signals at another group.
- A same-uid process can reopen a pipe's writer through `/proc/<pid>/fd` and forge a record; it cannot reopen a socket. The trampoline also checks that its descriptor is a socket before it speaks.
- EOF means every copy of the writer in the child's tree is closed. A parent that kept its copy would turn every EOF into a hang.

## Where

- The socketpair is made in `issue` (`core/src/authority/sandbox/launch.rs`) and the child's writer is lent at a fixed slot; the trampoline refuses a descriptor that is not a socket (`StartupReporter::new`, `core/src/process/report.rs`).
- `Report::forked` (`core/src/process/report.rs`) drops the parent's writer right after the fork, called from `Launcher::heard` (`core/src/process/launch.rs`) for every kept and detached launch. A launch holds exactly one launcher and so one report; no configuration method adds another.
- After confinement the trampoline sweeps every descriptor above stderr but the report's and marks that one close-on-exec (`close_inherited` in `core/src/authority/sandbox/warrant/handoff.rs`), so no program, and no descendant of one, holds the writer. The parent receives with `recvmsg` and `MSG_CMSG_CLOEXEC` (`ReportReader::next`), so a descriptor riding a record is never inherited either.
- Pinned by `a_confined_file_inherits_only_stdio_even_above_a_lowered_soft_limit` (`core/tests/integration/assurance/warrants.rs`) and `a_stray_writer_cannot_hide_a_supervisors_death` (`core/src/authority/sandbox/linux/tests/spawn.rs`).

## See also

The record grammar is [[internals/confined-launch|confined-launch]]. The group handover is [[invariants/no-program-runs-before-ral-holds-its-group|no-program-runs-before-ral-holds-its-group]]. What each record blames is [[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]; why the Linux trampoline can still write after the program starts is [[invariants/a-supervisor-never-execs|a-supervisor-never-execs]].
