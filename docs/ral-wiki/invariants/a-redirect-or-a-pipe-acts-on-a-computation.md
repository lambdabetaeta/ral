# A redirect or a pipe acts on a computation

**A redirect on a value, or a `|` into or out of one that forces nothing, is refused before anything runs.**

## Why

`return V` is the one computation whose form shows that it reads and writes nothing, so either on it can only be a mistake. Allowed, `{ echo a } > log` would never run the block, and would empty `log` in silence.

The rule is judged where the redirect or the pipe takes hold. A `!{…}` inside a value runs before the value is made. A redirect holds only after that, so it covers no force and is always refused. A stage includes its forces, so `cat f | return !{from-lines}` is a stage that reads.

A forced block is not looked into, and a computation is not judged by what its type shows it to return ([[design/pipelines|pipelines]]).

A written text before another statement is refused under the same code: `'./my tools/run'; echo done` would otherwise forget `^` in silence. Other values are dropped there without a word, by choice, and `return 'x'` is not a written text.

## Where

- `Ast::is_value` (`core/src/syntax/ast.rs`) and `forces_nothing` (`core/src/elaborator.rs`); the refusal is `ElaborateErrorKind::IdleValue`, E0009.
- `Elaborator::refuse_dropped_texts` (`core/src/elaborator/statements.rs`), for every statement list.
- Tests: `a_redirect_or_a_pipe_on_a_value_is_refused` and `a_written_text_before_a_statement_is_refused` (`core/src/elaborator/tests.rs`); `tests/run/lang/a-value-stage-reads-the-pipe-through-what-it-forces.ral`.

## See also

[[design/pipelines|pipelines]], [[internals/compilation-ladder|compilation-ladder]]; `docs/SPEC.md` §17.4.
