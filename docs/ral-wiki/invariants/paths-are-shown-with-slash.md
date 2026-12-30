# Paths are shown with a forward slash

**Every path value and ordinary path display is `/`-separated on every host: `C:/blah/bleh`, `//server/share/x`, `src/x/f`.**

## Why

A script's `glob` or `cwd` then yields the same string on every host, so a test or a prompt need not know the host, and a printed path pasted into a `"…"` literal is not corrupted by escapes (`C:\new`). Input reads either separator, so nothing is lost. `shown` is display only: it is not injective, so a path that must travel as text is `to_text`, which refuses what `shown` would lose. So a name read from disk and handed back denotes the file it came from: `list-dir`, `file-info` and `glob` refuse a name that is not UTF-8, and `glob` spells a relative match that would read as an option with `./`. One named like an abbreviation (`~`, `xdg:config`) needs none: a `String` is never expanded.

- Ordinary display may simplify a droppable Windows namespace head; a head only the OS can read literally (`\\?\UNC\…`, `\\.\pipe\…`) is shown as given. A grant's written form, including the spelling quoted in a refusal, keeps the frozen namespace head and folds separators only where reversible.
- Exception: a native operand in an error is quoted once with `text::quote_native`, keeping invalid bytes distinct.
- **For a person's eye alone the home folds to `~`**, by `abbreviate_home`: in ral's window title, the session card, `/export`'s and a long copy's note, the `Record:` line of a window that ends, the questions about a config file, and the apps' folder labels, where the home itself keeps its name. `shown_at_home` folds this machine's home, so it takes a path of this machine only: the session card is made by the exarchate, where its files are, and a window on one elsewhere folds none of its paths. A value, a log line, an error, a grant, a line of `exarch list`, and the transcript's account of what an agent touched stay whole, since a program, an agent or another machine may read them. `cwd` is whole, so a prompt says `!{abbreviate-home !{cwd}}`.
- A path handed to the OS (`PWD`, sandbox rules, DACL calls, matching) stays native.

## Where

- `shown`, `to_text`, `fold_for` (`core/src/path/show.rs`); `abbreviate_home`, `shown_at_home` (`core/src/path/abbrev.rs`); `GrantSpelling::slashed` (`core/src/path/forms.rs`).
- `clippy.toml` bans `Path::display`, `Path::to_str`, `Path::to_string_lossy`, `OsStr::to_str` and `OsStr::to_string_lossy`; a native conversion is a typed site ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]).

## See also

[[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]], [[map/core/path|map: path]].
