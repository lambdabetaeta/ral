# A log inherits only at its opening

**An inherited transcript may stand only as the first protocol record of a fork's log, so a log has at most one ancestry.**

## Why

- The link carries the parent's whole table and evictions and installs them as the child's. Installed over a context the log already had, it would replace turns the log had recorded and mint ids that collide with them.
- A link is the one record whose meaning lies in another file. Its position is the rule, `index == 0`, so it needs no flag and no reading of the table, and a hand-edited log that places one later is refused as foreign data.
- A live session cannot author a link at all; only the replay path, which reads the parent's records first, installs one.

## Where

- `Context::judge` refuses `Transcript::Inherited` at any protocol index but 0, and `Context::step_live` refuses it outright (`exarch/src/record/context/fold.rs`).
- Tests: `admission_refuses_inherited_after_the_first_turn` (`exarch/src/record/session/tests.rs`); `the_read_free_live_fold_rejects_inheritance_without_touching_an_ancestor` (`exarch/src/record/context/tests.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[design/agents|agents]].
