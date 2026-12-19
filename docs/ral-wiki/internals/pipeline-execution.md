---
verified_at_commit: 572816b6
verified_at_date: 2026-12-15
anchors: [PipeNode::run, resolve_pipeline, StageLaunch, open_stage_routes, spawn_stage, launch_thread_stage, HeldEdge, PipelineGroup::prepare, PipelineGroup::joining, Source::offered, Connection, PendingDrains]
---

# Pipeline execution

**A pipeline is resolved, wired with positional OS pipes and held by an anchor: externals form one process group the shell is not in, ral stages run on threads, and every output drain owns its reader before anything is spawned.**

The machine's `Pipeline` arm, which always has at least two stages, hands the node to `PipeNode::run` ([[internals/evaluator-machine|evaluator-machine]]). The four phases below build the pipeline; the collector that settles it is [[internals/pipeline-collector|pipeline-collector]]. What a pipeline means is [[design/pipelines|pipelines]].

- **No stage runs in the parent**, so none is in tail position and no frame crosses into a stage. A stage carries only its computation and the pipeline node's lexical environment, and its stack starts empty.
- Ordinary application and `let` compose values in the machine and never enter this runtime.
- A standalone external is not a `PipeNode`: it supplies its own placement and boundary streams, shares the launch and drain machinery below, and is collected by the same collector.

## Resolve

`resolve_pipeline` freezes one `StageLaunch` per stage from resolve-time facts: the head's resolution, the stage's redirects, and whether an audit captures bytes.

- `Direct { command, args }`: an external or bundled tool spawned straight into the group as its own process, with no ral in front of it. Only this arm evaluates argv at resolve; a thread stage evaluates its own inside the thread, so effectful arguments run once.
- `Thread`: the stage's computation, evaluated on its own OS thread over a cloned shell ([[decisions/260902_stages-are-threads|stages-are-threads]]). An external head becomes a `Thread` stage whenever a redirect or a byte-capturing audit rules `Direct` out, and is spawned from inside that thread; the stage's redirects are then interpreted by the one redirect interpreter a block and a standalone external share.
- No type is consulted, so the choice is observationally transparent. A final stage the checker wrapped in a capture is a `Thread` stage whose stdin is the pipe and whose buffer takes what it writes.
- Launch consumes the frozen decisions and re-derives nothing.

## Wire

`open_stage_routes` opens one OS pipe per interior edge and zips each stage's stdin against the previous stage's stdout, so a stage's endpoints depend on its position and on nothing else. A stage's `(ByteIn, ByteOut)` is the same value for a thread and a process; they differ only in how it is installed, as a `Sink::Pipe` and a `SourceReader` for a thread, as the child's stdio for a `Direct` stage.

- A non-final stage's returned value is discarded. No stage is told whether it is last: every stage reports its own observation, and the value the pipeline keeps is read out by position in the fold.
- A final stage has no edge. Its output goes to the shell's stdout, which under a capture is the capture buffer ([[design/capture|capture]]).
- **Stdin.** An interior stdin is the pipe, read as a source that a cause in force ends as EOF rather than as an error, and that every consumer receives as a `dup`, so a stage's stdin outlives each command that reads it. Stage 0 reads the shell's stdin through `Source::offered`, with the terminal input chosen once at the pipeline's owner boundary: a lent terminal passes through (a ral reader refuses it, an external inherits it), a withheld one becomes `Source::Empty`, immediate EOF for a reader and `/dev/null` for a child. A nested pipeline passes its owner's source through.
- **Drains own their readers.** `Connection` prepares a child's endpoints; an output that needs a parent-side drain gets its pipe from `PendingDrains`, which keeps the reader with its destination from that moment. Drains start before the child is spawned, so a drain that cannot start fails the launch with no child to tear down; stdout and stderr aimed at one destination share one pipe and one drain on both platforms; and dropping a drain never waits.

### The held read end

The parent keeps a duplicate of each interior edge's read end (`HeldEdge`), so no observed writer ever receives EPIPE or a write error from a dead reader. A write to a dead edge is instead the writer's reader-gone stop, and an external's write is heard by a sentinel on the held end and answered with a kill ([[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]], [[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).

- **Exception.** The hold is dropped when the writer's own observation completes, and before a forced end joins its stage. A thread stage still blocked writing then fails on the broken pipe and the join returns, and a descendant of a finished stage still writing is released. Neither has a verdict to protect.

## Anchor

Every pipeline that owns its group, including one of only ral stages, runs in one process group that the shell is not a member of, held open by an anchor. `PipelineGroup::prepare` spawns the anchor (`ral --ral-pipeline-anchor`) before any stage exists.

- The anchor reads a release pipe the parent keeps and reports on a stdout pipe the parent reads. It ignores `SIGTSTP`, `SIGTTIN` and `SIGTTOU`, so it never stops ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]). It catches `SIGINT`, `SIGTERM`, `SIGHUP` and `SIGQUIT` and writes the signal number to its stdout instead of dying.
- It writes a zero readiness byte after every handler is installed, and `prepare` waits for it. The group is therefore addressable from the moment `prepare` returns, with a real member in it, and a key cannot race the handler installation.
- **Why an anchor.** A fast-exiting first stage cannot strand its successors without a group to join. And because the shell is not in the group, the anchor is the only party that witnesses a signal the tty delivers to it: with no external in the group, as in `!{ a } | !{ b }`, nothing else would hear Ctrl-C. A heard signal is a key only when the terminal was lent; otherwise it is inert ([[internals/signals-and-gestures|signals-and-gestures]]).
- The anchor's own death, when it is not the collector's doing, ends the pipeline. The anchor ends before the fold: `join` is `drive`, then `end_anchor`, then `fold`. The tty signals the whole group in one pass, so by the time `end_anchor` returns every report is on the channel, even when every stage ended before `drive` read one.
- **The terminal.** `PipeNode::run` asks `Shell::group_owner` once. An owning pipeline captures its terminal permit before the anchor exists, and `prepare` lends the terminal only after the readiness byte, to the group the anchor leads. A refused loan refuses the pipeline, so `run` derives stdin from the permit alone: readable with one; with none, withheld, and the hold is empty ([[internals/an-external-end-to-end|an-external-end-to-end]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).
- **Nested pipelines join.** A pipeline launched inside a stage thread builds `PipelineGroup::joining` from its stage's membership: no anchor, no foreground claim, and no whole-group signalling. Its stages share the outermost owner's membership, so a member at any depth answers to the outermost owner's stage scope.
- Where each external landed decides what the collector may address ([[invariants/a-child-lands-once|a-child-lands-once]], [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]). A `spawn` worker's externals lead groups of their own and never touch the pipeline's.
- On Windows the anchor leads the Job Object every stage joins and witnesses nothing; every external a stage spawns joins the job at creation ([[internals/pipeline-collector|pipeline-collector]]).

## Start

`PipeNode::run`'s launch loop starts the stages in order through `spawn_stage`, polling the run's scope before each; `spawn_stage` returns a handle that pairs the stage with its held edge. A thread stage (`launch_thread_stage`) gets a child scope, a stdin source, `Sink::Pipe` or the parent's stdout, and a membership in the group; it posts its own `Returned` event as its last act. A direct external is registered with the reaper and posts `Ended`.

- A launch that fails part-way stops at the first stage it cannot start, whether admission or argument validation refused it, a wiring step failed, or a stop was read. Every stage already running is observed and settled: the collector rolls it back, then joins, then settles the failed start's drains, and only then is the launch's own failure the verdict ([[internals/pipeline-collector|pipeline-collector]]).
- A failed start returns its reason together with its drains, and the caller settles them after teardown. A lone run settles before propagating the reason. A joining node cannot kill its borrowed group, so descendants holding its streams are its owner's to kill, and its drain settlement must not wait on them ([[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]]).
- Terminal restoration, group addressing and drain joins after start belong to settlement: [[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]], [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]], [[invariants/a-teardown-kills-before-it-joins|a-teardown-kills-before-it-joins]].

See also [[design/exec|exec]], [[internals/an-external-end-to-end|an-external-end-to-end]], [[map/core/exec|exec map]], [[map/core/process|process map]], [[map/core/io|io map]]; `docs/SPEC.md` §7, §7.6, §11.6.
