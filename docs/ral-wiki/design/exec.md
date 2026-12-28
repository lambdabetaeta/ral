# Exec: the one effect

**Running an external program is ral's one algebraic effect operation, with the operating system as its default handler; every other dynamic feature is a context, handler or observer of it.** A head such as `git` names an operation. Performing it is one step into the world that returns once, with `()` and some bytes written, or with a failure. What that step *means* is supplied separately: by the kernel, or by a handler the program installs over it.

## The principle

[[design/cbpv|Call-by-push-value]] divides terms into values, which *are*, and computations, which *do* ([[related/call-by-push-value|Levy]]). The principle says what the doing consists of.

- **The effect signature has one operation, `exec`.** A bare name that no value binding or argv builtin declares is an open name for it, whether or not a user handler reinterprets it ([[design/name-resolution|name-resolution]]).
- **The rest of the language does not touch the world on its own account.** `$name` dereferences a binding; a value never runs; bindings, the prelude and most builtins compute values ([[design/builtins|builtins]]).
- **Not every kernel call is an operation.** Structured queries (`list-dir`, `file-info`, `glob`), redirects and ral's own writes reach the kernel, but they are primitives of the shell, not open names: no handler can reinterpret them. The effect boundary is the external *process*, the `exec`/`wait` surface that defines a shell.
- **Handlers are a layer on top.** An external is an operation whether or not any frame reinterprets it. A handler is deep, self-masking and tail-resumptive: its returned value is substituted for the operation and the body resumes exactly once. There is no first-class `resume`: ral never *reifies* the continuation ([[design/effects-handlers|effects-handlers]], [[related/handlers-of-algebraic-effects|handlers-of-algebraic-effects]]).

The consequences live on their own pages:

- `grant` attenuates which programs may run and what they may reach ([[design/grant|grant]]);
- the check sits where the operation is performed, in process for what ral dispatches and in the kernel for what a child does ([[design/two-enforcers|two-enforcers]]);
- authority is dynamically scoped because a caller cannot know lexically which operations a callee performs ([[design/scoping|scoping]]);
- failure is the operation's exceptional outcome, not a `Bool` ([[design/failure|failure]]);
- the audit trail records each performance beside ral's own reads and writes ([[design/audit|audit]]);
- exarch's sandbox is a grant over this operation ([[design/exarch-architecture|exarch-architecture]]).

[[related/system-c|System C]] reads the same separation through capabilities as values; ral keeps authority dynamic.

## The operation

Write `Command` for `F^w Unit`, the producer grade of something that writes ([[design/capture|capture]]). The operation takes a program and an argument list and runs in an ambient context:

```text
exec : Program × List String → Command
context: cwd, env overrides, stdin, stdout, stderr, grant stack,
         cancellation scope, terminal access

⟨ exec p ws | κ ⟩ → ⟨ return () | κ ⟩                       exit status 0
                  → ⟨ ↯(process [program: p, failure: f], prov κ) | κ ⟩
                  → ⟨ ↯(launch cause, prov κ) | κ ⟩             launch refused (may have run)
                  → ⟨ ⇑ stop(c) | κ ⟩                        cancelled by cause c
```

A *failure* `↯` is an error record that `try` can catch; a *stop* `⇑` is an escape that no `try` sees. Exit codes and the observers of an ending are [[design/endings|endings]]; the failure record is [[decisions/261105_the-error-record|the error record]]; how each failure is classified is [[internals/an-external-end-to-end|an-external-end-to-end]]. **A successful performance returns `()`:** the exit status is not a value and the bytes are not the result. Bytes become a value only at a capture or a decoder ([[design/codecs|codecs]]).

## Which heads denote it

**A head's spelling decides whether it is looked up or goes straight to the operation** (`docs/SPEC.md` §6.2–§6.3).

| Head | Example | Consults | Reaches |
|---|---|---|---|
| bare name | `git status` | bindings, then the handler stack | the bundled tool of that name, else a `PATH` search |
| caret | `^git status`, `^"$dir/x" a` | nothing | the bundled tool of that name, else a `PATH` search |
| path | `./build`, `/usr/bin/env`, `~/bin/tool` | nothing | that file, anchored at the logical cwd: short for `^` before it |

- **`^` takes one text, the program's name, then the arguments** ([[decisions/261227_caret-runs-a-text|caret-runs-a-text]]). A text with a path separator is a path; any other is a bare name. It is never split or globbed. With no `HOME`, `~/bin/tool` is `~`'s own error.

- **The lookup order for a bare name is [[design/name-resolution|name-resolution]]'s.** `^` heads, path heads among them, skip bindings and the whole handler stack, argv builtins included, so `^echo` is the system's `echo`. They remain subject to the grant.
- **A bundled tool wins over a host file of the same bare name**, and `^` does not change that: `^ls` is the bundled `ls`; only a path reaches `/bin/ls`. A bundled tool is a child process like any external, so it shares an external's pipes, failures, audit and confinement ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]]).
- **Dispatch to an arm does not itself launch a process.** If the arm forwards, its command resolves under the visible handler prefix ([[design/effects-handlers|effects-handlers]]) and uses the caller's ambient execution context ([[design/scoping|scoping]]). Audit records what the arm does, not a process launch for the intercepted call. A handler cannot widen the head's argument gate: `ls [1, 2]` is refused even when `ls` is handled (`docs/SPEC.md` §6.3).

## Inputs

- **Argv is words.** The argument list is a list of strings, one word each; nothing is split, globbed or re-lexed ([[design/words|words]]). Values that are not words are refused at an external name, handled or not, by one declaration read by the checker and by the spawn ([[invariants/exec-argv-is-words|exec-argv-is-words]]). Arguments play no part in authority: an admitted program runs with any arguments.
- **The program is judged before it is looked at**, and ral runs exactly the object the judgment admits ([[internals/exec-judgment|exec-judgment]]). The kernel then enforces a projection of the same table on the child ([[internals/confined-launch|confined-launch]]).
- **The cwd and environment are the shell's own.** `within [dir: …, env: …]` sets them for a body's extent ([[design/scoping|scoping]]). The cwd reaches the child as its working directory and `PWD`; `OLDPWD` is removed. Overrides lie over the inherited environment, and the bare-name search reads the overridden `PATH`. Under a restrictive grant the dynamic-loader variables are stripped ([[invariants/no-loader-variable-reaches-a-confined-child|no-loader-variable-reaches-a-confined-child]]). No shell writes its process's cwd or environment ([[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]]).
- **The streams are ral's stream values, lowered onto the child's three descriptors at the spawn** ([[invariants/redirects-are-the-three-standard-streams|redirects-are-the-three-standard-streams]]). Stdin is the terminal, a pipe, a file, a here-string or empty; stdout and stderr are the terminal, a pipe, a file or a buffer ral pumps (capture, audit tee, worker). A command whose output ral pumps sees no terminal.
- **Every performance runs under the current scope node**, and its wait reads that scope between slices; a cause in force starts a teardown ([[internals/cancellation|cancellation]]). A deadline is a scope cancelled with `TimedOut`; core arms one only for a host's requested run wall. ral has no timeout form: the bundled `timeout(1)` is an ordinary program whose exit 124 is the failure `exited 124`, not a stop.

### The terminal is authority

**A child is handed the terminal only through the session's lease** ([[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]).

- A host requests terminal access per run: the REPL and batch lease it, exarch denies it. A lease exists only if ral owned the foreground at startup.
- A command's placement follows from who owns its group: a pipeline stage joins its owner's group; a session command with a permit leads a fresh group lent the foreground, wherever its output goes, as in every shell: a program asks on `/dev/tty` whatever its streams are. Without a permit it shares ral's group (interactive) or leads a headless session (not). A headless session reads EOF where a startup terminal would be.
- **A refused handoff refuses the command, a pipeline as a lone command.** EOF in its place would let `cat | wc -l` succeed silently where `cat` alone fails, and would leave every stage in a background group, where `less` in `git log | less` cannot read the terminal it opens.
- ral has no job control: the reaper answers every stop with `SIGCONT`, so Ctrl-Z suspends nothing ([[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]]). Only a terminal ral lent can turn a key into a cancellation ([[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]]).
- Windows has no terminal handoff: the members of a pipeline share the console and are supervised as one Job Object.

The handoff and its refusal are [[internals/an-external-end-to-end|an-external-end-to-end]]'s.

## Modes

**Every mode performs the same operation; modes differ only in the context they supply.** Each runs the same three stages (prepare, start, ending) of [[internals/an-external-end-to-end|an-external-end-to-end]].

- **A plain command** runs, waits and classifies its end.
- **A pipeline stage.** Only an external is a process; every other stage is a thread of ral's own process ([[decisions/260902_stages-are-threads|stages-are-threads]], [[design/pipelines|pipelines]], [[internals/pipeline-execution|pipeline-execution]]).
- **A captured command.** `let x = cmd` binds what `cmd` writes ([[design/capture|capture]], [[internals/output-capture-and-detachment|output-capture-and-detachment]]).
- **A redirected command.** The child writes or reads the file itself; no bytes pass through ral.
- **Under `audit`.** Both streams are teed, so every pipeline stage becomes a thread ([[design/audit|audit]]).
- **Inside a worker.** `spawn { … }` runs in a child shell with empty stdin, buffered output, no terminal lease and headless groups ([[internals/workers|workers]]).
- **Detached.** `detach description program args` is a Unix builtin that launches the program as `^$program` would, with null streams, and surrenders ownership so the process outlives the session. A grant in force when it is born confines it for life ([[decisions/260727_detach-under-a-grant|detach-under-a-grant]]).
- **In a guest command domain.** Under synod a kept command lives in a cgroup only it may kill; what outlives the command passes to the session ([[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]]).
- **A host hook.** The REPL's external editor runs as `^program args…`, for a host holding no syntax. Every other hook reaches exec only by evaluating ral code.

## Confined launch

**A restrictive grant confines each external at its own spawn**, when its projection has something to enforce: a restricted filesystem, an offline network, a withheld GPU, or an exec table the kernel can render. On macOS the trampoline enters Seatbelt and becomes the program, or supervises it if it has a terminal ([[internals/seatbelt-profile|seatbelt-profile]]); on a Linux host it runs inside `bwrap` and supervises the program ([[internals/linux-envelope|linux-envelope]], [[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]]). In the guest, every command runs under the guest jail, with an additional exec layer for projected commands ([[internals/the-guest|the-guest]]). On Windows the child runs under an AppContainer token ([[internals/windows-appcontainer|windows-appcontainer]]). The mechanism is [[internals/confined-launch|confined-launch]].

## A process's obligations

**Four obligations are separate, and ral meets each only as far as the platform allows** ([[related/process-lifetime-domains|process-lifetime-domains]]).

- **Identity: the operation addresses the original kernel object.** Met on every host: no number signals anything. A child is signalled through its unreaped watch, a group through a handle holding the group's witness (an unreaped leader, a pidfd on a confined payload's leader, a Job Object) ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]). A kept confined launch therefore needs Linux 6.9.
- **Containment: descendants cannot leave the owner's termination domain.** Not met on a host. A native process group is a signal set, not a boundary: a descendant that leaves it outlives the command. A Linux envelope's PID namespace and a Windows Job Object contain what their members fork, but no host mechanism examined closes admission against the user's own uid. Met in the synod guest, where payloads run under a separate uid inside a root-owned cgroup.
- **Completion: the owner knows its domain holds no live process.** Met in the guest, which reads the cgroup's `populated 0`. Elsewhere ral knows the leader exited and the output reached EOF, which prove less.
- **Owner-failure cleanup: something acts if ral dies.** Met in the guest by init. On a host it is partial: a kept Linux envelope is tied to ral by bwrap's `--die-with-parent`, a Windows Job dies with its last handle, and macOS has no mechanism.

A command's populated domain passes to its session, whose end kills it, and only a top-level `detach` outlives a session ([[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]]).

## Endings

**The operation ends in one of three ways: it returns, it fails with a reason, or it is stopped by a cause.** A failure is data to `try`; a stop is an escape owned by a scope ([[design/endings|endings]], [[design/failure|failure]]).

- **A death is a cancellation exactly when it is by a signal of a cause in force.** Any other signal is the program's own `signaled s`; an exit is never a signal ([[invariants/a-death-is-a-cancellation-only-by-its-causes-signal|a-death-is-a-cancellation-only-by-its-causes-signal]]).
- **A failure to start is blamed by where it arose**, never by `errno` ([[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]]).
- **A grant refusal is a typed `denied` reason, not a process failure**: the program was never looked at, and the refusal reveals nothing about the file.
- **A pipeline forgives one death:** a stage's death attributed to its reader-gone cut ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).
- **A worker's boundary converts its own stops** to the failures `await` and `poll` report ([[internals/workers|workers]]).

## See also

[[design/cbpv|cbpv]], [[design/name-resolution|name-resolution]], [[design/effects-handlers|effects-handlers]], [[design/grant|grant]], [[design/pipelines|pipelines]], [[internals/exec-judgment|exec-judgment]], [[internals/confined-launch|confined-launch]], [[map/core/process|process]], [[related/call-by-push-value|call-by-push-value]], [[related/system-c|system-c]]; `docs/SPEC.md` §5.3, §6.2–§6.5, §7, §10, §11.7, §12.3.
