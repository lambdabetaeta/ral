---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [CwdPath, Shell::enter_cwd, Shell::restore_cwd, Shell::apply_chdir, WithinScope::enter, WithinUndo]
---

# `within [dir:]` is the working directory's local-state handler

**`within [dir:]` is the local-state handler for the one working-directory cell; `cd` is its set.**

## Context

The working directory is a state cell: `cd` sets it, and `cwd` and every relative path get it. A scope that overrides the get but forwards the set breaks the state equations: a `cd` in its body is invisible inside (a get after a set does not see the set) and surfaces after the scope exits, and `cd !{cwd}` inside it moves the session (setting what was got is not a no-op).

## Decision

- **There is one cell.** `within [dir: d] M` saves it, sets it to `d`, runs `M` and restores the saved cell on return, failure, `exit`, cancellation and panic. A `cd` inside moves the innermost handler's cell and nothing outside it.
- **Blocks, functions and branches are not handlers,** so a `cd` in one passes to the nearest handler; the session is the outermost. A pipeline stage and a `spawn` start from a copy of the cell. A `within` without `dir` handles no cell.
- **Entry sets the cell; it is not a `cd`:** no chdir capability check and no observation, so entering needs no chdir authority while a `cd` inside does.
- **The cell is one path, with no previous value.** ral has no `cd -`, exports no `OLDPWD`, removes an inherited one, and `within [env:]` refuses to bind it; a remembered previous directory would make `cd !{cwd}` and `cd a; cd b` observably differ from a no-op and from `cd b`.
- **`chpwd` observes the line boundary:** the REPL compares the session's directory before and after each line and fires iff they differ, so a `cd` a `within` undid fires nothing.
- **The environment stays an overlay.** ral has no `setenv`, so inside a body the environment is read-only and a restored overlay is already the whole handler; the directory has `cd`, so its scope must handle the set as well.

## Rejected

- **`within [dir:]` as an override of the get alone**: the set leaks out of the scope and the state equations fail inside it.

## Where

- `CwdPath` (`core/src/path/forms.rs`); `Shell::{cwd, apply_chdir, enter_cwd, restore_cwd}` (`core/src/shell/runtime/state/cwd.rs`).
- `WithinScope::enter` and `WithinUndo::apply` (`core/src/shell/evaluator/scope.rs`); the REPL's `chpwd` boundary in `ral/src/repl/exec.rs`.
- Pinned by `within_dir_restores_the_cell_on_exit` (`core/tests/integration/api/session.rs`) and `tests/run/unix/cwd-blocks.ral`.
- See [[design/scoping|scoping]], [[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]].
