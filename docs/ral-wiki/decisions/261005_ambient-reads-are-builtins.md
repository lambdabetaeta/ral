---
status: active
amended_by: [decisions/261102_a-written-key-is-a-name]
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [builtin_env, BOUNDARY_BUILTINS, seed_host_env, require_home, CompKind::Abbrev, Abbrev, scan_double_quoted, variable_val]
---

# Ambient reads are builtins

**Ambient state is read by builtins (`cwd`, `env`, `args`, `user`, `home`, `nproc`), `$NAME` is always a lexical variable, and `~` at a word's start abbreviates `home`.**

## Context

The environment is ambient authority, not lexical data: it flows to children, `within [env: …]` overlays it over a body's whole dynamic extent, and a grant attenuates it. A lexical copy of `HOME` or `USER` is a second view that a `within [env: …]` overlay never updates, so the two drift.

Spelling the ambient reads as capitalised variables (`$CWD`, `$ENV`, `$HOME`) makes `$` mean "look up in the lexical environment" except for a table of reserved names, each of them really a store read the way `!{…}` is: the right semantics under the wrong syntax, and a set with no admission rule.

`~` needs one rule that holds in every position. Under the bash rules the quotes a path with spaces needs switch expansion off (`ls "~/To process at work"` passes a literal `~`), and a `~` reclassified by position runs the home directory as a program (`let h = ~`).

## Decision

- **The environment has one home, the dynamic context.** Startup seeds the host's `HOME`, `USER`, `PATH` and the rest into it only; nothing is seeded into the lexical scope. An overlay is therefore seen identically by `env`, `home`, `~`, child processes and `PATH` search ([[design/scoping|scoping]], [[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]]).
- **Six nullary builtins read ambient state.** `cwd`, `args`, `user`, `home` and `nproc` are natives; each is a computation, so `let [a, b] = args` binds what it returns and `"!{cwd}/x"` splices it. `env` is a boundary: each call admits the text variables against the record or map the script uses ([[decisions/261102_a-written-key-is-a-name|a-written-key-is-a-name]]). `cwd` is the logical working directory; `PWD` and `OLDPWD` are absent from `env`.
- **They are ordinary names.** A lexical binding of the same name shadows one, and `^env` and `^nproc` run the coreutils programs of those names.
- **`$NAME` is a variable, always.** ALL-CAPS names bind like any other. `$SCRIPT` is the one reserved name: a literal the elaborator bakes from the file it compiles, which is lexical by construction.
- **There is no `$1`.** `let [first, second] = args` destructures.
- **`~` at the start of a word, a bare word or a double-quoted string, abbreviates `home`** when it stands alone or is followed by a path separator. Anywhere else `~` is text, so `~bob/x` and `foo~bar` are ordinary words. `'…'` is verbatim, and `\~` begins a double-quoted string with a literal `~`.
- **`~` and `xdg:NAME` abbreviate written words only.** They are expanded once, where the word is written; a string that reaches a path operation, from JSON, a file name or a quoted `'~/x'`, is taken as it is, so one string never names two files. Where nothing is found at such a name, the error says it is text.
- **`~` keeps its own IR node, `CompKind::Abbrev`, shared with `xdg:`.** It does not elaborate to a call of the name `home`, which a `let home = …` in scope would capture. A `~/bin/tool` head stays a path head and runs the program; a bare `~`, a literal word and a `$[…]` block are value heads wherever they stand, so `~ foo` is a type error, not "command not found".
- **An unset `HOME` is `~`'s only failure,** reported once, naming `HOME`, for `~` and `home` alike. Both show a Windows home `/`-separated ([[invariants/paths-are-shown-with-slash|paths-are-shown-with-slash]]).
- **Presentation is a builtin.** `abbreviate-home <path>` folds a leading home directory to `~`; `cwd` is never abbreviated.

## Rejected

- **`$HOME` as a register, and `$CWD` written by `cd`.** A reserved register is a second syntax for what a nullary builtin already says, and an ALL-CAPS rule that makes a capitalised `$NAME` unbindable costs a case rule and every ALL-CAPS binder.
- **Seed `HOME` into the lexical scope.** A second copy of the one authority, and `within [env: …]` never updates it.
- **A shared prefix** (`shell-cwd`, `get-env`) or renamed colliders (`environ`, `parallelism`). It taxes six names to avoid two deliberate shadows of programs, and the obvious name is the one a user types first.
- **`~user`.** Another user's home is a timesharing convenience, unresolvable on Windows, and the reason `"~5 minutes"` could not stay literal under a uniform rule.
- **A literal `"~"` in double quotes, on the bash precedent.** In bash double quotes suppress expansion; in ral they only stop spaces separating and allow splices, so a leading `~` losing its meaning inside them has no justification when `'…'` already spells the literal.
- **`~` as a value in head position too, or a widened `$(~)`.** Either loses `~/bin/tool` for nothing `home` does not give, or adds a disjunction nobody would guess.

## Where

- `core/src/shell/builtins/ambient.rs`: the reads, with `builtin_env`; `core/src/shell/builtins.rs`: `BOUNDARY_BUILTINS` holds `env`.
- `core/src/shell/boot.rs`: `seed_host_env`; `core/src/shell/runtime/state/dynamic_env.rs`: `require_home`.
- `core/src/ir.rs`: `CompKind::Abbrev`; `core/src/path/abbrev.rs`: `Abbrev`.
- `core/src/syntax/lexer.rs`: `scan_double_quoted` reads a leading `~` as a splice; `core/src/elaborator.rs`: `variable_val` bakes `$SCRIPT`.
- `docs/SPEC.md` §3.6, §6.2 and §15.2.
