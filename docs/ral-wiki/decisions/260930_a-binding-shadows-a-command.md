---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [is_bound, HeadBoundToValue]
---

# A binding shadows a command

**`let dd = …` shadows the command `dd` lexically at every scope, `^dd` reaches the binary, and resolving a bare head reads no host state.** The rule is [[invariants/a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program|a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program]].

## Context

- A session-scope `let` or recursive definition naming an executable on the effective `PATH` was refused before its right-hand side ran.
- The same source then bound on one machine and was refused on another, or on the same machine after an install; `let b` failed where a home `bin` held a `b`.
- The decision was lexical (the elaborator) while the denial was dynamic (I/O), so two phases reasoned about one name, and a depth proxy scoped the denial to session scope.

## Decision

- **No refusal.** Every binder behaves as nested `let`s and lambda parameters always did; the checker, the runtime's resolution and the elaborator's `is_bound` all take a binding before a command.
- **`^name` is the escape**, bypassing bindings and the handler stack ([[design/exec|exec]]).
- **Running a binding of data as a program is T0072** (`HeadBoundToValue`), for a bare head, `$name args` and `!$name` alike, so the user is told of the binding rather than of an operator they never wrote. Its hint names `$name` as the value and offers `^name`, and `^$name` where the value is text; it never consults `PATH` to say whether a command exists.

## Rejected

- **Refusing a binding that names a `PATH` program:** makes a script's meaning depend on its host, which a static rule never reading the filesystem avoids.

## Consequences

- A session binding can hide a command its author forgot existed (`let test = …`). The binding is visible in the source, `explain name` lists what it shadows, and `^test` names the command. Hiding a prelude function or builtin is legal too.

## Where

- `is_bound` (`core/src/elaborator.rs`) lowers a bound head to the call of the binding.
- `TypeErrorKind::HeadBoundToValue`, T0072 (`core/src/typecheck/error.rs`).
- Pinned by `session_scope_let_shadows_a_path_command` (`core/tests/integration/api/session.rs`).
- See also [[design/name-resolution|name-resolution]].
