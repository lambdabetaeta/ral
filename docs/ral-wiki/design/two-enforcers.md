# Two enforcers

**The in-process guard is authoritative over what ral dispatches and the OS sandbox over what a child does on its own; neither alone is sufficient, and the projection never permits what the guard refuses.** A grant is data ([[design/grant|grant]]); one question decides which enforcer reads it: does ral perform the operation, or does a spawned process perform it on its own?

- The *guard* is a sharp judge over objects. It sees the exact program, the object a path's walk reached and the verb requested, and rules on each request as it arrives, against the whole stack.
- The *sandbox* is a blunt sentry over names. It sees only what the kernel sees: paths, inodes and syscalls. It cannot be asked a follow-up, and it is handed a flat list once, at spawn.

[[internals/capability-enforcement|capability-enforcement]] narrates how each runs; this page argues why both exist.

## Why the guard alone is not enough

- **It is blind after the spawn.** Once ral starts `sh`, the guard's work is done: `sh` may read, write and re-exec freely. Confining that needs the kernel.
- **Some dimensions have no guard.** ral dispatches no network operation and no GPU access, so `net` and `gpu` are held by the sandbox alone.
- **Bundled tools are children.** A bundled tool runs as a re-exec of ral's image ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]]), so its own reads and writes are the kernel's to confine, like an external's.

## Why the sandbox alone is not enough

- **It never sees ral's own operations.** Structured reads and writes, redirects and globbing are performed by the evaluator, not by a child.
- **It is coarser than the grant.** It renders a path rule list; it never sees which bundled tool a re-exec of ral runs, nor a bare-name veto under a writable directory. Delegating exec to the OS would coarsen the grant silently.
- **It is uneven across platforms.** Windows has no kernel exec filter, and inside the synod guest the kernel half is the guest machine and a per-command jail, not a per-grant projection ([[design/guest-machine|guest-machine]], [[internals/the-guest|the-guest]]). The guard is the semantic floor that makes `grant` mean one thing everywhere; the kernel tightens where it can.
- **Its refusals are opaque.** An exec or fs refusal is typed data that names the layer and what it withheld, and reaches the audit trail ([[design/audit|audit]]); a sandbox refusal is `EPERM` after the fact.

## Grant evaluates in process

**`grant` is a meet in the evaluator, not a process boundary.** Its body runs in the caller's process; ral confines only the external children it admits. A sandbox constrains a process tree, so it wraps the one untrusted thing ral is about to run, never the interpreter. Hence every filesystem effect is either judged in process or performed by a confined child, with no third path ([[invariants/a-file-effect-is-judged-or-sandboxed|a-file-effect-is-judged-or-sandboxed]]). Confinement engages only when a child is spawned: ``grant [net: `offline] { … }`` that runs no external does not fail closed.

## Live judgment and projection

**Authority takes three forms, and the combined permission of a stack is a judgment, not a smaller rule.**

- The *grant value* is the rule an author writes: silent where it says nothing, spelled as positions-to-be ([[design/capability-freeze|capability-freeze]]).
- The *live judgment* answers one request against the whole stack. It cannot be precomputed into a rule: a bare name means whichever file `PATH` finds, a program is judged by the file that will run, and a path means nothing until its links are resolved against the live disk. The fold over every layer is what guarantees a verdict weighed against all of them ([[decisions/260605_witness-collapse|witness-collapse]]).
- The *projection* is the flat list the sentry can read, folded once at spawn from the same tables: every allowance as its resolved real position, every exclusion as the objects its walk held, plus the support a launch needs (carriers, the linker; [[decisions/261004_exec-carriers|exec-carriers]]).

Handing the flat list to the judge discards its precision; asking the sentry to read the live rule is impossible. So the forms stay apart.

## Agreement

**The projection never permits what the guard refuses** ([[invariants/the-kernel-admits-no-program-the-guard-refuses|the-kernel-admits-no-program-the-guard-refuses]]). Both read the same tables; they differ in when the fold runs (per check against the live walk, or once per spawn) and in how an exclusion is matched.

- Every enforcer locates an exclusion by asking the exclusion ([[invariants/an-exclusion-is-located-in-one-vocabulary|an-exclusion-is-located-in-one-vocabulary]]); no backend keeps a second copy of where a deny lies.
- Each fs deny is read from disk once per Linux launch, and bwrap and Landlock both take that reading ([[invariants/a-deny-is-read-once|a-deny-is-read-once]]).
- A deny holds under every spelling some filesystem gives its name, an allowance under the name as stored ([[internals/name-identity|name-identity]]); a deny must also survive the filesystem moving around it ([[internals/holding-a-deny|holding-a-deny]]).
- What is judged is the object, not the name: a guard that judged a string and let the caller re-walk it would have two walks, and whatever differs between them is unjudged ([[internals/path-judgment|path-judgment]], [[internals/exec-judgment|exec-judgment]]).

## The enforcers are not the body's to rewrite

The pinned launchers are closed to a confined child by a read-only bind and to ral by the guard ([[invariants/no-write-reaches-a-pinned-binary|no-write-reaches-a-pinned-binary]]). ral's own binary is otherwise an ordinary file ([[invariants/rals-binary-is-an-ordinary-file|rals-binary-is-an-ordinary-file]]).

## Boundary

**The guard is authority over dispatch, not confinement of children; pairing it with the sandbox is the design.** What neither enforcer holds is listed once, in [[design/sandbox-limits|sandbox-limits]]. exarch reuses this boundary unchanged ([[design/exarch-architecture|exarch-architecture]]); the per-platform guarantees and the contract between guard and kernel are in [[internals/capability-enforcement|capability-enforcement]]. SPEC §12.
