---
generated_at_commit: 8cf9e65f383875e065251e8325c0fe757319cf30
generated_at_date: 2026-12-24
covers_paths: [core/src/shell/exec.rs, core/src/shell/exec/]
---

# Map: core / exec

**`shell/exec/` is the command, pipeline and redirect machinery the machine dispatches into; this page points at its files.** Running an external is ral's one effect operation ([[design/exec|exec]]); a pipeline is a positional byte wire ([[design/pipelines|pipelines]]); the flows through these files are [[internals/an-external-end-to-end|an-external-end-to-end]], [[internals/exec-judgment|exec-judgment]] and [[internals/pipeline-execution|pipeline-execution]].

## The seam with the machine

- Down: the [[map/core/evaluator|machine]] enters at `Resolution::of`, `Command::run`, `RedirectState` (held by `Frame::Redirect`) and `pipeline::run`.
- Up: a ral-written stage runs on a thread that re-enters the machine through `pipeline::StageEval`, the one function (`machine::evaluate`) the machine passes to `pipeline::run` ([[decisions/260610_evaluator-runtime-split|evaluator-runtime-split]]).

## Files

- `resolve.rs` — `Resolution::of` resolves a head to `Env`, `Handler` or `External` ([[design/name-resolution|name-resolution]], [[invariants/a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program|a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program]]). Only the `External` arm is looked up and admitted by the grant ([[map/core/authority|authority]]).
- `command.rs` — one external, as a typestate: `Command<Request>` (`from_name`), `Command<Lookup>` (`lookup`), `admit`, `Command<Call>` (`called_with`), `prepare` to `Prepared`, `start` to `Started`; `StartFailure` owns what a failed start leaves; `ending` and `exit_error` interpret its end with `Denials` from [[map/core/sandbox|sandbox]]. `Command::run` takes an admitted command alone through these; `Shell::run_external` is the entry for a host holding no syntax; `would_run` looks a name up without launching. `check_argv` is the runtime half of [[invariants/exec-argv-is-words|exec-argv-is-words]] (emitting `InvalidCause::Argv { found, refused }`); `check_base_argv` is a base command's gate by its row's `Takes`: `check_argv` for words, else refusing `()` alone (`InvalidCause::EchoUnit`). The launch and its failure blame are [[internals/an-external-end-to-end|an-external-end-to-end]].
- `command/detach.rs` — the body of the `detach` native: the same lookup, admission and preparation with `Ownership::Surrendered`, then `Prepared::detach` ([[decisions/260727_detach-under-a-grant|detach-under-a-grant]]).
- `record.rs` — `CommandRecord`, the one `Observed::Command` an external keeps, begun from an admitted `Command` and ended once.
- `redirect.rs` — `RedirectState`, the one interpreter of a redirect list: `install`, then `commit`, `abort` or `abandon`; `with_redirects` brackets a synchronous call; `Shell::atomic_write` is the `>` recipe for host writes ([[decisions/260930_redirects-are-bindings|redirects-are-bindings]], [[invariants/a-redirect-publishes-only-if-its-body-returns|a-redirect-publishes-only-if-its-body-returns]]).
- `capture.rs` — `with_capture` (stdout into a buffer) and `with_audit_capture` (a tee), over one stream-swapping bracket; the audit buffer is capped by `AUDIT_BUFFER_CAP` (1 MiB per stream).

## Pipelines (`pipeline.rs`, `pipeline/`)

- `pipeline.rs` — `run` resolves the plan, prepares or joins the group, launches each stage onto the collector, rolls back a part-way failed launch, then joins; `run_alone` does so for one wrapped program that is lent the terminal.
- `pipeline/resolve.rs` — `StageLaunch`, the selected launch for each stage (`Direct` external or `Thread`) ([[decisions/260902_stages-are-threads|stages-are-threads]]).
- `pipeline/route.rs` — `open_stage_routes` allocates the interior byte pipes from stage position alone; `HeldEdge` is the parent's duplicate of a read end.
- `pipeline/launch.rs` — `PipelineLaunch<'a>` supplies the shared inputs to `spawn_stage`, including the parent `Mooring<'a>`.
- `pipeline/thread.rs` — `launch_thread_stage` forms the stage's `ThreadMooring` and installs the stage node on its pipe sink; `ThreadStage` holds the node and thread.
- `pipeline/stage.rs` — `StageHandle` over `External` or `Thread` stages: `cancel`, `cut`, `listen` and filing the stage end.
- `pipeline/group.rs` — `PipelineGroup` is `Owns(AnchorProcess)` or `Joins(Membership)`.
- `pipeline/anchor.rs` — the `--ral-pipeline-anchor` child that holds the group's pgid open.
- `pipeline/sentinel.rs` — `listen` drains the abandoned edge and sends the write cue at the first byte past its snapshot ([[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]]).
- `pipeline/collect.rs`, `pipeline/collect/` — `CollectState` and `step` own stage events and outcomes; `drained` settles domains and drains, `delivered` and `amend` rank their failures. `Started::register` connects a child to the reaper and returns its `TerminalGuard` ([[internals/pipeline-collector|pipeline-collector]]).

The process layer under these files is [[map/core/process|process]]; the byte layer is [[map/core/io|io]].
