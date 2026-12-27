---
title: Wiki index
---

# Wiki index

Catalogue of every page, one line each. Read this first, then drill into the pages. How pages are written and kept honest is [[AGENTS|the maintainer contract]].

## How this is laid out

Six layers, each with a different relationship to staleness:

- **`design/`** — *why* the design is what it is: ideas argued once, with no file paths.
- **`internals/`** — *how it runs*: narratives that thread several subsystems into one flow.
- **`invariants/`** — the hard rules, one per page, each naming its enforcing symbol and tests.
- **`decisions/`** — *why it changed*: one dated ADR per architectural decision, with its rejected alternatives.
- **`map/`** — *where* things live: thin pointers into the code.
- **`related/`** — *how it compares*: published work read against ral's own pages.

## Start here

*Why* before *how*:
[[design/exec|exec]] → [[design/cbpv|cbpv]] → [[design/types|types]] →
[[internals/compilation-ladder|compilation-ladder]] →
[[internals/evaluator-machine|evaluator-machine]] →
[[internals/a-run-end-to-end|a-run-end-to-end]] →
[[design/grant|grant]] → [[design/authority-tables|authority-tables]] →
[[design/two-enforcers|two-enforcers]] →
[[internals/capability-enforcement|capability-enforcement]] →
[[design/sandbox-limits|sandbox-limits]] →
[[design/exarch-architecture|exarch-architecture]] →
[[design/agents|agents]] → [[internals/session-record|session-record]] → [[internals/resume|resume]].

## design/ — why the design is what it is

### Language

- [[design/cbpv|cbpv]] — ral separates inert values from computations, with thunks and force as the only crossing, so data is never re-lexed and bindings are immutable.
- [[design/types|types]] — ral is Hindley–Milner with let-polymorphism over CBPV: value and computation sorts, kinded variables, row-typed records and a producer grade, with no annotations.
- [[design/words|words]] — A word is one atom and whitespace separates words; two atoms that touch are a parse error unless the grammar attaches them.
- [[design/row-types|row-types]] — Records are open-row-polymorphic: a slot is a label and a type, a spread updates one base and adds no field, and absence is a variant's job.
- [[design/records-and-maps|records-and-maps]] — A written key is a name and a computed key is data: records type labels, maps type data, and the two never unify.
- [[design/codecs|codecs]] — A program crosses between bytes and values only by naming a codec: a decoder reads to EOF and returns data, an encoder writes, and line readers share one rule.
- [[design/capture|capture]] — Only a binding turns a command's output into a value, and it decides once, from the right-hand side's inferred head, reading left to right.
- [[design/name-resolution|name-resolution]] — A bare head tries bindings, handlers and programs in order; caret and path heads go straight to program lookup.
- [[design/modules|modules]] — `use` links a module as a closed unit at check time, re-read at every check and run under the prelude alone; cycles and excessive depth are refused.
- [[design/builtins|builtins]] — A name is a builtin exactly when the value language cannot express it; its manifest row binds its declared type to its body.
- [[design/scoping|scoping]] — Bindings are lexical and ambient state is dynamic; an arm retains the caller's state but runs under an outer prefix of its handler stack.
- [[design/failure|failure]] — Failure propagates until `?`, `try` or `guard` handles it; truth is an inert `Bool` that only `if` reads; the two never cross.
- [[design/effects-handlers|effects-handlers]] — The nearest matching handler interprets an exec operation; its arm masks the caller's inner frames and resumes implicitly by returning.

### Execution

- [[design/exec|exec]] — Running an external program is ral's one algebraic effect operation, with the operating system as default handler; every other dynamic feature is a context, handler or observer.
- [[design/pipelines|pipelines]] — `|` is a positional pipe from one stage's stdout to the next stage's stdin; no value crosses an interior edge, and the value is the last stage's.
- [[design/control-operators|control-operators]] — Nine forms are syntax because each needs a machine frame or worker across an operand's extent, or links at check time; all other control flow is library.
- [[design/endings|endings]] — Every ending is one `Ending` with typed projections per observer; a worker's lifetime is independent of its failure, and a run's status is a function of its ending.
- [[design/audit|audit]] — Execution is recorded as a flat trail of self-describing observations, ordered by settlement and nested by interval containment, owned by the lexically nearest delimiter.

### Authority

- [[design/grant|grant]] — `grant` attenuates its body's dynamic authority by meet over independent axes, exclusion-wins, and never amplifies it.
- [[design/authority-tables|authority-tables]] — Fs and exec authority are one structure, a table of scoped rules denoting Belnap evidence: an exclusion beats every allowance, and the meet is pointwise.
- [[design/capability-freeze|capability-freeze]] — A grant is resolved once, where it is decoded: allowances to the positions their walks reached, exclusions to the objects their walks held.
- [[design/two-enforcers|two-enforcers]] — The in-process guard is authoritative over what ral dispatches, the OS sandbox over what a child does on its own; neither alone suffices.
- [[design/sandbox-limits|sandbox-limits]] — A grant confines what ral dispatches and what its children ask each platform's kernel; what it cannot confine is a declared limit, listed here once.

### Hosts, protocol and synod

- [[design/engine-protocol|engine-protocol]] — A front-end and a ral engine speak one version-gated duplex protocol, a closed envelope with first-order open payloads, with identical meaning in process or across a socket.
- [[design/places|places]] — An agent here and its engine elsewhere: a place is an argv that runs exarch in a container or over ssh; a keeper beside each engine sweeps up after it, and only its secret, or its mark unlocked in another life of the same machine, certifies its end; a silent link is waited out, a stop ends the wait, and a resume goes back there.
- [[design/residency|residency]] — Residents have kind-specific identities, capabilities, leases and probes; management surfaces are projections, not a fused registry.
- [[design/guest-machine|guest-machine]] — Synod runs the shell in a guest booted from versioned media, sharing folders while it runs, reaching out only through a host `CONNECT` gate, leaving only bounded files.
- [[design/egress|egress]] — Guest egress is a destination policy: a TLS-opaque `CONNECT` tunnel to port 443 of the public addresses of exact allowed hostnames, resolved once on the host.
- [[design/live-page-egress|live-page-egress]] — A live page runs in the host webview, past the guest gate, so it runs only in a sealed subframe with no bridge, network or unvendored library.

### exarch

- [[design/exarch-architecture|exarch-architecture]] — exarch is a provider loop whose only tool evaluates ral in one persistent session under host-installed grant layers, so the language supplies abstraction, confinement and audit.
- [[design/agents|agents]] — An agent owns a conversation and a shell on one joined thread; agents in a run share a record, not an execution.
- [[design/window|window]] — A window folds the run's log into a `WindowLog` and sends actions; an accepted action is recorded in the log.
- [[design/agents-md-injection|agents-md-injection]] — `AGENTS.md` files add prompt text, never authority, so an untrusted repository can steer the agent's instructions but not widen its grant.
- [[design/exarch-config-dir|exarch-config-dir]] — Trusted, user-authored configuration (`config.ral`, `AGENTS.md`, skills) lives in the XDG config home, which no restrictive profile makes writable; state, secrets and caches live elsewhere.
- [[design/context|context]] — The model's context is a pure function of the session record: a gist in the model's own words stands for a stretch of turns, can be opened, and shows only at a fold.
- [[design/hash-addressed-editing|hash-addressed-editing]] — An agent edits a line by a stateless witness, the digest of the smallest window of neighbours that makes the line unique, or of the whole file; a batch commits only if all resolve.
- [[design/pins|pins]] — A pin is agent-owned state in a keyed slot, overwritten rather than appended, and read back only as the canonical card it renders.
- [[design/providers|providers]] — A provider is a service reached with an account: availability follows from a credential, selection is per-project state, and configuration only declares unusual endpoints.
- [[design/transcript-graphic|transcript-graphic]] — The transcript is an information graphic: a block's kind is its shape, its agent its hue, its magnitude its lightness or size; a card is a closed set of marks.

## internals/ — how it runs

### Compilation and evaluation

- [[internals/compilation-ladder|compilation-ladder]] — Source descends text, tokens, flat AST, CBPV IR, checked IR; the parser classifies heads, the elaborator alone desugars and links, the checker alone inserts captures, suspensions and call splits.
- [[internals/type-inference|type-inference]] — Inference is one syntax-directed pass of Algorithm J over a ranked union-find graph that builds checked IR directly; only closed graphs leave the unit.
- [[internals/evaluator-machine|evaluator-machine]] — The evaluator is a CEK machine over checked CBPV: a configuration ⟨M, ρ | K⟩ delivers every value and failure to K at once, while shell effects act on the caller's live state.
- [[internals/handler-dispatch|handler-dispatch]] — Dispatch searches handler frames innermost-first, then hides the suffix from the matched frame through the innermost until the arm exits.
- [[internals/a-run-end-to-end|a-run-end-to-end]] — Every host runs a program the same way: enter the shell, compile under the run's wall, evaluate in a frame of mooring and loaned streams, report one ending.

### Processes and cancellation

- [[internals/an-external-end-to-end|an-external-end-to-end]] — An external runs in prepare, start and ending stages; each has one place where failures become the run's error, with blame decided by where the failure arose.
- [[internals/pipeline-execution|pipeline-execution]] — A pipeline is connected by positional OS pipes: externals share one process group the shell is not in, ral stages are threads, and drains own their readers before any spawn.
- [[internals/pipeline-collector|pipeline-collector]] — One collector settles a pipeline by a pure fold over lifecycle events, forgives only what it caused, and kills everything before joining anything.
- [[internals/output-capture-and-detachment|output-capture-and-detachment]] — A run settles captured child output before publication: ordinary delivery ends at EOF, while a reader-gone cut or hand-off delivers a finite prefix.
- [[internals/workers|workers]] — A worker is a block on its own thread under the frame that owns it, a gather or the session; its handle is claimed once and its output buffered.
- [[internals/cancellation|cancellation]] — Stopping work is one monotone, cause-bearing scope tree read cooperatively at steps and waits; a stop names its owner, no `try` catches it, and its status follows its cause.
- [[internals/signals-and-gestures|signals-and-gestures]] — A signal or key only raises a cause on the one cancellation order; only the third shutdown signal since the last acknowledgment forces exit.

### Authority enforcement

- [[internals/capability-enforcement|capability-enforcement]] — A grant is data read by two enforcers, an in-process guard and an OS projection, both folded from one stack of layers whose meet never flattens them.
- [[internals/exec-judgment|exec-judgment]] — A command head is judged before it is looked at, and ral runs exactly the object that judgment admitted; arguments play no part.
- [[internals/path-judgment|path-judgment]] — A name is never authority: the walk turns every name into objects once, a judgment consumes the walk's transcript, and the action goes through the judged handles.
- [[internals/name-identity|name-identity]] — An exclusion is judged under the coarsest identity any filesystem may give a name, an allowance under the name as stored.
- [[internals/holding-a-deny|holding-a-deny]] — A deny must survive the filesystem moving around it: every enforcer freezes its ancestors within a write prefix; on Linux an absent name is held by the guard alone.
- [[internals/confined-launch|confined-launch]] — A host projection confines one external at its spawn: on Unix a sealed warrant and report socket on fixed descriptors, on Windows a per-launch AppContainer token.
- [[internals/linux-envelope|linux-envelope]] — On Linux each confined command runs in a per-command bwrap envelope that binds only objects ral opened, describes itself rather than the host, and refuses moved names.
- [[internals/seatbelt-profile|seatbelt-profile]] — Seatbelt judges names, so the profile spells ral's object policy as names: both firmlink spellings, ancestor lookups, frozen parents, and every deny after the allows it carves.
- [[internals/windows-appcontainer|windows-appcontainer]] — On Windows a confined child runs under a per-launch AppContainer token whose fs grants are capability SIDs derived from (path, kind), with exclusions carved out.

### Synod

- [[internals/the-guest|the-guest]] — In the synod guest `ral-guest` is PID 1: one engine per session in its own cgroup, every command jailed in a budgeted leaf, whatever outlives a command reaped.
- [[internals/a-folder-change|a-folder-change]] — A change to the shared folders is an act of the exarchate: a command in the root's mailbox, made while nobody else works.

### exarch

- [[internals/session-record|session-record]] — One writer judges and appends sealed run-log lines, then projects ordered slices for their participating agents.
- [[internals/context-fold|context-fold]] — The context fold tracks call debt and builds a tree of turns and gists; a gist waits until a fold, and requests are rendered from what the last fold shows.
- [[internals/agent-lifecycle|agent-lifecycle]] — An agent's joined thread is offered items, commits take-up, runs exchanges, and retires its children and engine after its life ends.
- [[internals/resume|resume]] — Resume validates without mutation, reconciles surviving decisions, and restores open lives without replaying work.
- [[internals/binding-leases|binding-leases]] — An exarch agent's top-level names expire after 256 source runs without a textual mention; ral's binding semantics are otherwise untouched.
- [[internals/provider-fault-recovery|provider-fault-recovery]] — Recovery from a provider failure is read from the error's typed structure, never its text; only a 5xx, a transport failure or a waitable 429 is retried.

## invariants/ — the hard rules

### Types and evaluation

- [[invariants/a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program|a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program]] — A bare command head resolves to its lexical binding, else its handler, else a PATH program; a binding is chosen lexically and reads no host state.
- [[invariants/a-boundary-returns-data|a-boundary-returns-data]] — Every boundary builtin declares a result that is first-order data at every depth and weak, so decoded data is never a function or handle.
- [[invariants/no-use-takes-decoded-data-as-unit|no-use-takes-decoded-data-as-unit]] — The result of a boundary has the kind `nonunit`, so a program that needs it to be `()` is refused before it runs.
- [[invariants/a-redirect-or-a-pipe-acts-on-a-computation|a-redirect-or-a-pipe-acts-on-a-computation]] — A redirect on a value, or a `|` into or out of one that forces nothing, is refused before anything runs.
- [[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]] — Only a thunk carries an environment, restricted at formation to the names its body mentions; containers hold evaluated values directly and retain no parent environment.
- [[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]] — A ral record decoded into a fixed host shape has exactly that shape's keys; a missing, duplicate or unknown key is refused.
- [[invariants/a-discarded-value-is-ready|a-discarded-value-is-ready]] — A value whose result is thrown away, a non-tail part of a sequence or the program itself, must be a computation ready to run, not a function.
- [[invariants/a-drop-costs-what-dies|a-drop-costs-what-dies]] — Dropping a persistent collection releases a shared node or chunk by reference count without walking its contents.
- [[invariants/a-failed-equation-leaves-the-graph-clean|a-failed-equation-leaves-the-graph-clean]] — A unification that fails rolls back every slot write, so the type graph is exactly as before the equation.
- [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]] — Every name with a first-class `$name` form takes a fixed number of value arguments: no variadic application and no defaulted parameter.
- [[invariants/a-glob-never-passes-over-a-path-it-spells|a-glob-never-passes-over-a-path-it-spells]] — Where a wildcard does not match its own spelling and the pattern up to it is a path that exists, `glob` fails.
- [[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]] — A per-name handler arm is checked as `[String] → Command` and a catch-all as `String → [String] → Command`, by position, never by the value's shape.
- [[invariants/a-handler-never-reaches-itself|a-handler-never-reaches-itself]] — A handler arm cannot reach its own frame or any frame nearer the call site.
- [[invariants/a-module-is-a-closed-unit|a-module-is-a-closed-unit]] — A `use`d module is linked afresh at every check and checked and run under the prelude alone, never seeing session or importer bindings.
- [[invariants/a-primitive-takes-only-values|a-primitive-takes-only-values]] — Every checked-IR form is control, a primitive or shell, and a primitive takes only values: it looks up no command and runs no computation.
- [[invariants/a-record-spread-adds-no-field|a-record-spread-adds-no-field]] — A record literal has at most one spread, written first, and it may replace its base's fields but never add one.
- [[invariants/a-same-thread-body-runs-in-the-callers-shell|a-same-thread-body-runs-in-the-callers-shell]] — Forcing a block or applying a function runs the body in the caller's shell; a new shell is made only for a separate thread or a child.
- [[invariants/a-spread-fills-only-an-argv|a-spread-fills-only-an-argv]] — `...$xs` may appear only where an argv exists, a command, external, argv builtin or handled name; a spread into value application is refused before the run.
- [[invariants/a-term-walk-runs-on-the-compile-stack|a-term-walk-runs-on-the-compile-stack]] — Every recursive walk over a term runs on the compile stack, because the language bounds term depth nowhere.
- [[invariants/a-weak-type-beneath-a-thunk-does-not-cross-units|a-weak-type-beneath-a-thunk-does-not-cross-units]] — A stored name whose scheme reaches a weak residual beneath a thunk or handle is unusable in a later unit; weak first-order data is readmitted.
- [[invariants/absence-is-a-variant|absence-is-a-variant]] — ral has no option type and no null: a value that may be absent is an open variant, `some v` or `none`.
- [[invariants/atoms-never-touch|atoms-never-touch]] — Two atoms with no whitespace between them are a parse error unless the grammar attaches them: an index, spread, `^`, `!` or redirect target.
- [[invariants/exec-argv-is-words|exec-argv-is-words]] — Only words cross into `execve(2)`: the shapes that are not words are declared once, and both the checker and the spawn read that declaration.
- [[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]] — Decoded IR is `Unadmitted`, and leaves it only by a check of every part; the evaluator never sees a term that was not checked.
- [[invariants/a-word-is-its-text|a-word-is-its-text]] — A plain word is its own text in every position, `true`, `false` and paths apart; a number is written in `$[…]`.
- [[invariants/only-a-binding-captures|only-a-binding-captures]] — A command's output becomes a value only at a binding, a `let` or a `guard`'s acquisition; arguments, joins and handler arms unify and never coerce.
- [[invariants/only-a-boundary-decides-a-type|only-a-boundary-decides-a-type]] — A builtin whose scheme quantifies a variable only its result mentions is a registered boundary or diverges.
- [[invariants/output-grade-pairs-only-with-unit|output-grade-pairs-only-with-unit]] — Inference never produces an output-graded returner or handle of a non-unit type: written output pairs only with `Unit`.
- [[invariants/paths-are-shown-with-slash|paths-are-shown-with-slash]] — Every path value and ordinary path display is `/`-separated on every host: `C:/blah/bleh`, `//server/share/x`, `src/x/f`.
- [[invariants/redirects-are-the-three-standard-streams|redirects-are-the-three-standard-streams]] — A redirect names one of the three standard streams, and its type admits nothing else at any tier.
- [[invariants/schemes-leave-closed|schemes-leave-closed]] — A scheme leaves its minting unifier only as a graph accepted by `Graph::new`, and one that is decoded is `Unadmitted` until the same check accepts it.
- [[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]] — Marshalling, cloning or dropping a runtime value, and every walk over first-order data, uses host stack constant in its depth; no walk recurses through a closure's captured environment.

### Failure, endings and scoped cleanup

- [[invariants/a-failed-run-keeps-its-bindings|a-failed-run-keeps-its-bindings]] — A failed top-level run undoes nothing: every binding and effect that landed before the failure stands; only a panic restores the run's entry checkpoint.
- [[invariants/a-failure-never-exits-zero|a-failure-never-exits-zero]] — Every failure maps to a nonzero exit byte: an exit code that no byte holds is 255, and `raise` refuses status 0.
- [[invariants/a-guard-installs-release-before-the-body-polls|a-guard-installs-release-before-the-body-polls]] — A guard's release is installed with no poll after acquisition succeeds, so a stop can end the body only once release is secured.
- [[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]] — Whatever a run or one of its frames installs on the shell is restored on unwind, so a caught panic leaves the shell at the run's entry checkpoint.
- [[invariants/a-release-cannot-consume-the-ending|a-release-cannot-consume-the-ending]] — A guard's release observes the body's ending but cannot replace it by returning; a release that halts pre-empts it.
- [[invariants/a-try-never-sees-a-stop|a-try-never-sees-a-stop]] — `try`, `?`, `exits`, `attempt`, `retry`, `tolerate` and `passes` catch failures only; a stop, an exit and a panic pass them.
- [[invariants/raise-states-a-failure|raise-states-a-failure]] — No value holds a failure's fact: `raise` of any record raises a stated failure that says what the record says.
- [[invariants/ral-s-failure-is-never-the-programs|ral-s-failure-is-never-the-programs]] — A launch failure is the program's only when the program's own `execve` or `CreateProcessW` failed; blame follows where the failure arose, never its `errno`.
- [[invariants/status-is-a-function-of-the-ending|status-is-a-function-of-the-ending]] — A run's exit status is computed from its ending and stored nowhere, so a computation that returns, whatever it returns, exits 0.
- [[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]] — A confined child's reaped outcome is amended by its testimony in `ChildHandle::into_watch`, before any consumer sees it.
- [[invariants/only-the-opener-closes-a-trail|only-the-opener-closes-a-trail]] — The delimiter that installed a trail drains and closes it on every exit, panics included; a nested delimiter reads back only its own suffix.
- [[invariants/a-redirect-publishes-only-if-its-body-returns|a-redirect-publishes-only-if-its-body-returns]] — A `>` onto a regular file or absent name is staged beside its target and published only if the body returns; failure, stop or panic leaves it untouched.

### Workers and cancellation

- [[invariants/a-cancel-reaches-what-its-target-started|a-cancel-reaches-what-its-target-started]] — A cancel reaches everything born under the scope it strikes and nothing born elsewhere; a run's wall or interrupt never reaches a session worker.
- [[invariants/a-cancellation-is-not-a-message|a-cancellation-is-not-a-message]] — Cancellation travels on scopes; an agent's mailbox input has no cancellation arm.
- [[invariants/a-death-is-a-cancellation-only-by-its-causes-signal|a-death-is-a-cancellation-only-by-its-causes-signal]] — A child's death is a cancellation iff it died by the signal of a cause in force on its scope; otherwise every death is the child's own.
- [[invariants/a-first-word-is-waited-for-under-the-scope|a-first-word-is-waited-for-under-the-scope]] — Every parent-side wait on a launch's report polls the run's scope every slice, so a stop ends it and no silent program hangs the shell.
- [[invariants/a-handle-is-claimed-once|a-handle-is-claimed-once]] — A handle's result is claimed atomically exactly once, by `await`, `race`, `cancel` or its gather's join; `poll`, `is-done` and `first-settled` never claim.
- [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]] — Esc and Ctrl-C stop only the focused tab's current job; no key ends an agent.
- [[invariants/a-loose-workers-ending-is-never-the-runs|a-loose-workers-ending-is-never-the-runs]] — A session worker's ending reaches a program only through an explicit eliminator; a batch script is a gather, so it has none.
- [[invariants/a-poll-never-consumes|a-poll-never-consumes]] — `poll` only peeks a running worker's bytes: they leave its buffers exactly once, at completion.
- [[invariants/a-signal-only-raises-a-cause|a-signal-only-raises-a-cause]] — A signal handler only raises a cause; runs learn of it cooperatively at their next poll.
- [[invariants/a-strike-buys-one-grace|a-strike-buys-one-grace]] — A shield masks every stop but an abort only until the earliest strike above it plus the grace, so one unwinding's cleanups all end by one instant.
- [[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]] — A gather ends with its children: on return it joins each unclaimed child in birth order, on halt it cancels them, and either way drains them within the grace.
- [[invariants/a-worker-never-holds-the-live-sink|a-worker-never-holds-the-live-sink]] — A session-owned worker surfaces only to the session's deferred sink, delivered once at completion after its terminal state is published.
- [[invariants/an-interactive-interrupt-never-escalates|an-interactive-interrupt-never-escalates]] — Ctrl-C or Esc requests an interrupt and never advances the force-exit count; only a delivered shutdown signal walks the ladder.
- [[invariants/an-iterating-builtin-polls-per-element|an-iterating-builtin-polls-per-element]] — `fold-lines` polls cancellation before each step and `range` once per chunk; the prelude's list combinators poll at every step, as any ral code does.
- [[invariants/await-is-the-block-run-here|await-is-the-block-run-here]] — `await $h` is observationally the handle's block run at the await: the same value or failure, with its bytes written to the awaiter's own sinks.
- [[invariants/cancellation-is-monotone|cancellation-is-monotone]] — A scope's cancellation is the join of the causes on its chain, so a weaker cause never masks a stronger one.
- [[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]] — A worker handle crosses into a child shell only withheld, and observing a withheld handle fails.

### Processes and pipelines

- [[invariants/a-child-inherits-only-named-handles|a-child-inherits-only-named-handles]] — A launched child inherits exactly the descriptors and handles its launch names, never one another thread made inheritable concurrently.
- [[invariants/a-child-is-placed-before-it-runs|a-child-is-placed-before-it-runs]] — A child joins its process group or job before any of its own code runs.
- [[invariants/a-child-lands-once|a-child-lands-once]] — A child's group landing is computed once, at birth, from the placement requested, and nothing downstream recomputes it.
- [[invariants/a-collector-forgives-only-what-it-caused|a-collector-forgives-only-what-it-caused]] — A pipeline collector forgives a thread stop by its own stage's node, or an external death by the cause it sent.
- [[invariants/a-dead-reader-is-felt-at-the-write|a-dead-reader-is-felt-at-the-write]] — Reader exit alone never cuts a pipeline writer: the collector holds the read end and requires write evidence.
- [[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]] — A child whose birth fails is killed and reaped, its handed-over payload group first, before its terminal state and jail are released.
- [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]] — No bare number signals a group: every group signal goes through a capability holding the witness of the group's identity.
- [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]] — Only the trampoline can write a launch's report: a socketpair whose writer the parent drops at the fork and the program never inherits.
- [[invariants/a-process-group-is-its-owners-to-signal|a-process-group-is-its-owners-to-signal]] — A collector signals a process group only through a group handle minted from the child's landing; every other child is addressed by pid, with the group that it leads.
- [[invariants/a-process-limit-binds-before-the-child-runs|a-process-limit-binds-before-the-child-runs]] — A grant's process budget is applied where the child is born, and a budget that cannot be set refuses the launch.
- [[invariants/a-shell-never-writes-its-processs-cwd-or-environment|a-shell-never-writes-its-processs-cwd-or-environment]] — No shell changes its process's working directory or environment: `cd` and `within` move or bind the shell's own, and no overlay binds `PWD` or `OLDPWD`.
- [[invariants/a-stopped-child-is-resumed-at-once|a-stopped-child-is-resumed-at-once]] — A child that stops is resumed by whoever waits on it, and nobody else learns that it stopped.
- [[invariants/a-supervisor-never-execs|a-supervisor-never-execs]] — On Linux, and on macOS for a program with a private terminal, the trampoline never execs the program: it spawns or forks it, outlives the group's signals, waits, and reports the exact wait status.
- [[invariants/a-teardown-cancels-before-it-joins|a-teardown-cancels-before-it-joins]] — Teardown cancels work before blocking on joins; Exarch teardown does not decide a close or report.
- [[invariants/a-watched-pid-is-reaped-only-by-its-watch|a-watched-pid-is-reaped-only-by-its-watch]] — Once a child is watched only its watch may signal or reap it, so no signal ever reaches a recycled pid.
- [[invariants/no-program-runs-before-ral-holds-its-group|no-program-runs-before-ral-holds-its-group]] — A kept Linux launch starts no program until ral has received and verified the payload's group pidfd and answered `ACK`.
- [[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]] — On Linux and macOS a confined program gets the person's terminal neither as a descriptor nor through its session; alone or last in the foreground it has a private one, whose bytes ral carries.
- [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]] — A child is handed the terminal only through the session's lease, minted once at startup iff ral owned the foreground of its controlling terminal, and only to a group led by its child.
- [[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]] — The terminal is reclaimed as soon as its tenants are dead, before any output pump is joined.

### Authority and sandboxing

- [[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]] — An exclusion matches every spelling some filesystem may merge with its name, per component; an allowance matches only its name as stored.
- [[invariants/a-deny-is-read-once|a-deny-is-read-once]] — On Linux each fs deny is read from disk once, when the launch is planned, and bwrap and Landlock both take that one reading.
- [[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]] — Every proper ancestor of a deny that lies within a write prefix, the prefix's root included, is frozen in its parent on every platform.
- [[invariants/a-file-effect-is-judged-or-sandboxed|a-file-effect-is-judged-or-sandboxed]] — Under a grant, every filesystem effect is judged in process by the grant stack or performed by a child under the OS sandbox; there is no third path.
- [[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]] — Every displayed grant is its layer's grant value printed by ral's one value printer, and decoding that value on its host yields the layer back.
- [[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]] — Authored policy crosses hosts as a grant value and recorded narrowings as opaque `RecordedGrants`, both resolved and held only where enforced.
- [[invariants/a-handle-is-used-only-as-far-as-it-was-judged|a-handle-is-used-only-as-far-as-it-was-judged]] — A held filesystem handle reads only if its type records a verdict for reading and writes only if for writing; a judged directory's children are unjudged again.
- [[invariants/a-launch-execs-the-path-it-judged|a-launch-execs-the-path-it-judged]] — A program is exec'd by the real path the guard judged, never by its spelling, so a link retargeted after judgment cannot run another program.
- [[invariants/a-missing-allowance-is-never-an-exclusion|a-missing-allowance-is-never-an-exclusion]] — Absence of evidence is never stored or composed as an exclusion; a refusal for lack of an allowance names the missing permission.
- [[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]] — Pushing a layer onto a grant stack permits nothing the stack did not already permit, for running, reading and writing alike.
- [[invariants/a-sandbox-never-creates-a-host-name|a-sandbox-never-creates-a-host-name]] — Building an envelope leaves the host filesystem unchanged: a deny of a name that does not exist mounts nothing.
- [[invariants/a-unix-socket-is-reached-where-one-may-write|a-unix-socket-is-reached-where-one-may-write]] — A pathname Unix socket outside the envelope is reached only where the stack writes, and nowhere if a grant that writes everywhere restricts anything but files.
- [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]] — A request is permitted exactly when some allowance supports it and no exclusion refuses it; nothing deeper, later or supporting reopens an exclusion.
- [[invariants/an-exclusion-is-located-in-one-vocabulary|an-exclusion-is-located-in-one-vocabulary]] — Every consumer locates an exclusion by asking it (`Excluded::evidence`, `positions`, `followed`); no backend keeps its own copy.
- [[invariants/an-extension-never-removes-authority|an-extension-never-removes-authority]] — An extension widens one layer once, before it is pushed, and never removes authority the base allowed; only an exclusion removes it.
- [[invariants/grants-judge-objects|grants-judge-objects]] — Every grant authority is judged on the object a path's walk reached, never on its spelling: allowances at positions, exclusions at the objects walked.
- [[invariants/no-loader-variable-reaches-a-confined-child|no-loader-variable-reaches-a-confined-child]] — Under a restrictive grant, no dynamic-loader variable (`LD_PRELOAD`, `LD_AUDIT`, `LD_LIBRARY_PATH`, any `DYLD_*`) reaches a launched child.
- [[invariants/no-write-reaches-a-pinned-binary|no-write-reaches-a-pinned-binary]] — ral refuses every write onto a pinned launcher binary, judged by inode, before any grant is consulted.
- [[invariants/nothing-launches-unjudged|nothing-launches-unjudged]] — A launch takes its program only from an `Admitted`, and only `GrantStack::admit` mints one.
- [[invariants/rals-binary-is-an-ordinary-file|rals-binary-is-an-ordinary-file]] — ral's own binary gets no exemption from a grant: it runs only where the exec table admits it, and a confined descendant cannot reach it as `/proc/self/exe`.
- [[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]] — Carriers and the dynamic linker join the kernel's tables only as allowances no exclusion covers, and grant running and reading, never writing.
- [[invariants/the-envelope-binary-is-pinned-at-boot|the-envelope-binary-is-pinned-at-boot]] — every bwrap on the starting PATH is pinned at boot, and a launch execs by descriptor one that its grant's programs cannot write.
- [[invariants/the-kernel-admits-no-program-the-guard-refuses|the-kernel-admits-no-program-the-guard-refuses]] — A grant's OS exec projection never admits a program the in-process guard refuses; only the support a launch needs may widen the kernel's set.
- [[invariants/what-a-layer-lets-write-it-lets-read|what-a-layer-lets-write-it-lets-read]] — What a grant layer lets write, it lets read, in the guard and in both host kernels.

### Hosts, protocol and codebase

- [[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]] — Every filesystem, process, network, environment and lock constructor is banned workspace-wide; the only exemption is a typed `site!` wrapping exactly one call.
- [[invariants/an-enquiry-handler-never-reenters-its-transport|an enquiry handler never re-enters its transport]] — A host handler that dispatches, probes or ends the transport it is answering panics at that call instead of deadlocking.
- [[invariants/a-diagnostic-is-sent-rendered|a-diagnostic-is-sent-rendered]] — Every parse, type and runtime diagnostic is rendered in core against its source before it crosses the protocol; a host receives text.
- [[invariants/a-host-lacks-what-it-cannot-run|a-host-lacks-what-it-cannot-run]] — A builtin a host cannot honour is absent from that host's table, not present and refused at call time.
- [[invariants/an-xdg-directory-has-one-resolver|an-xdg-directory-has-one-resolver]] — Every XDG base directory resolves through one function: an absolute `XDG_*_HOME`, else the home joined with the Linux default, on every platform.
- [[invariants/core-is-layered|core-is-layered]] — `ral-core`'s top-level production modules partition into strictly ordered `STRATA` whose edges descend or stay within a single-cycle `Knot`, and `process` names no `authority` path.
- [[invariants/core-names-no-host|core-names-no-host]] — Production code in `ral-core` names no host builtin and no `$EXARCH_` variable, and downstream host failures live in their own crates behind `HostCause`.
- [[invariants/exarch-is-a-dag|exarch-is-a-dag]] — Exarch's top-level modules form a directed acyclic graph, and the layered pairs fix which side of each boundary a module sits on.
- [[invariants/poison-is-ignored-unless-the-lock-restates-the-outside|poison-is-ignored-unless-the-lock-restates-the-outside]] — Every lock is taken through `crate::sync`, which ignores poison, except a lock whose guarded state restates something outside the process.
- [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]] — Every open payload of the engine protocol is first-order data, whose type has no arm for anything else, so no handle, closure or descriptor crosses.
- [[invariants/ral-core-is-synchronous|ral-core-is-synchronous]] — `ral_core` names no async runtime and no host arms a process lifetime: a host times a run only through the wall in its request.
- [[invariants/ral-is-a-dag|ral-is-a-dag]] — The `ral` binary is three layers, `protocol` below `engine` below the front-ends, and only the engine half holds a `Shell`.
- [[invariants/ral-is-one-executable|ral-is-one-executable]] — ral ships as one executable and every re-exec is a multicall of it named by a `Role`; only the host's `bwrap` and `/bin/sh` are external.
- [[invariants/silence-is-counted-in-probes|silence-is-counted-in-probes]] — A peer is declared dead only by EOF or by silence that this process sat through while it was probing; elapsed time is never evidence of death.
- [[invariants/tracing-is-build-gated|tracing-is-build-gated]] — Debug tracing exists only in debug builds; no environment variable turns it on.

### Synod

- [[invariants/a-boot-image-is-published-only-verified|a-boot-image-is-published-only-verified]] — A guest image enters the cache only as a complete, synced file whose SHA-256 matches, so a failed or concurrent preparation never leaves a partial image visible.
- [[invariants/a-far-path-is-spelled-by-its-machine|a-far-path-is-spelled-by-its-machine]] — A path on another machine is a far path under POSIX rules on every host; the host never joins it, judges absoluteness by its own rules, or opens it.
- [[invariants/folders-change-only-while-nobody-else-works|folders-change-only-while-nobody-else-works]] — Folders change, and a root is rebound, only while nobody else works.
- [[invariants/a-tunnels-end-is-a-message|a-tunnels-end-is-a-message]] — Between PID 1 and the gate every end of a tunnel is bytes in its stream, never a shutdown or a close, so a carrier that loses either loses no end.
- [[invariants/what-was-asked-back-is-never-shared-again|what-was-asked-back-is-never-shared-again]] — A folder asked back is never shared again on the word of a list older than the asking.
- [[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]] — The user is told a folder is revoked only when that is proved; every weaker proof is reported with its limit.
- [[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]] — A share is exposed before the guest mounts it and withdrawn only after the guest certifies a non-lazy unmount; an unconfirmable change ends the machine.
- [[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]] — Boot media whose recorded contract or protocol version differs from the host being packaged is refused at bundle time, never discovered at boot.
- [[invariants/no-guest-process-learns-the-idle-mark|no-guest-process-learns-the-idle-mark]] — No unprivileged guest process sees the idle share or its mark, and no log or error contains it, since it could forge a vacated withdrawal.
- [[invariants/no-live-page-is-served-unsealed|no-live-page-is-served-unsealed]] — On macOS the live-page shell is served only while a seal exists, and a seal exists only after the webview's no-egress settings are read back.
- [[invariants/no-tunnel-opens-without-its-record|no-tunnel-opens-without-its-record]] — `netgate` answers `200 Connection Established` only after the tunnel's admission record is written to the ledger; an unrecordable tunnel is not opened.
- [[invariants/no-webview-leaves-the-app-origin|no-webview-leaves-the-app-origin]] — Every webview navigates only to the app's own origin (plus the live frame, and the dev origin in debug builds); links open only through the checked opener.
- [[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]] — A command's populated process domain passes to its session unless a cause is in force, the session's end kills it, and only top-level `detach` outlives a session.
- [[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]] — No two folders shared at the same time may be equal or nested, under any spelling of their paths.
- [[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]] — What the agent is to know of the shared folders is one brief, which it adds before any request whose context does not show it.
- [[invariants/the-guest-reaches-only-vetted-public-addresses|the-guest-reaches-only-vetted-public-addresses]] — A guest connection leaves the host only as a `CONNECT` to port 443 of an exactly listed name, dialled only to the public addresses one host-side resolution returned.

### exarch

- [[invariants/a-broken-answer-runs-nothing|a-broken-answer-runs-nothing]] — No call of an answer that broke off is run, and an exchange asks the model to go on at most three times in a row without a call having run.
- [[invariants/a-commit-is-published-under-its-append|a-commit-is-published-under-its-append]] — An append with attached participants publishes their slices as one event under the run lock, in record order.
- [[invariants/a-committed-message-is-admissible-to-every-provider|a-committed-message-is-admissible-to-every-provider]] — Every message of the model projection is one every supported provider accepts, repaired as it is committed or filled as it is sent.
- [[invariants/only-exarchs-own-words-take-the-system-voice|only-exarchs-own-words-take-the-system-voice]] — In mid-conversation a system message holds only what exarch itself says; whatever another agent, a worker, a guest or a model said is a user message.
- [[invariants/only-a-final-tear-permits-tail-repair|only-a-final-tear-permits-tail-repair]] — Only an unterminated final fragment or a final syntax or sum failure after a valid start line is cut from the record.
- [[invariants/a-writer-failure-cuts-the-run|a-writer-failure-cuts-the-run]] — The first writer failure is sticky and cuts the entire run without deciding a close or report.
- [[invariants/a-lease-is-renewed-by-mention-alone|a-lease-is-renewed-by-mention-alone]] — A leased name is renewed only by appearing in a successfully compiled program or by being rebound; evaluation and enumeration renew nothing.
- [[invariants/a-line-is-a-checked-decision-or-local-batch|a-line-is-a-checked-decision-or-local-batch]] — A line is a decision that keeps the run's laws against the state before it, or one agent's rows, which cannot spell a decision's effects.
- [[invariants/an-agent-inherits-only-at-birth|an-agent-inherits-only-at-birth]] — A child inherits its actor's context as it stood before the birth line, less a turn that owes results; nothing enters from another agent afterwards.
- [[invariants/a-pin-reads-back-as-it-renders|a-pin-reads-back-as-it-renders]] — Reading a pin returns the canonical re-encoding of the stored card, never the authored value.
- [[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]] — exarch reads each provider key once, while single-threaded, then unsets it and makes the process non-dumpable before any session runs.
- [[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]] — Host builtins do their file I/O below the redirect frame, so a redirect observation always means model-written ral.
- [[invariants/a-retry-never-enters-the-transcript|a-retry-never-enters-the-transcript]] — A provider retry is a note for people; it never commits a model message.
- [[invariants/a-report-accompanies-the-debt-it-settles|a-report-accompanies-the-debt-it-settles]] — A helper payment, self-close, recovery opening or recovery close posts exactly one parent report on its own line iff it owes a reply.
- [[invariants/a-returning-agent-returns-only-its-reply|a-returning-agent-returns-only-its-reply]] — A returning agent's value is the argument of its `reply`, never scraped prose; a finish without a reply is re-nudged up to a budget, then fails.
- [[invariants/an-agent-name-is-unique-among-the-living|an-agent-name-is-unique-among-the-living]] — A committed birth keeps its exclusive name reservation until both certified close and local teardown.
- [[invariants/an-edit-batch-is-all-or-nothing|an-edit-batch-is-all-or-nothing]] — `edit-hash` resolves every witness against one read before writing, and writes nothing unless each names exactly one line and no two name the same.
- [[invariants/an-engine-is-replaced-only-over-a-certified-end|an-engine-is-replaced-only-over-a-certified-end]] — Replacement, `/clear` and rebind install an engine only after the location certifies its predecessor and its supervised processes stopped.
- [[invariants/an-exchange-ends-ready|an-exchange-ends-ready]] — An exchange ends with a new turn admissible or with the session latched unavailable; only outstanding tool calls block a prompt.
- [[invariants/an-exchange-nobody-asked-for-has-no-powers|an-exchange-nobody-asked-for-has-no-powers]] — While exarch asks an agent at rest for gists, its commands compute and enquire of `exarch-context`, and can do nothing else.
- [[invariants/config-ral-runs-without-authority|config-ral-runs-without-authority]] — exarch evaluates `config.ral` in a throwaway shell under a deny-all grant, so it can compute a value but perform no effect.
- [[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]] — Core reports what it did as an observation that carries no mark; only exarch turns an observation into a card.
- [[invariants/every-accumulator-has-a-probe|every-accumulator-has-a-probe]] — Every session-lived accumulator in exarch has a probe row naming its size, cap and pressure policy in the `/resources` fold.
- [[invariants/every-open-helper-belongs-to-its-parents-current-epoch|every-open-helper-belongs-to-its-parents-current-epoch]] — Every open helper has an open parent and was born in its parent's current epoch.
- [[invariants/gists-nest-or-are-disjoint|gists-nest-or-are-disjoint]] — Any two gists' stretches are nested or disjoint, and a gist opens into 1 to 20 turns and gists.
- [[invariants/the-context-changes-only-at-a-fold|the-context-changes-only-at-a-fold]] — Between two folds each request is the one before it with something more at the end, unless a rewind or a clear took from it.
- [[invariants/no-edit-touches-the-unclosed-turn|no-edit-touches-the-unclosed-turn]] — No gist and no read may include the turn currently being written.
- [[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]] — A model attempt, shell dispatch, durable acknowledgement or released result waits for its deciding line to be certified.
- [[invariants/one-lock-surrounds-the-run|one-lock-surrounds-the-run]] — One mutex holds the run's log and volatile state, only its guard reaches them, and a panic under it ends the run.
- [[invariants/what-is-learnt-under-a-credential-goes-with-it|what-is-learnt-under-a-credential-goes-with-it]] — What a service has said to a credential (its listing, its meter, its holds) is kept on that credential alone.
- [[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]] — A request to a Claude carries a thought only behind the prefix the model wrote it after.
- [[invariants/one-provider-request-per-attempt|one-provider-request-per-attempt]] — An owned whole-history provider request is built only in `genai_request`, inside the retry closure, once per HTTP attempt.
- [[invariants/nothing-that-prints-waits-on-the-editor|nothing-that-prints-waits-on-the-editor]] — While a line is edited, a thread that prints waits for the editor a bounded time at each text, and the editing thread never.
- [[invariants/only-a-keybinding-holds-the-terminal|only-a-keybinding-holds-the-terminal]] — Of all plugin hook runs, only a keybinding handler holds the terminal; every event hook runs with terminal access denied.
- [[invariants/provider-recovery-reads-types|provider-recovery-reads-types]] — Whether a provider failure is retried, waited out or reported is read from the variant, status, headers and body of the typed error, never its `Display` string.
- [[invariants/quiesce-synthesises-only-what-is-owed|quiesce-synthesises-only-what-is-owed]] — Quiesce answers only outstanding calls, and writes no words in the model's name but those a stopped answer had said.
- [[invariants/replaying-the-log-rebuilds-the-live-state|replaying-the-log-rebuilds-the-live-state]] — Folding a validated run prefix reconstructs the durable state of every agent at that prefix.
- [[invariants/restart-is-not-input|restart-is-not-input]] — Recovery restores idle or interrupted lives without rerunning old work or treating recovered mail as new input.
- [[invariants/resume-admission-is-read-only|resume-admission-is-read-only]] — Resume admits a run under its lock before touching log or scratch, and writes the log only after preflight and planning.
- [[invariants/retrying-recovery-preserves-its-decisions|retrying-recovery-preserves-its-decisions]] — Every prefix of a recovery batch is a valid log that converges on the same facts, without duplicating recorded effects.
- [[invariants/spawn-depth-is-bounded-by-fuel|spawn-depth-is-bounded-by-fuel]] — A fork gives its child one less spawn fuel without debiting the parent, and a zero-fuel spawn is refused, so delegation depth never exceeds the fuel.
- [[invariants/steering-lands-between-batches|steering-lands-between-batches]] — A queued prompt enters the transcript only after every call of the pending tool batch has its result, and a cancelled batch admits none.
- [[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]] — Wherever fs access is restricted, restrict files, credential files and the folder of the runs' sockets are denied in a layer of their own; where exec is restricted, exarch's own binary is excluded.
- [[invariants/the-record-only-grows|the-record-only-grows]] — The validated prefix is never rewritten or removed; resume truncates only a torn final line, in place, and appends.
- [[invariants/the-rc-commits-nothing-until-judged-whole|the-rc-commits-nothing-until-judged-whole]] — The engine judges the rc, then `plugins.ral`, each whole before committing any of it, so a refused plugins file costs the rc nothing.
- [[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]] — The model's only effectful tool is the shell: spawning, messaging, scheduling, pinning and replying are ral builtins, answered by the host's enquiry handler.

## decisions/ — why it changed

Chronological within a topic.

### Language and types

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
- [[decisions/261105_the-error-record|the-error-record]] — A failure is one reason and one provenance; its message and code are projections, and a program reads only the projection.
- [[decisions/261111_a-guard-acquires|a-guard-acquires]] — `guard ACQUIRE BODY RELEASE` owns acquisition and release as one shielded extent; release observes the body's ending but cannot consume it.
- [[decisions/261206_single-pass-graph-hm|single-pass-graph-hm]] — Type inference is one syntax-directed pass over a ranked first-order union-find graph, with binding modes and call splits chosen eagerly.
- [[decisions/261216_runtime-values-are-evaluated-data|runtime-values-are-evaluated-data]] — A runtime value is evaluated semantic data where only thunks carry an environment, a builtin is a bare descriptor, and the CEK machine steps ⟨M, ρ | K⟩, delivering every value and failure to K at once.
- [[decisions/261224_the-grade-on-f-stays|the-grade-on-f-stays]] — A command and a computation that returns `()` both return `()`, yet a `let` binds them differently, so a grade on `F` tells them apart.

### Core and hosting

- [[decisions/260610_evaluator-runtime-split|evaluator-runtime-split]] — The CBPV machine and the OS plumbing are separate module trees; the plumbing re-enters the machine only through the stage-evaluation entry.
- [[decisions/260610_host-embedding-api|host-embedding-api]] — Embedding ral-core is a baked prelude plus one boot call; everything a host does differently happens around that call.
- [[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]] — A run is one synchronous call into core: hosts supply policy in the request, core materialises the resources, and the host owns its concurrency.
- [[decisions/260622_surface-delivers-itself|surface-delivers-itself]] — A worker's surface goes on a deferred, session-scoped channel and is delivered once at completion; the live channel belongs to the run.
- [[decisions/260830_status-is-the-outcome|status-is-the-outcome]] — A run's exit status is a pure function of its ending and is stored nowhere, so a returned false exits 0.
- [[decisions/260909_pub-crate-by-default|pub-crate-by-default]] — An item in `ral-core` is `pub` only where a consumer outside the crate names it; tests reach internals through the feature-gated `test_access` module.
- [[decisions/261022_own-files|own-files]] — A program's own files, outside any shell, are reached only through `ral_core::own`, with one authority and one layout rule: the config home holds user-written files only.
- [[decisions/261022_typed-sites|typed-sites]] — A banned call is exempt only as a typed site: `site!` wraps exactly one call under a crate-private enum variant naming the place and why.
- [[decisions/261027_the-login-environment-is-the-posix-profiles|the-login-environment-is-the-posix-profiles]] — A Unix interactive login adopts the environment `/bin/sh -l` builds from `/etc/profile` and `~/.profile`, then sources the rc; ral has no profile of its own.

### Processes, pipelines and cancellation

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

### Authority and sandboxing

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

### Synod and the guest

- [[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]] — Synod is its own crate over exarch as a library and the shared `desktop` crate: not a fork of exarch and not a `--profile` inside it.
- [[decisions/260807_synod-keeps-its-own-accounts|synod-keeps-its-own-accounts]] — A double-clicked product asks for keys in a window and keeps them in the OS credential manager; the shared library holds the machinery, each product its policy.
- [[decisions/260920_silence-is-counted-in-probes|silence-is-counted-in-probes]] — A peer is dead only by EOF or by unanswered probes this process sent; elapsed time is never evidence of death.
- [[decisions/261027_the-vm-crates-are-layered|the-vm-crates-are-layered]] — `guest-abi` is the one std-only leaf every VM party links, `ral-guest` is the one PID 1, `netgate` owns the audit ledger; the crate graph is fixed.
- [[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]] — On Windows synod boots its guest in an unprivileged `openvmm.exe` on the Windows Hypervisor Platform under the user's own token: no service, no elevation, no VHD.
- [[decisions/261125_hot-shared-folders|hot-shared-folders]] — The machine boots with no folder; every folder is mounted and withdrawn while it runs, withdrawal is certified by a non-lazy guest unmount, and doubt ends the machine.
- [[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]] — In a synod guest each command's processes live in a cgroup only it may kill; its remnants pass to the session, which reports and kills them at its end.

### exarch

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

## map/ — where things live

Thin per-subsystem pointers into the code; every page is stamped with the commit it tracks.

### core (`ral-core`)

- [[map/core|core]] — `core/` is the `ral-core` crate, the language engine that `ral` and exarch embed; this hub names its crate-root interfaces and links one page per subsystem.
- [[map/core/syntax|core/syntax]] — `core/src/syntax/` turns bytes into the flat surface AST and is the only layer that sees raw text.
- [[map/core/elaboration|core/elaboration]] — The elaborator lowers the flat surface AST to CBPV IR and is the only phase that knows surface sugar.
- [[map/core/ir|core/ir]] — `core/src/ir.rs` is the one pure syntactic `Val`/`Comp` call-by-push-value grammar.
- [[map/core/ty|core/ty]] — `ty.rs` and `ty/` are the type language as data, below the IR and the checker: finite declaration types and the one checked `Graph`.
- [[map/core/typecheck|core/typecheck]] — `core/src/typecheck/` runs single-pass Algorithm J over a ranked graph unifier (`Unifier`) and emits checked IR directly.
- [[map/core/evaluator|core/evaluator]] — `shell/evaluator/` is a CEK machine over checked CBPV IR: a configuration ⟨M, ρ | K⟩ of computation closure and stack of frames, the live `Shell` as store.
- [[map/core/shell-state|core/shell-state]] — `shell/runtime/` holds evaluated runtime values, a shell's state partitioned by lifetime, and the mooring; `shell/concurrency/` holds workers.
- [[map/core/builtins|core/builtins]] — A builtin is a manifest row binding a declared scheme to a Rust body; the page points at the row type, manifest, body modules and bundled-tool table.
- [[map/core/prelude|core/prelude]] — `core/src/shell/prelude.ral` is the standard library in ral, baked at build time and seated once into the runtime's Σ, shared by its shells.
- [[map/core/exec|core/exec]] — `shell/exec/` is the command, pipeline and redirect machinery the machine dispatches into; this page points at its files.
- [[map/core/io|core/io]] — `io/` carries a run's bytes and the terminal's capabilities: sinks, sources, edges and the terminal; this page points at its files.
- [[map/core/process|core/process]] — `process/` launches, groups, reaps, jails and cancels children; this page points at its files.
- [[map/core/path|core/path]] — `path/` turns names into held objects: the walk, handles and judgment markers, identity and collision keys, and rendering for OS rules.
- [[map/core/authority|core/authority]] — `authority/` resolves grants into stacked layers and judges requests in process: policy, grant, guard and the grant decoder.
- [[map/core/sandbox|core/sandbox]] — `authority/sandbox/` projects a grant onto each platform's OS sandbox (bwrap with Landlock and seccomp, Seatbelt, AppContainer) and holds the warrant trampoline.
- [[map/core/diagnostics|core/diagnostics]] — Every failure is one typed `Error` located by byte spans and rendered before it leaves core.
- [[map/core/engine-protocol|core/engine-protocol]] — One engine, one frame algebra and two carriers; this page points at `engine.rs`, `protocol.rs`, `carrier/` and `shell/run/report.rs`.
- [[map/core/transport|core/transport]] — What crosses a process boundary is first-order values, a marshalled parent and length-prefixed frames, each admitted on arrival.

### repl (`ral`)

- [[map/repl|repl]] — `ral/` is the `ral` binary: argv dispatch into an engine it boots in process and speaks to only through the engine protocol, driving one of two front-ends; its layers are `protocol`, `engine` and the front-ends.
- [[map/repl/startup|repl/startup]] — Startup classifies the process, parses and dispatches a `Mode`; batch runs scripts over the engine protocol using a definition in `engine.rs`.
- [[map/repl/loop|repl/loop]] — The REPL holds no `Shell`: a `Session` boots an in-process transport, dispatches the boot hook, and every line, prompt and hook is one dispatch through `ReplHost`.
- [[map/repl/frontend|repl/frontend]] — The session reads from the line editor only through `Frontend::read`; `minimal.rs` and `rustyline.rs` implement it, and `completion.rs` is the frontend-neutral completer.
- [[map/repl/plugins|repl/plugins]] — A plugin is a manifest, `[name, adds]`; handlers live engine-side, the hook table and state cells host-side.

### exarch

- [[map/exarch|exarch]] — `Product` holds the app settings, and `folders` manages shared folders. The entry point selects the frontend and model, composes policy and opens a run through `Host`.
- [[map/exarch/agent|exarch/agent]] — Every exarch agent attends on its own joined thread; these files hold the owner, address, mailbox, children, engine, fleet and host.
- [[map/exarch/frontend|exarch/frontend]] — A frontend addresses agents through the agent directory and observes the host's feed; these files are the bus, the record and the headless frontend.
- [[map/exarch/tools|exarch/tools]] — `agent/tools.rs` dispatches the `ral` tool; the shell's enquiry handler answers harness builtins, including helper launches.
- [[map/exarch/shell-eval|exarch/shell-eval]] — `run_shell` turns one tool call into one engine run; `report.rs` renders its report for the model and `surface.rs` decodes what the run surfaces.
- [[map/exarch/builtins|exarch/builtins]] — exarch's builtins are Rust atoms and harness verbs answered by the enquiry handler; the page names where each family lives.
- [[map/exarch/policy|exarch/policy]] — exarch's sandbox is ral's grant: `policy.rs` composes ceiling, restricts, deny and self layers into a `GrantStack`, and `policy/profile.rs` declares the built-in profiles.
- [[map/exarch/provider|exarch/provider]] — `provider.rs` is the LLM facade over genai; this page maps identity, credentials, provider sources, catalogs, streaming, retry and usage modules.
- [[map/exarch/tui|exarch/tui]] — The TUI draws the run feed on one UI thread using one `Scrollback` per agent.
- [[map/exarch/cards|exarch/cards]] — A card is a closed set of marks decoded once and drawn by one interpreter; the page names the decoder, encoder, renderer and block files.

### Desktop, synod and the VM stack

- [[map/desktop|desktop]] — `desktop` runs both `synod` and `exarch-gui` from their `DesktopApp` values, using the page, assistant and window modules and `desktop/ui/`.
- [[map/synod|synod]] — Synod is the office product over the desktop shell: its crate supplies persona, grants and prompts, and the machine it runs in is mapped under vm.
- [[map/vm|vm]] — The VM stack is five crates, `guest-abi`, `ral-guest`, `netgate`, `vm-manager` and `vm-image`, layered as the crate-layering decision fixes.

## related/ — how it compares

Each page sets one published system or tight cluster beside ral's own pages: what corresponds, what deliberately diverges, what ral could borrow. Each is keyed to ral's design by its `against` list.

### Calculi and types

- [[related/call-by-push-value|call-by-push-value]] — Levy's call-by-push-value is ral's surface design: ral grades the returner by producer rather than effect, puts the pipe outside the calculus and drops computation products.
- [[related/handlers-of-algebraic-effects|handlers-of-algebraic-effects]] — Plotkin and Pretnar's handler calculus, built on CBPV with shell operations as examples; ral is its tail-resumptive fragment, and the pipe is ral's primitive.
- [[related/rows-and-handlers|rows-and-handlers]] — Links types effects with the row machinery ral reserves for data; ral keeps rows off arrows and makes the world effects the handleable ones.
- [[related/system-c|system-c]] — System C is the typed account of what `grant` does dynamically: boxing is thunking, self-masking is capability-set subtraction, and ral keeps only the restriction half.
- [[related/extensible-records|extensible-records]] — ral keeps the update of one base, which has principal types, and refuses record concatenation, which has none.
- [[related/omnidirectional-type-inference|omnidirectional-type-inference]] — ral's coercions are local to a binding or a call and decided eagerly, so it keeps single-pass Algorithm J and accepts left-to-right sensitivity there.

### Concurrency and protocol

- [[related/asynchronous-effects|asynchronous-effects]] — Æff separates an operation's call from its answer as outgoing signals and incoming interrupts; the engine protocol is that picture, with the synchronous call kept primitive.
- [[related/structured-concurrency|structured-concurrency]] — Brackets release in LIFO order, which a sliding window does not follow; a nursery keeps one lexical exit over a changing set, and `gather` is ral's instance.
- [[related/process-lifetime-domains|process-lifetime-domains]] — Identity, containment, completion and owner-failure cleanup are separate obligations; only cgroups under a closed admission meet all four, which ral does only in the synod guest.

### Authority and isolation

- [[related/access-control-algebra|access-control-algebra]] — ral's grant is a fragment of Bruns and Huth's PBel over Belnap's FOUR, closed to a decision once; its exclusion-wins rule is deny-overrides, the fail-safe XACML algorithm.
- [[related/gvisor|gvisor]] — gVisor reimplements the kernel ABI in userspace; ral narrows what a program may ask the real kernel and leaves reimplementation-strength isolation to the synod guest.

### exarch tooling

- [[related/anchor-edit-harnesses|anchor-edit-harnesses]] — Anchor-based edit harnesses address a line by hash or tag instead of quoting it; exarch shares the stateless digest but widens the window until it is unique.
- [[related/pi-durable|pi-durable]] — pi-durable resumes checkpointed execution; exarch reconciles a causal record and requires input to continue.
