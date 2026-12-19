---
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [check_exec, check_exec_name, check_flag, Admitted, GrantStack, Grant, Baseline, region, rules, SandboxProjection, KernelRules, Confinement::of]
---

# Capability enforcement: one model, two enforcers

**A grant is data read by two enforcers, an in-process guard for what ral does and an OS projection for what a spawned program does, both folded from one stack of layers whose meet never flattens them.** [[design/grant|grant]] states the lattice and [[design/two-enforcers|two-enforcers]] argues why there are two; this page says how a check runs. The files are mapped in [[map/core/authority|authority]] and [[map/core/sandbox|sandbox]].

The mechanisms are [[internals/path-judgment|path-judgment]], [[internals/exec-judgment|exec-judgment]], [[internals/holding-a-deny|holding-a-deny]], [[internals/linux-envelope|linux-envelope]], [[internals/confined-launch|confined-launch]], [[internals/seatbelt-profile|seatbelt-profile]] and [[internals/the-guest|the-guest]].

## The guard reads a stack

**The guard reads a `GrantStack` and returns domain data, never runtime control flow.** The `check_*(&GrantStack, …)` functions in `authority::guard` fold every layer, not just the top one. A refusal is a portable `Denial`: the refused request and its typed cause. `shell/runtime/state/checks.rs` supplies the control flow: `Shell::refused` and `exec_refused` record the selected denial once, then construct `Reason::Denied`. The runtime also supplies a `Baseline`: the resolved system read paths, ral's image for bundled-tool reads, and the boot-pinned identities protected from writes. The entry points are:

- `check_exec`, which returns the `Admitted` token every launch needs; only `GrantStack::admit` mints one ([[invariants/nothing-launches-unjudged|nothing-launches-unjudged]]).
- `Shell::locate` and its siblings (`locate_dir`, `locate_existing`, `locate_if_admitted`), which every read and open goes through. Each walks the name, then `GrantStack::judge` takes the transcript and returns the handle vouched for the operation. A probe of a name the walk found nothing at is judged on the name, so a denied absent name reads as denied. Heads are judged the same way, by `check_exec_name`, before any kind or error is disclosed.
- the verbs of `editor` and `shell`: one `Flag`, checked by `check_flag` through `Shell::check`.
- on the sandbox's side, `SandboxProjection::of`, the part of the policy the OS can render, folded from the same tables.

## The fold keeps the layers apart

**A judgment combines what each layer says about *this* access. It never flattens the layers into one frame.** A `Grant<Resolved>` is a layer and the `GrantStack` is their meet. Every judgment is evidence, a pair of Booleans (positive, negative); `↓` closes it to permit or refuse once, at the boundary that enforces ([[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]]). A layer reads its own prefixes and the run places of the exec meet over itself and the layers beneath it, so pushing a layer appends a conjunct and changes none beneath it.

There is no meet of two layers into a layer, because authored exec keys are not closed under intersection: a bare key means whatever file the decoding env's `PATH` finds. So a layer is resolved where it is frozen (`Grant::freeze`, the one freeze, behind the one parser), and the fold meets what it holds ([[design/capability-freeze|capability-freeze]]).

- `rules` meets every layer's exec table for each question.
- `region` folds every layer's tables for one operation into a `Table<FsAllow, FsDeny>` and meets those. A read takes each layer's read and write allowances (writing reads) and its run places, then joins the system reads `Baseline` supplies.

Both are a `Table`, whose meet is the pointwise law `⟦a ∧ b⟧ = ⟦a⟧ ∧ ⟦b⟧` ([[design/authority-tables|authority-tables]]).

- A dimension a layer omits restricts nothing; a dimension it states only narrows ([[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]]).
- An exclusion beats every allowance ([[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]]).
- Extension happens once, before the first push: `Grant<Resolved>::extend` takes a `Fragment`, which can never be pushed ([[invariants/an-extension-never-removes-authority|an-extension-never-removes-authority]]).

**Activation is denotational** ([[design/authority-tables|authority-tables]]). Resource limits, process budgets, loader-variable scrubbing, the projection and exarch's credential layer all read `GrantStack::is_restrictive`; when no layer restricts, `SandboxProjection::of` answers nothing and a host child spawns directly.

## Guard and projection read one fold

**For host filesystem projections, guard and sandbox read one fold and judge it on different evidence.** `region` meets each layer's table for the operation: the allows meet and the exclusions join. A read then joins the system reads in `Baseline` after the meet, so only a `deny` removes them. They are host state, resolved once where the `Runtime` is built and passed to every reader; no stack holds them and no wire carries them.

- The guard folds the stack's resolved layers on every check and asks `withheld`, which cites an exclusion that applies or a missing allowance.
- The sandbox folds once at spawn, when it writes the profile. Every allowance renders as its resolved real position and nothing else; an exclusion renders from the resolved real paths its walk held, never from the text as written. A backend refuses a launch whose frozen allowance has been redirected rather than follow it.
- The projection takes its denies from the read region alone: both regions hold the same exclusions, and a disk change between the two folds can only drop a write allow, which fails closed.
- The projection never carries an allow beneath an exclusion (`live()`). Such an allow is dead, and must never reach a backend whose primitive puts explicit allows before inherited denies, as a Windows ACL does. A Windows launch whose fs region holds the universal prefix is refused before anything is stamped.

**The kernel is handed the same exec table.** Its rules are `ExecRules::for_kernel` of the stack's table, joined with *support*, and it reads the same read region, run places included ([[invariants/the-kernel-admits-no-program-the-guard-refuses|the-kernel-admits-no-program-the-guard-refuses]]). Support is what the kernel shows beyond the policy so a launch can start:

- the platform floor and the live support set (carriers, the Linux linker candidates), each with the reads its loading needs ([[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]]);
- on Linux, the pinned bwrap and ral binaries, bound read-only at their own names, so runnable wherever exec is unrestricted ([[design/sandbox-limits|sandbox-limits]]);
- the macOS base profile's ambient allowances (the root's own entry, the timezone database, the discard and terminal devices) and the Linux envelope's private `/tmp`, `/dev` and `/proc`, none of which is the host's.

No backend adds an exception to an authored exclusion: a policy that relied on a carrier, linker, exact file or deeper directory reopening an exclusion fails, and the refusal says an allowance cannot override an exclusion. Where guard and kernel can still differ is [[design/sandbox-limits|sandbox-limits]].

## What each platform holds

| | guard | Linux host | macOS | Windows |
|---|---|---|---|---|
| `fs` | ral's own reads and writes | bwrap mounts | Seatbelt profile | AppContainer token with capability SIDs |
| `exec` | every head, before the spawn | Landlock `Execute` ruleset | Seatbelt `process-exec` clauses | none: the guard alone |
| `net` | none: ral dispatches no network operation | `--unshare-net` | omitted network rules | withheld network capabilities |
| `gpu` | none | no GPU node in the envelope's `/dev` | omitted IOKit, Metal and cache rules | not withholdable: projects as left on (`WITHHOLDS_GPU`) |

Where a platform has a mechanism for a restriction a grant states but the host cannot build it, the launch is refused rather than run wider; where a platform has none (Windows `exec`, `gpu`), the gap is declared in [[design/sandbox-limits|sandbox-limits]]. On Linux the first two rows below are *promises*: a bwrap that builds no envelope, lacks descriptor mounts or mounts through a symlinked destination, or a kernel without Landlock under an exec opinion, refuses with `sandbox confinement unavailable`. The rest are invariants of being under an envelope at all, applied where the host can build them and never a reason to refuse:

| | held by | where the host lacks it |
|---|---|---|
| `fs` prefixes and `deny` masks | bwrap mounts of handles ral opened without following a symlink; each mask at every name a bind shows the denied path ([[decisions/261006_the-envelope-mounts-by-handle|the-envelope-mounts-by-handle]]) | refused |
| `exec` path, a deny inside an allowed directory included, over the tree at launch | Landlock ruleset lowered against the binds ([[internals/exec-judgment|exec-judgment]]) | refused |
| `exec` bare-name veto under a trusted write | the guard | the guard stands alone |
| die with parent, new session, no core, the seccomp deny-set | bwrap and the payload's pre-exec hook | applied where possible |
| private ipc and uts; the payload's own cgroup tree, pid table and ptys | namespaces, a re-rooted cgroup mount, a fresh `/proc`, `--dev` | ipc and uts are never refused; without the cgroup or pid namespace the payload sees the ambient tables; without devpts it allocates no pty |

- **macOS has no stacking.** Landlock layers inside the envelope; Seatbelt profiles do not stack, and a process already inside one cannot enter a second. A launch from a confined runner under a restricting grant is refused as already confined, never run under the wider profile it already has.
- **The process budget** is part of the launch where the platform has one ([[invariants/a-process-limit-binds-before-the-child-runs|a-process-limit-binds-before-the-child-runs]]).
- **An absent deny name** on Linux has no mask, since making its mountpoint would touch the host; ral's guard holds it alone ([[internals/holding-a-deny|holding-a-deny]], [[invariants/a-sandbox-never-creates-a-host-name|a-sandbox-never-creates-a-host-name]]).

## Confinement is per command

**Confinement is applied to each external command, never by re-running the grant body** ([[design/two-enforcers|two-enforcers]]). `Command::prepare` asks `Confinement::of` for one admitted child's confinement: on a Linux guest engine the process-global guest jail ([[internals/the-guest|the-guest]]), else the stack's projection, else none; a projection is then rendered by the platform's launcher ([[internals/confined-launch|confined-launch]]).

- Each command is its own launch: two commands under an active projection run in two envelopes, each rendered from the filesystem as it then stands.
- A bundled tool is admitted as a command head and re-executed as a child under the same confinement ([[design/builtins|builtins]], [[invariants/ral-is-one-executable|ral-is-one-executable]]).

exarch reuses this boundary: an agent's engine holds host-installed session layers on the same stack ([[design/exarch-architecture|exarch-architecture]]). `docs/SPEC.md` §12.
