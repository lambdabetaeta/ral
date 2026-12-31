# The context changes only at a fold

**A fold has a place: each request to one reader is the one before it up to there, byte for byte. Between two folds it only grows, unless a rewind or a clear took from it.**

## Why

- A provider caches the longest unchanged beginning of a request, and a Claude refuses its thoughts behind a changed one. Any other change is paid for in full, at every turn after it.
- So a gist waits until a fold is worth what it writes anew ([[design/context|context]]). It costs its words when it is given, and nothing else until then.
- The record of a fold names the turn it begins at, so the context stays a function of the record, and nobody judges again on resume. A new prompt and a birth fold from the first turn.

## Where

- `Transcript::Folded`, `Transcript::System` and a birth call `Tree::fold` (`exarch/src/record/context/fold.rs`, `exarch/src/record/context/tree.rs`); nothing else changes what is shown but a withdrawal.
- `Context::rendered_for` (`exarch/src/record/context/render.rs`) reads only what folds have shown. A gist's message says nothing of the gists under it, which a later fold may show.
- Tests: `a_request_only_grows_between_folds_and_the_file_folds_to_the_same` (`exarch/src/exarchate/agent_log/tests/laws.rs`), `random_runs_keep_the_laws` (`exarch/src/record/context/tree/tests.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[a-thought-is-sent-only-behind-its-own-prefix]], [[gists-nest-or-are-disjoint]].
