# A bare head resolves to a binding, then a handler, then a program

**A bare command head resolves to its lexical binding, else its handler, else a PATH program; the choice of a binding is lexical and reads no host state.**

A `^` head, which a path head (`./tool`, `/usr/bin/tool`, `~/tool`) is short for, skips the first two tiers and always reaches the program its text names.

## Why

A script's meaning must not depend on its host. A binding that is legal on one machine and refused on another, because a program of that name happens to be on `PATH`, makes the same source mean different things. A bound name that hides a command is visible in the source, and `^name` names the command.

## Where

- `Resolution::of` (`core/src/shell/exec/resolve.rs`) looks the name up in the lexical environment, then the handler stack, and only then answers `Resolution::Program`; a `CommandWord::Program` is one outright.
- The elaborator's `is_bound` lowers a bound head to application of the forced binding, not to a command, so the decision is made before any host state exists (`core/src/elaborator.rs`).
- Running a binding that holds a value as a program is the type error T0072 `HeadBoundToValue`, whose hint offers `^name`, and `^$name` where the value is text; it never consults `PATH`.
- Pinned by `session_scope_let_shadows_a_path_command` (`core/tests/integration/api/session.rs`): a plain, a recursive and a destructuring `let` each shadow `cat`.

## See also

[[design/name-resolution|name-resolution]], [[decisions/260930_a-binding-shadows-a-command|a-binding-shadows-a-command]], [[internals/handler-dispatch|handler-dispatch]], [[invariants/a-handler-never-reaches-itself|a-handler-never-reaches-itself]]
