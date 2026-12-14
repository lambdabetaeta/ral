# A handler arm has its position's type

**A per-name handler arm is checked as `[String] → Command` and a catch-all as `String → [String] → Command`, by its position, never by the value's shape.**

## Why

- Application is curried: a binary function given the argument list alone returns a partial application, so a wrong-arity arm would not fail, it would hand the caller a closure as the intercepted command's result.
- The type is the evidence, not the spelling: `{ forward 'git' }` is an arm when `forward 'git'` takes the argv, `{ echo hi }` is not, and a computed block of the right type is admitted, not only a lambda.
- A handler stands in for a command, so it receives the rendered argument list and its result is the command's output: `curl: { |args| '{"ok":1}' }` is refused because it returns a `String` where a command writes.

## Where

- `Arm::ty` fixes the two types, `Arm::params` and `Arm::standing` read them (`core/src/typecheck/builtins.rs`).
- `Generator::arm` checks a written arm against its parameter spine and a computed one by its type (`core/src/typecheck/generate/call.rs`); `within`'s `handlers:` and `handler:` and the rc's `handlers:` all go through it (`core/src/typecheck/generate/scope.rs`, `core/src/typecheck/table.rs`).
- A `handlers:` map that is not written entry by entry is checked by one equation against `Map(U([String] → Command))` (`handlers_ty`).

## See also

[[design/effects-handlers|effects-handlers]], [[internals/handler-dispatch|handler-dispatch]], `docs/SPEC.md` §9.4.
