---
status: active
verified_at_commit: decc891c
verified_at_date: 2026-12-14
anchors: [StageEval, machine::evaluate, ValClos::close_argv, PipeNode, Resolution, RedirectState]
---

# The evaluator is the calculus; exec is the plumbing

**The CBPV machine and the OS plumbing are separate module trees; the plumbing re-enters the machine only through the stage-evaluation entry.**

## Context

The machine is the part that is theory: computation closures, application, case, patterns, scope. Command spawning, pipeline orchestration and redirect targets are several times its size and touch it only through narrow seams. In one module tree, "the calculus is the cheap part" is a claim; in two, it is a fact of the layout ([[internals/evaluator-machine|evaluator-machine]], [[design/cbpv|cbpv]]).

## Decision

- `core/src/shell/evaluator/` holds the machine and `run_phrases`, the phrase-level verb that threads a session or a `use` body over it.
- `core/src/shell/exec/` holds command execution, pipeline orchestration, redirect scopes and capture: the fd, process-group and signal floor any Unix shell pays ([[internals/pipeline-execution|pipeline-execution]]).
- **Down.** The machine enters exec at `PipeNode::run`, `Resolution::of`, `Command::run` and `RedirectState`.
- **Up.** A stage body is a ral computation, so a stage thread must re-enter the machine; the recursion is irreducible but the module edge is not. The evaluator hands exec its one entry, `evaluate`, as the `StageEval` argument of `PipeNode::run`, so production code under `exec` names no evaluator item. Closing a direct stage's argv is no re-entry but a runtime operation.

## Rejected

- A privacy-enforced seam: `pub(crate)` cannot narrow helpers that builtins and hosts also use, so the seam is stated in module documentation and held by the `StageEval` parameter.

## Where

- `core/src/shell/exec.rs`: the seam statement. `core/src/shell/exec/pipeline.rs`: `StageEval`, `PipeNode`.
- `core/src/shell/evaluator/machine.rs`: `evaluate`, passed at the pipeline rule; under `exec` only unit tests name it, to build a stage runner.
- `core/src/shell/runtime/close.rs`: `ValClos::close_argv`.
