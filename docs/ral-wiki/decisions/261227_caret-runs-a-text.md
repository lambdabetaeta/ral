---
status: active
verified_at_commit: f67949e32
verified_at_date: 2026-12-28
anchors: [Head::Program, CommandWord::Program, Comp::forces_nothing, Resolution::Program]
---

# `^` runs the program that a text names

**ral has one way to run a program named by a text: `^`, one `String`, then the arguments; a path at the head is short for it.**

## Context
A plain name after `^` cannot spell a path with a space, nor a computed one, and going through `env` hides the program from the audit and the grant.

## Decision
`^` takes any atom, typed `String`, never split or globbed, and looks it up by its text: with a separator a path, else bundled, then `PATH` ([[design/exec|exec]]). Where the lookup happens in a pipeline is [[design/pipelines|pipelines]]'s.

## Rejected
- **A quoted word at the head runs.** A written string would mean two things by where it stands.
- **The type `word`, as for arguments.** A program's name is text.

## Where
`Head::Program` (`core/src/syntax/ast.rs`); `CommandWord::Program`, `Comp::forces_nothing` (`core/src/ir.rs`); `Resolution::Program` (`core/src/shell/exec/resolve.rs`).
