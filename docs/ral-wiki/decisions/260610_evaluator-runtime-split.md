---
status: active
verified_at_commit: 73c8b90993007e2da4e5fc77d1153fc3bcf7ed58
verified_at_date: 2026-12-20
anchors: [StageEval, machine::evaluate, Value::close_argv, pipeline::run, Resolution, RedirectState]
---

# The evaluator is the calculus; exec is the plumbing

**The CBPV machine and the OS plumbing are separate module trees; the plumbing re-enters the machine only through the stage-evaluation entry.**

## Context

The machine is the part that is theory: computation closures, application, case, patterns, scope. Command spawning, pipeline orchestration and redirect targets are several times its size and meet it only at the execution calls and the pipeline callback. In one module tree, "the calculus is the cheap part" is a claim; in two, it is a fact of the layout ([[internals/evaluator-machine|evaluator-machine]], [[design/cbpv|cbpv]]).

## Decision

- `core/src/shell/evaluator/` holds the machine and `run_phrases`, the phrase-level verb that threads a session or a `use` body over it.
- `core/src/shell/exec/` holds command execution, pipeline orchestration, redirect scopes and capture: the fd, process-group and signal floor any Unix shell pays ([[internals/pipeline-execution|pipeline-execution]]).
- **Down.** The machine enters exec for head resolution, standalone commands, redirect scopes and pipelines.
- **Up.** A stage body is a ral computation, so a stage thread must re-enter the machine. The evaluator passes its entry point to the pipeline runner, so exec does not depend on the evaluator module. Closing a direct stage's argv is a runtime operation, not a re-entry.

## Rejected

- Enforcing the boundary with module privacy: `pub(crate)` cannot narrow helpers that builtins and hosts also use, so the module documentation describes the boundary and `StageEval` supplies the only call back into the evaluator.

## Where

- `core/src/shell/exec.rs`: the exec module. `core/src/shell/exec/pipeline.rs`: `StageEval`, `pipeline::run`. The other entries are `Resolution::of`, `Command::run` and `RedirectState`.
- `core/src/shell/evaluator/machine.rs`: `evaluate`, passed at the pipeline rule; under `exec` only unit tests name it, to build a stage runner.
- `core/src/shell/runtime/close.rs`: `Value::close_argv`.
