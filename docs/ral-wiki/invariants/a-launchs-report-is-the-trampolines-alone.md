# A launch's report is the trampoline's alone

**Nothing but the trampoline can write a launch's report, and nothing the
program runs can hold it.** The report is what a confined launch's trampoline
says of its program (`core/src/process/report.rs`; the socket is made in
`issue`, `core/src/authority/sandbox/launch.rs`). The parent acts on it: a
record is believed. This page is the one home of the records and of who may
write them.

- **It is a socketpair, never a pipe.** A same-uid process can reopen a pipe's
  writer through `/proc/<pid>/fd` and forge a record; it cannot reopen a socket.
  A socket also carries descriptors and an answer. The trampoline checks that
  its descriptor *is* a socket before it speaks (`Witness::new`).
- **The records are `refused(message)`, `unstarted(errno)`, `group`, `started`
  and `ended(status)`**, a tag byte and its payload, each composed whole and sent
  in one write, each at most once. `group` precedes `started`; `refused` or
  `unstarted` takes the place of `started`; `ended` follows it. `refused`
  carries a message cut to `u16::MAX` bytes and its length, so the reader reads
  exactly what the record states; the trampoline is the only writer, so nothing
  can interleave with it. A cut or unknown record is an error, never an end.
  - `refused`: the warrant could not be received or its confinement entered, or
    ral's own step failed before the program began; nothing ran.
  - `unstarted`: the program's own `execve` failed.
  - `group` (Linux, a launch ral keeps): the payload's process group, a pidfd
    riding the tag as `SCM_RIGHTS`
    ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]).
  - `started` and `ended` (Linux): the program runs, and the program ended so.
- **The group is handed over before anything starts, and the parent answers.**
  A kept launch's warrant says `kept`; its trampoline sends `group` once its
  signal handlers are installed (`Witness::hand_over_group`), closes its own
  pidfd, and waits for the parent's one `ACK` byte on the same socket. On EOF,
  or any other byte, it starts nothing and refuses (`Unacknowledged`). The
  parent holds the group (`Testimony::group`) before it answers
  (`Testimony::acknowledge`), so every later failure kills it. A `surrendered`
  (`detach`) launch sends no `group` and awaits no answer.
- **Only `group` carries a descriptor, and exactly one.** `Testimony` receives
  every tag with `recvmsg(MSG_CMSG_CLOEXEC)` and room for two descriptors, and
  owns each as soon as it is parsed, so every refusal closes it. It refuses a
  `group` with none or with two, a truncated control message, a descriptor on
  any other record, a descriptor that cannot signal a group, a `started` where
  `group` was awaited, and a `group` where none was (`GroupHandshakeFailure`).
- **`unstarted` is the program's own `execve` and nothing else.** On Linux
  the trampoline's child says whether it began (`die_with` for a file; signal
  defaults, mask and `die_with` for a bundled tool) on a close-on-exec pipe
  before `execve` or the tool's entry, and the supervisor says `started` only
  after that word. A failed `fork` or spawn, or a child that cannot begin, is
  `refused`, and a file's spawn error is `unstarted` only when its child said
  it began. An error the OS did not raise (`Witness::unstarted` of an
  `io::Error` with no errno) is `refused` too. So a failure of ral's own never
  reads as `not-runnable`, nor as the program having `exited 126`.
- **The trampoline's end is typed by what it may still say.** `Witness` can say
  `refused` or `unstarted`, and hand over its group; `started` consumes it and
  yields `Running`, whose `ended` is the only way to write `ended` (Linux), so
  no record can follow the end.
- **The writer is lent by number and closed by the parent at the fork.** The
  parent's copy of the writer (`Report::new`, kept by `Handoff::keep`) stays
  open past the spawn because the one `pre_exec` of `Handoff::install` clears
  close-on-exec on that number. `fork` drops the command immediately after
  spawning, releasing child-only descriptors. `Launcher::heard` then calls
  `Report::forked`, for `Launch::born` and `spawn_detached` alike. A launch's
  one `Launcher` holds the report: `Launch::trampolined` fixes a direct
  trampoline's, and `EnvelopedLaunch` its envelope's mandatory one. No mutable
  configuration can add another.
  EOF then means every copy
  in the child's tree is closed; a parent still holding one would turn every
  EOF into a hang.
- **The trampoline marks the report close-on-exec after its descriptor sweep**
  (`close_inherited`, then `cloexec`), so the program never inherits it. The
  `execve` of a macOS program closes it, which the parent reads as the start;
  on Linux no program, and no descendant of one, can write a false `ended` or
  keep the reader from its EOF.
- **EOF before any record means *started* on macOS, and on Linux the envelope
  died, which is `Refused`.** The two platforms' trampolines end differently:
  macOS becomes the program, whose close-on-exec writer closes at the `execve`;
  Linux supervises, and says `started` aloud
  ([[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]]).

**Why.** The report is the one channel on which a confined, possibly hostile
child is believed about itself: a forged `started` hides a refusal, a forged
`ended` rewrites the program's status, and a forged `group` would aim ral's
signals elsewhere. Authority over the channel is therefore
structural: the kind of file, the descriptor's inheritance and the parent's
copy are each fixed once, rather than checked at the reading.

See [[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]
(whom each record blames),
[[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]],
[[internals/an-external-end-to-end|an-external-end-to-end]] and
[[internals/confined-launch|confined-launch]].
