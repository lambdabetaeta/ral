# The context changes only at a fold

**Between two folds each request to a model is the one before it with something more at the end, unless a rewind or a clear took from it.**

## Why

- A provider caches the longest unchanged beginning of a request, and a Claude refuses its thoughts behind a changed one. Any other change is paid for in full, at every turn after it.
- So a gist waits. It costs its words when it is given, and nothing else until the context must be sent anew anyway.
- One number, the newest turn at the last fold, says which wordings are shown and which turns go to a Claude without their thoughts. The context stays a function of the record.

## Where

- `Transcript::Folded`, `Transcript::System` and a birth call `Tree::fold` (`exarch/src/record/context/fold.rs`, `exarch/src/record/context/tree.rs`); nothing else changes what is shown but a withdrawal.
- `Context::rendered_for` (`exarch/src/record/context/render.rs`) reads only what the last fold shows, the count in a gist's message included.
- Tests: `a_request_only_grows_between_folds_and_the_file_folds_to_the_same` (`exarch/src/bus/agent_log/tests/laws.rs`), `random_runs_keep_the_laws` (`exarch/src/record/context/tree/tests.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[a-thought-is-sent-only-behind-its-own-prefix]], [[gists-nest-or-are-disjoint]].
