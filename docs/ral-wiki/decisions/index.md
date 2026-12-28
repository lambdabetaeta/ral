---
title: Decisions
---

# Decisions — why it changed

Chronological within a topic.

## Language and types

- [[decisions/260606_cacheless-module-loader|cacheless-module-loader]] — `use` carries no cache: a module is re-read and linked at every check, so what a program runs is what its sources say now.
- [[decisions/260608_raw-delimiter-near-miss|raw-delimiter-near-miss]] — A `#`-run followed by a quote is a hard lex error in value position; after a separator it stays a comment that a later dangling quote's diagnostic cites.
- [[decisions/260811_a-coercion-is-syntax|a-coercion-is-syntax]] — A term the checker inserts is kernel syntax that no session can rebind; only what the user writes is theirs to redefine.
- [[decisions/260811_case-is-syntax-try-is-not|case-is-syntax-try-is-not]] — The arms of a `case` are syntax, so every alternative is visible to the checker and exhaustiveness is static; `try` keeps a first-class handler.
- [[decisions/260812_exec-boundary-gated-statically|exec-boundary-gated-statically]] — The checker refuses a non-word argv argument whose type is resolved when the unit closes, from the declaration the spawn reads; type variables and spreads wait for the run.
- [[decisions/260819_diagnostics-are-a-builtin|diagnostics-are-a-builtin]] — A message to the human is its own act, `warn`, not standard output pointed elsewhere, so `1>&2` is refused in the lexer.
- [[decisions/260909_expression-block-is-a-lexical-mode|expression-block-is-a-lexical-mode]] — `$[…]` is a lexical mode in which operator spellings are tokens; its operands are ordinary atoms, its operators plain `Ast` variants, and the block leaves no node.
- [[decisions/260925_within-dir-is-local-state|within-dir-is-local-state]] — `within [dir:]` is the local-state handler for the one working-directory cell; `cd` is its set.
- [[decisions/260926_a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]] — A thunk value is its term paired with the environment restricted to the names the term mentions, restricted at formation; computation closures stay unrestricted.
- [[decisions/260930_a-binding-shadows-a-command|a-binding-shadows-a-command]] — `let dd = …` shadows the command `dd` lexically at every scope, `^dd` reaches the binary, and resolving a bare head reads no host state.
- [[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]] — A boundary admits a decoded value against the type the checker solved at its call; it never converts, and its result is data.
- [[decisions/260930_a-let-generalises-what-is-not-weak|a-let-generalises-what-is-not-weak]] — A `let` generalises every variable of its result type neither free in the environment nor weak; there is no value restriction, as ral has no reference cells.
- [[decisions/260930_operators-are-kinded|operators-are-kinded]] — A type variable carries a kind on the chain `number ⊂ numeric ⊂ scalar ⊂ nonunit ⊂ data ⊂ any`, and each operator states its kind; there are no dictionaries.
- [[decisions/260930_recursion-is-guarded-by-data|recursion-is-guarded-by-data]] — A recursive type must pass through a list, map, record or variant: binding a variable to a structure that reaches it through `U`, `→`, `F` and `Handle` alone is refused.
- [[decisions/260930_redirects-are-bindings|redirects-are-bindings]] — A redirect list binds each of stdin, stdout and stderr at most once, position-free, and one interpreter, `RedirectState`, serves every shape that carries one.
- [[decisions/261005_ambient-reads-are-builtins|ambient-reads-are-builtins]] — Ambient state is read by builtins (`cwd`, `env`, `args`, `user`, `home`, `nproc`), `$NAME` is always a lexical variable, and `~` at a word's start abbreviates `home`.
- [[decisions/261102_a-written-key-is-a-name|a-written-key-is-a-name]] — How a key is written decides what it reads: a written name a record field, a whole number a list element, a computed string a map value.
- [[decisions/261102_the-checked-ir-is-the-calculus|the-checked-ir-is-the-calculus]] — The checked IR has the CBPV partition: control is syntax, value operations are primitives, and shell interpretation is a separate layer.
- [[decisions/261227_caret-runs-a-text|caret-runs-a-text]] — ral has one way to run a program named by a text: `^`, one `String`, then the arguments; a path at the head is short for it.
- [[decisions/261105_the-error-record|the-error-record]] — A failure is one reason and one provenance; its message and code are projections, and a program reads only the projection.
- [[decisions/261111_a-guard-acquires|a-guard-acquires]] — `guard ACQUIRE BODY RELEASE` owns acquisition and release as one shielded extent; release observes the body's ending but cannot consume it.
- [[decisions/261206_single-pass-graph-hm|single-pass-graph-hm]] — Type inference is one syntax-directed pass over a ranked first-order union-find graph, with binding modes and call splits chosen eagerly.
- [[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]] — A runtime value is evaluated semantic data where only thunks carry an environment, a builtin is a bare descriptor, and the CEK machine steps ⟨M, ρ | K⟩, delivering every value and failure to K at once.
- [[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]] — A command and a computation that returns `()` both return `()`, yet a `let` binds them differently, so a grade on `F` tells them apart.

## Core and hosting

- [[decisions/260610_evaluator-runtime-split|evaluator-runtime-split]] — The CBPV machine and the OS plumbing are separate module trees; the plumbing re-enters the machine only through the stage-evaluation entry.
- [[decisions/260610_host-embedding-api|host-embedding-api]] — Embedding ral-core is a baked prelude plus one boot call; everything a host does differently happens around that call.
- [[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]] — A run is one synchronous call into core: hosts supply policy in the request, core materialises the resources, and the host owns its concurrency.
- [[decisions/260622_surface-delivers-itself|surface-delivers-itself]] — A worker's surface goes on a deferred, session-scoped channel and is delivered once at completion; the live channel belongs to the run.
- [[decisions/260830_status-is-the-outcome|status-is-the-outcome]] — A run's exit status is a pure function of its ending and is stored nowhere, so a returned false exits 0.
- [[decisions/260909_pub-crate-by-default|pub-crate-by-default]] — An item in `ral-core` is `pub` only where a consumer outside the crate names it; tests reach internals through the feature-gated `test_access` module.
- [[decisions/261022_own-files|own-files]] — A program's own files, outside any shell, are reached only through `ral_core::own`, with one authority and one layout rule: the config home holds user-written files only.
- [[decisions/261022_typed-sites|typed-sites]] — A banned call is exempt only as a typed site: `site!` wraps exactly one call under a crate-private enum variant naming the place and why.
- [[decisions/261027_the-login-environment-is-the-posix-profiles|the-login-environment-is-the-posix-profiles]] — A Unix interactive login adopts the environment `/bin/sh -l` builds from `/etc/profile` and `~/.profile`, then sources the rc; ral has no profile of its own.

## Processes, pipelines and cancellation

- [[decisions/260702_windows-spawn-boundary|windows-spawn-boundary]] — On Windows, process creation is the authority boundary: a child inherits only its named handles and joins its job before its code runs.
- [[decisions/260706_signals-are-causes|signals-are-causes]] — A signal or key only raises a cause; cancellation is the join of causes over a scope's ancestors on one total order; a key stops only the focused job.
- [[decisions/260727_detach-under-a-grant|detach-under-a-grant]] — A detached process is born under the confinement of the frame that starts it and keeps it for life; `detach` is a verb of the grant's `shell` set.
- [[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]] — A bundled tool always runs as a re-exec'd child of ral's own image; the parent never runs a tool's entry point in process.
- [[decisions/260902_stages-are-threads|stages-are-threads]] — A ral-written pipeline stage is an OS thread over a cloned shell; only an external is a process, and a pipeline's externals share one process group the shell is not in.
- [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]] — A stopped child is resumed at once by whoever waits on it, one rule on every platform; ral has no job control, and background work is `spawn`.
- [[decisions/260904_one-reaper-one-fold|one-reaper-one-fold]] — One process-wide reaper owns every child wait; a subscriber receives its child's exit on a channel of its own event type and never sees a stop.
- [[decisions/260905_one-delivery-path|one-delivery-path]] — A cancellation reaches each process once, through the teardown of the scope that owns it.
- [[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]] — Pipeline reader exit is not a cut: write evidence justifies a cut, and forgiveness requires attribution to that stage.
- [[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]] — Only a terminal ral lent can report a key pressed on it; no death mints a cancellation cause.
- [[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]] — A stop is an escape owned by one scope node, not a catchable error, and every delimiter with an opinion about cancellation is a handler for `poll`.
- [[decisions/261020_gather|gather]] — A frame owns the workers born under it through one mechanism, the brood, which `gather` gives syntax; `await` is the handle's block run at the await.
- [[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]] — On Linux the trampoline supervises and reports exact wait status inside bwrap or under the guest jail; on macOS it becomes a program that has no terminal, and supervises one that has.

## Authority and sandboxing

- [[decisions/260605_witness-collapse|witness-collapse]] — No witness type guards an authority decision: a type that seals an identity adds no guarantee, so the check functions fold the whole grant stack themselves.
- [[decisions/260730_path-derived-capability-sids|path-derived-capability-sids]] — A Windows fs grant is a capability SID derived from (path, kind) and stamped once; since a capability cannot be denied, exclusions are carved out of it.
- [[decisions/260905_an-envelope-does-not-touch-the-host|an-envelope-does-not-touch-the-host]] — Building a sandbox constructs a view, so it leaves the host filesystem as it found it; on Linux a deny of an absent name mounts nothing.
- [[decisions/260906_landlock-exec-layer|landlock-exec-layer]] — The trampoline enters Landlock inside bwrap on a Linux host or beneath the guest jail, which scopes every command.
- [[decisions/260906_seccomp-is-a-typed-deny-set|seccomp-is-a-typed-deny-set]] — One typed seccomp deny-set compiles to BPF and names the calls it kills for the `SIGSYS` hint.
- [[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]] — A grant's envelope confines process identity and lifetime as well as the filesystem and network, on every projection, wherever the host can build the namespaces.
- [[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]] — At a spawn `--base` and `--restrict` are one act, pushing one layer onto the stack already there, so a child's authority is one `grant` field.
- [[decisions/261004_exec-carriers|exec-carriers]] — A carrier, what `execve` forwards to before a program's code runs, is admitted only on bytes the payload's uid cannot author, as support every exclusion beats.
- [[decisions/261006_denies-hold-under-every-spelling|denies-hold-under-every-spelling]] — An exclusion is judged under the coarsest identity any filesystem gives a name, an allowance under the name as stored, so each polarity errs towards refusal.
- [[decisions/261006_the-envelope-mounts-by-handle|the-envelope-mounts-by-handle]] — Every granted source is opened by ral without following symlinks and bound into the envelope by descriptor, so the child sees the object the grant judged.
- [[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]] — Fs and exec authority is a PBel policy: Belnap evidence composed pointwise and closed only at enforcement; an exclusion beats every allowance.
- [[decisions/261012_grant-surface-is-typed|grant-surface-is-typed]] — A grant is a record of tagged values, so a misspelling is a type error before the program runs and the decoder parses no string.
- [[decisions/261013_the-image-is-not-pinned|the-image-is-not-pinned]] — The launcher execs the real path the guard judged and pins no descriptor on the image; the window before `execve` is a declared limit, subsumed by pre-placement.
- [[decisions/261021_one-path|one-path]] — Every path ral judges is the path of an object its own walk opened, and every operation on it goes through that walk's handle.
- [[decisions/261027_unix-sockets-follow-writes|unix-sockets-follow-writes]] — A Unix socket is reached through the write that names its place; a grant that restricts programs and names no place opens none.

## Synod and the guest

- [[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]] — Synod is its own crate over exarch as a library and the shared `desktop` crate: not a fork of exarch and not a `--profile` inside it.
- [[decisions/260807_synod-keeps-its-own-accounts|synod-keeps-its-own-accounts]] — A double-clicked product asks for keys in a window and keeps them in the OS credential manager; the shared library holds the machinery, each product its policy.
- [[decisions/260920_silence-is-counted-in-probes|silence-is-counted-in-probes]] — A peer is dead only by EOF or by unanswered probes this process sent; elapsed time is never evidence of death.
- [[decisions/261027_the-vm-crates-are-layered|the-vm-crates-are-layered]] — `guest-abi` is the one std-only leaf every VM party links, `ral-guest` is the one PID 1, `netgate` owns the audit ledger; the crate graph is fixed.
- [[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]] — On Windows synod boots its guest in an unprivileged `openvmm.exe` on the Windows Hypervisor Platform under the user's own token: no service, no elevation, no VHD.
- [[decisions/261125_hot-shared-folders|hot-shared-folders]] — The machine boots with no folder; every folder is mounted and withdrawn while it runs, withdrawal is certified by a non-lazy guest unmount, and doubt ends the machine.
- [[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]] — In a synod guest each command's processes live in a cgroup only it may kill; its remnants pass to the session, which reports and kills them at its end.

## exarch

- [[decisions/260616_tool-boundary-steering|tool-boundary-steering]] — A queued prompt enters the transcript at the first whole tool-result batch boundary, never inside a batch.
- [[decisions/260625_shared-transport|shared-transport]] — One engine owns the async runtime and the one client; each request names its own address, key and model.
- [[decisions/260814_one-log|one-log]] — A run appends all records to one log; context, control state, operational trace and views project that log.
- [[decisions/261006_a-file-change-is-one-fact|a-file-change-is-one-fact]] — What a write or edit did to a file is one fact, a `Change` of path, outcome and diff; a run of changes draws as one patch.
- [[decisions/261008_sign-in-with-chatgpt-token-sharing|sign-in-with-chatgpt-token-sharing]] — `openai-chatgpt` speaks OpenAI's published token-sharing route for open-source apps, and `openai-codex` and `xai-grok` are separate, explicit sign-ins outside that policy and protocol.
- [[decisions/261029_a-frontend-holds-an-agent-directory|a-frontend-holds-an-agent-directory]] — A frontend reaches agents only through the run, never holding one; a host owns their launch, feed and joined end.
- [[decisions/261029_a-line-is-a-commit|a-line-is-a-commit]] — One line is one sealed commit; agent projections preserve every record's identity.
- [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]] — An agent owns its conversation and shell on one joined thread; everything else is its state or a message to it.
- [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]] — An agent's engine lives at a location that makes and reaps engines; a lost engine is replaced in place under the current ceiling and recorded narrowings once certified stopped.
- [[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]] — In the guest `apt install NAME…` is the engine's: root in the jail, by package name alone, writing only where packages do; the office machine keeps no list of programs.
- [[decisions/261225_a-bare-word-is-text|a-bare-word-is-text]] — A plain word is its own text, and a number is written in `$[…]`.
- [[decisions/261221_one-log-per-run|one-log-per-run]] — One log and judge preserve cross-agent decisions at every surviving prefix and permit recovery without replaying work.
