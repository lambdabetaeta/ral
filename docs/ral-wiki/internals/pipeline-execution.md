---
verified_at_commit: 99206dd03
verified_at_date: 2026-12-29
anchors: [pipeline::run, resolve_pipeline, StageLaunch, open_stage_routes, spawn_stage, launch_thread_stage, HeldEdge, PipelineGroup::prepare, PipelineGroup::joining, Source::offered, Connection, PendingDrains]
---

# Pipeline execution

**A pipeline is resolved, connected by positional OS pipes and held by an anchor: externals form one process group the shell is not in, ral stages run on threads, and every output drain owns its reader before anything is spawned.**

The machine's `Pipeline` arm, which always has at least two stages, passes its stages to `pipeline::run` ([[internals/evaluator-machine|evaluator-machine]]). The four phases below build the pipeline; the collector that settles it is [[internals/pipeline-collector|pipeline-collector]]. What a pipeline means is [[design/pipelines|pipelines]].

- **No stage runs in the parent**, so none is in tail position and no frame crosses into a stage. A stage carries only its computation and the pipeline node's lexical environment, and its stack starts empty.
- Ordinary application and `let` compose values in the machine and never enter this runtime.
- A standalone external supplies its own placement and boundary streams, shares the launch and drain machinery below, and is collected by the same collector.

## Resolve

`resolve_pipeline` selects a `StageLaunch` per stage from the head's resolution, the redirects, and whether an audit captures bytes. First it looks up and judges the program of every stage that is a command, so a missing or refused one fails the pipeline before any stage starts, and the choice below cannot show in what runs. A command's head is a name, or a text bound before the pipeline, so this needs none of its arguments: `command_of` walks past the binds that computed ones were hoisted into. A stage whose own binds make its head is a `Thread`, and is looked up only there. A thread looks its program up again when it runs it, and that judgement is the one in force; an argument that changes directory can make the two differ.

- `Direct { command, args }`: an external or bundled tool spawned straight into the group as its own process, with no ral in front of it. Its argv is evaluated at resolve; a computed argument makes the stage a thread and is evaluated there, once.
- `Thread`: the stage's computation, evaluated on its own OS thread over a cloned shell ([[decisions/260902_stages-are-threads|stages-are-threads]]). An external head becomes a `Thread` stage whenever a redirect, a computed argument or a byte-capturing audit rules `Direct` out, and is spawned from inside that thread; the stage's redirects are then interpreted by the one redirect interpreter a block and a standalone external share.
- No type is consulted, so the choice is observationally transparent.

## Connect

`open_stage_routes` opens one OS pipe per interior edge and zips each stage's stdin against the previous stage's stdout, so a stage's endpoints depend on its position and on nothing else. A stage's `(ByteIn, ByteOut)` is the same value for a thread and a process; they differ only in how it is installed, as a `Sink::Pipe` and a `SourceReader` for a thread, as the child's stdio for a `Direct` stage.

- A non-final stage's returned value is discarded. No stage is told whether it is last: every stage reports its own observation, and the value the pipeline keeps is read out by position in the fold.
- A final stage has no edge. Its output goes to the shell's stdout, which under a capture is the capture buffer ([[design/capture|capture]]).
- **Stdin.** An interior stdin is the pipe, which every consumer receives as a `dup`, so a stage's stdin outlives each command that reads it. Stage 0 reads the shell's stdin through `Source::offered`, with the terminal input chosen once at the pipeline's owner boundary: a lent terminal passes through (a ral reader refuses it, an external inherits it), a withheld one becomes `Source::Empty`, immediate EOF for a reader and `/dev/null` for a child. A nested pipeline passes its owner's source through.
- **Drains own their readers.** `Connection` prepares a child's endpoints; an output that needs a parent-side drain gets its pipe from `PendingDrains`, which keeps the reader with its destination from that moment. Drains start before the child is spawned, so a drain that cannot start fails the launch with no child to tear down; stdout and stderr aimed at one destination share one pipe and one drain on both platforms; and dropping a drain never waits.

### The held read end

The parent keeps a duplicate of each interior read end (`HeldEdge`), so the reader stage's exit does not give a live writer EPIPE ([[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]]).

- **Managed writes.** Clones and tees of a stage's pipe sink retain the writing stage's node. The sink polls the current scope but strikes that node only when a nonempty write attempt reaches the dead-edge check, including a full Unix pipe where no byte landed. A pre-existing stop, an empty write, a broken pipe, or an aborted write of unknown extent is not that evidence. The strike survives a caller discarding the write result; its ownership is described in [[internals/cancellation|cancellation]].
- **Raw writes.** Both a direct stage and a child launched inside a thread stage can inherit a descriptor that bypasses the sink. The sentinel discards one sampled prefix, using zero if the probe fails. Unix counts at arming, after marking a cuttable edge dead and before starting the listener; Windows counts in the listener because the probe can block. A racing write can enter that prefix. The first byte past it is a cue, not exact detection of the first dead write or a latency bound.
- The sentinel keeps draining after the cue while it can borrow the hold. The hold is released when the writer is filed, or before a forced drop can join a blocked writer. The sentinel then ends within a slice, though a descendant keep the write end (on Windows the end of the job closes that). A surviving writer can then encounter a broken pipe.

## Anchor

Every pipeline that owns its group, including one of only ral stages, runs in one process group that the shell is not a member of, held open by an anchor. `PipelineGroup::prepare` spawns the anchor (`ral --ral-pipeline-anchor`) before any stage exists.

- The anchor reads a release pipe the parent keeps and reports on a stdout pipe the parent reads. It ignores `SIGTSTP`, `SIGTTIN` and `SIGTTOU`, so it never stops ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]). It catches `SIGINT`, `SIGTERM`, `SIGHUP` and `SIGQUIT` and writes the signal number to its stdout instead of dying.
- It writes a zero readiness byte after every handler is installed, and `prepare` waits for it. The group is therefore addressable from the moment `prepare` returns, with a real member in it, and a key cannot race the handler installation.
- **Why an anchor.** A fast-exiting first stage cannot strand its successors without a group to join. The anchor reports signals delivered to the group even when every stage runs on a thread, as in `!{ a } | !{ b }`. A reported signal is read as a cancellation only if the terminal was lent ([[internals/signals-and-gestures|signals-and-gestures]]).
- The anchor's own death, when it is not the collector's doing, ends the pipeline. How its reports are collected and the group's identity retained is part of [[internals/pipeline-collector|settlement]].
- **The terminal.** `pipeline::run` asks `Shell::target_group` once. An owning pipeline uses its terminal permit to capture a `TerminalSnapshot` before the anchor exists. After the readiness byte, `prepare` lends the terminal to the anchor's group and returns a `TerminalGuard`. The reader of the anchor's reports shares the loan's `KeyWatcher` with it and strikes the run itself, since the run's thread may be waiting for a program to start. A refused handover refuses the pipeline. If every stage is confined, the pipeline also passes the permit on, as a `LoanSource`, to its last stage (`PipelineLaunch::membership`), which takes the foreground from the anchor while it runs ([[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]]). Without a permit, terminal input is withheld and the guard is empty; if ral is also noninteractive, the stages' membership has each external give up the controlling terminal once it has joined the group ([[internals/an-external-end-to-end|an-external-end-to-end]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).
- **Nested pipelines join.** A pipeline launched inside a stage thread builds `PipelineGroup::joining` from its stage's membership: no anchor, no foreground claim, and no whole-group signalling. Its stages share the outermost owner's membership, so a member at any depth answers to the outermost owner's stage scope.
- Where each external landed decides what the collector may address ([[invariants/a-child-lands-once|a-child-lands-once]], [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]]). A `spawn` worker's externals lead groups of their own and never touch the pipeline's.
- On Windows the anchor leads the Job Object and sends no signal reports; every external a stage spawns joins the job at creation ([[internals/pipeline-collector|pipeline-collector]]).

## Start

`pipeline::run` starts the stages in order through `spawn_stage`, polling the run's scope before each; `spawn_stage` returns a handle that pairs the stage with its held edge. A thread stage (`launch_thread_stage`) gets a child scope, a stdin source, `Sink::Pipe` or the parent's stdout, and a membership in the group; it posts its own `Returned` event as its last act. A direct external is registered with the reaper and posts `Ended`.

- A launch that fails part-way stops at the first stage it cannot start, whether admission or argument validation refused it, a wiring step failed, or a stop was read. Every stage already running is observed and settled: the collector rolls it back, then joins, then settles the failed start's drains, the launch's own failure ranking before every stage's ending in the verdict ([[internals/pipeline-collector|pipeline-collector]]).
- A failed start returns its reason together with its drains, and the caller settles them after teardown. A lone run settles before propagating the reason. A joining node cannot kill its borrowed group, so descendants holding its streams are its owner's to kill, and its drain settlement must not wait on them ([[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]]).
- Terminal restoration, group addressing and drain joins after start belong to settlement: [[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]], [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]], [[invariants/a-teardown-cancels-before-it-joins|a-teardown-cancels-before-it-joins]].

See also [[design/exec|exec]], [[internals/an-external-end-to-end|an-external-end-to-end]], [[map/core/exec|exec map]], [[map/core/process|process map]], [[map/core/io|io map]]; `docs/SPEC.md` §9, §9.2, §11.6.
