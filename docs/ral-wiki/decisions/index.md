---
title: Decisions
---

# Decisions — why it changed

Chronological within a topic.

## Language and types

- [[decisions/260811_case-is-syntax-try-is-not|case-is-syntax-try-is-not]] — The arms of a `case` are syntax, so every alternative is visible to the checker and exhaustiveness is static; `try` keeps a first-class handler.
- [[decisions/260819_diagnostics-are-a-builtin|diagnostics-are-a-builtin]] — A message to the human is its own act, `warn`, not standard output pointed elsewhere, so `1>&2` is refused in the lexer.
- [[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]] — A boundary admits a decoded value against the type the checker solved at its call; it never converts, and its result is data.
- [[decisions/260930_operators-are-kinded|operators-are-kinded]] — A type variable carries a kind on the chain `number ⊂ numeric ⊂ scalar ⊂ nonunit ⊂ data ⊂ any`, and each operator states its kind; there are no dictionaries.
- [[decisions/260930_recursion-is-guarded-by-data|recursion-is-guarded-by-data]] — A recursive type must pass through a list, map, record or variant: binding a variable to a structure that reaches it through `U`, `→`, `F` and `Handle` alone is refused.
- [[decisions/260930_redirects-are-bindings|redirects-are-bindings]] — A redirect list binds each of stdin, stdout and stderr at most once, position-free, and one interpreter, `redirect::open` and `settle`, serves every shape that carries one.
- [[decisions/261005_ambient-reads-are-builtins|ambient-reads-are-builtins]] — Ambient state is read by builtins (`cwd`, `env`, `args`, `user`, `home`, `nproc`), `$NAME` is always a lexical variable, and `~` at a word's start abbreviates `home`.
- [[decisions/261206_single-pass-graph-hm|single-pass-graph-hm]] — Type inference is one syntax-directed pass over a ranked first-order union-find graph, with binding modes and call splits chosen eagerly.
- [[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]] — A command and a computation that returns `()` both return `()`, yet a `let` binds them differently, so a grade on `F` tells them apart.

## Core and hosting

- [[decisions/261027_the-login-environment-is-the-posix-profiles|the-login-environment-is-the-posix-profiles]] — A Unix interactive login adopts the environment `/bin/sh -l` builds from `/etc/profile` and `~/.profile`, then sources the rc; ral has no profile of its own.

## Processes, pipelines and cancellation

- [[decisions/260902_stages-are-threads|stages-are-threads]] — A ral-written pipeline stage is an OS thread over a cloned shell; only an external is a process, and a pipeline's externals share one process group the shell is not in.
- [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]] — A stopped child is resumed at once by whoever waits on it, one rule on every platform; ral has no job control, and background work is `spawn`.
- [[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]] — Pipeline reader exit is not a cut: write evidence justifies a cut, and forgiveness requires attribution to that stage.
- [[decisions/261020_gather|gather]] — A frame owns the workers born under it through one mechanism, the brood, which `gather` gives syntax; `await` is the handle's block run at the await.

## Authority and sandboxing

- [[decisions/260730_path-derived-capability-sids|path-derived-capability-sids]] — Superseded: a Windows fs grant as a capability SID stamped on the granted folder.
- [[decisions/260906_landlock-exec-layer|landlock-exec-layer]] — The trampoline enters Landlock inside bwrap on a Linux host or beneath the guest jail, which scopes every command.
- [[decisions/260906_seccomp-is-a-typed-deny-set|seccomp-is-a-typed-deny-set]] — One typed seccomp deny-set compiles to BPF and names the calls it kills for the `SIGSYS` hint.
- [[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]] — A grant's envelope confines process identity and lifetime as well as the filesystem and network, on every projection, wherever the host can build the namespaces.
- [[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]] — Fs and exec authority is a PBel policy: Belnap evidence composed pointwise and closed only at enforcement; an exclusion beats every allowance.
- [[decisions/261012_grant-surface-is-typed|grant-surface-is-typed]] — A grant is a record of tagged values, so a misspelling is a type error before the program runs and the decoder parses no string.
- [[decisions/261013_the-image-is-not-pinned|the-image-is-not-pinned]] — The launcher execs the real path the guard judged and pins no descriptor on the image; the window before `execve` is a declared limit, subsumed by pre-placement.
- [[decisions/261021_one-path|one-path]] — Every path ral judges is the path of an object its own walk opened, and every operation on it goes through that walk's handle.
- [[decisions/261229_windows-holds-paths-ral-holds-folders|windows-holds-paths-ral-holds-folders]] — On Windows each launch hands Windows a list of paths, and ral holds the listed places until the launch's last program has ended.

## Synod and the guest

- [[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]] — Synod is its own crate over exarch as a library and the shared `desktop` crate: not a fork of exarch and not a `--profile` inside it.
- [[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]] — On Windows synod boots its guest in an unprivileged `openvmm.exe` on the Windows Hypervisor Platform under the user's own token: no service, no elevation, no VHD.
- [[decisions/261125_hot-shared-folders|hot-shared-folders]] — The machine boots with no folder; every folder is mounted and withdrawn while it runs, withdrawal is certified by a non-lazy guest unmount, and doubt ends the machine.

## exarch

- [[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]] — In the guest `apt install NAME…` is the engine's: root in the jail, by package name alone, writing only where packages do; the office machine keeps no list of programs.
- [[decisions/261225_a-bare-word-is-text|a-bare-word-is-text]] — A plain word is its own text, and a number is written in `$[…]`.
- [[decisions/261230_a-board-for-what-agents-say|a-board-for-what-agents-say]] — An exarchate has one message board, a SQLite file beside its log: the board holds what was said, the log who was told and what was paid.
- [[decisions/261221_one-log-per-exarchate|one-log-per-exarchate]] — One log and judge preserve cross-agent decisions at every surviving prefix and permit recovery without replaying work.
