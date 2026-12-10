---
verified_at_commit: b1ae6b5a
verified_at_date: 2026-12-10
anchors: [Unifier, Generator, SiteMap, compile, compile_and_typecheck, CompileError, SessionSchemes, table::Table, Unit, Module, UseRefusal, file_options, check_options, bake_prelude, BakedPrelude, postcard, Capture, captured_string, Scheme, run_phrases]
---

# The compilation ladder: source to typed IR

Source text descends a fixed ladder, and each rung hands the next a different
artifact. `core/src/lib.rs` exposes the whole descent as two functions: `compile`
(parse → elaborate) and `compile_and_typecheck` (parse → elaborate → typecheck,
a `Result` whose `CompileError` is `Parse`, `Types` or `Use`).

- **Text → tokens.** The lexer reads characters into tokens with no
  context-dependent rules — there is one lexer, not the several a POSIX shell
  needs. ([[map/core/syntax|syntax]])
- **Tokens → flat surface AST.** The parser builds a single flat `Ast` enum.
  The flatness is deliberate:
  head classification (`^name`, `./x`, `~/x`, bare) happens here, but no
  desugaring does.
- **Surface AST → CBPV IR.** The elaborator is the *one* phase that knows about
  surface sugar. It enforces the [[design/cbpv|value/command split]] by binding
  effectful sub-expressions to fresh temporaries (a *binds* accumulator folded
  into `Comp::Bind` chains), resolves command heads against lexical scope, and
  splits each stretch of block definitions (SPEC §5.7) into its mutually
  recursive groups along the references that resolution itself finds; each
  lowers to an n-ary `Rec` with a projection per member. A statement sequence
  `a; b` is `Seq(a, b)`; a written `let`, including `let _`, is `Bind`.
  A block nests those continuations and the top level is a list of `Phrase`s
  (`Define` / `Run`). Lambdas bind names; destructuring becomes binds after
  the whole lambda chain, located at the parameters. Collection operands
  hoist in written order before their assembly primitive; interpolation
  hoists all parts, then renders and concatenates. A value head hoists before
  its arguments and runs before their hoists, whatever its type.
  Elaboration refuses a spread into a written value head or lexically bound
  head; checking refuses one into a builtin or session binding.
  `use` takes one written path (a constant word or uninterpolated quoted
  string). The elaborator's loader resolves that exact path at check time:
  sigil heads expand, relative paths anchor at the containing file, or the
  session cwd for a source with no file. The session's check-time environment
  and grant decide the read, not a surrounding form or an earlier command.
  The loader recursively checks the module against Σ alone and links its
  `Toplevel` and origin into `Use(Arc<Module>)`. A check-time chain bounds
  depth and refuses cycles; no runtime module stack is involved.
  What it emits carries no parser syntax
  ([[invariants/ir-pure-cbpv|ir-pure-cbpv]]). ([[map/core/elaboration|elaboration]])
- **IR → checked IR.** Single-pass Algorithm J (`Generator` over `Unifier`)
  infers types and constructs the checked IR directly in one traversal
  ([[design/types|types]], [[internals/type-inference|type-inference]]).

  - Each `Phrase::Define` collects its generalised binder `SchemeId` handles
    during the pass; after `Generator::finish` succeeds, `typecheck` snapshots
    each into a `Scheme` via `snapshot_scheme` so the schemes outlive
    the per-run unifier ([[invariants/schemes-leave-closed|schemes leave closed]]).
  - A `Pipeline` carries nothing per stage: every interior edge is a byte pipe
    allocated from position, so there is nothing to write
    ([[decisions/260809_pipes-are-positional-byte-wires|pipes-are-positional-byte-wires]]).
  - Boundary calls are η-expanded at their rule and stamped with
    `Site::placeholder`; after the unit succeeds, `ir::SiteMap` replaces each
    with its sealed `Site` under one fresh `UnitId`. Sites can retain weak
    variables, not just ground types; every registered boundary's declared
    result is deep first-order data.
  - At `let` (and `guard`'s acquisition), `bind_rhs` wraps a command
    (`F^w Unit`) directly as `cap M to d. decode d` (`CompKind::Capture`,
    `Prim::Decode`, built by `captured_string`)
    ([[design/capture|grades and capture]],
    [[internals/output-capture-and-detachment|output-capture-and-detachment]]).
  - Application is plain CBPV `C-App` (`A → C`): no implicit returned-thunk
    forcing is inserted ([[invariants/ir-pure-cbpv|the IR invariant]]).

  Generalisation happens at each `Bind`, not `Seq`, along the SCC structure the
  elaborator already found. A non-recursive group generalises at its own
  binding point by marking nodes with `rank > current_rank` as `Rank::Generic`. A
  mutually recursive group is checked once, monomorphic within itself, and
  generalised as its region closes.

  Every right-hand side runs. An arrow binds `U C`; the machine boxes the
  residual λ when it finds no argument (SPEC §17.8).

  This rung is the only source of inserted `Capture` nodes and runs on every
  evaluated path. The evaluator executes the explicit capture/decode terms;
  it does not decide where capture belongs. ([[map/core/typecheck|typecheck]])

`Unit::{Script, Host(&'static Table), Module}` states what a text is.
**A host file's tail is checked against its table during inference** (SPEC
§15.3), and how depends on whether the table is total or partial:

- A total table (the rc) is a closed record type. `comp_in` checks the last
  phrase against a producer of it, through binds, sequences and join arms, so
  the tail is any expression of the type. A record literal there is checked
  key by key by `check_options`, as `within` and `grant` are; any other value
  meets the type whole, a clash worded by the key that clashed. Nested
  `limits:` and `theme:` may be computed too.
- A partial table (a capability profile) is written. `file_options` descends
  elaborated binds and sequences in their lexical environment to the written
  tail: a record literal, checked by `check_options`. A bound record, spread,
  map or computed result is not written options (T0077), nor is a nested
  partial table such as `exec:` or `fs:` (T0079).
- Every rc key is present, as is every key of its nested `limits:` and
  `theme:` tables. `Setting(T)` is ``[`inherit, `set T]``: keep the
  existing setting or override it. A grant profile is partial, so `()` and
  an empty file set nothing. Each incomplete written table produces
  one T0081 listing its missing keys. Rc defaults hints cover every depth,
  with `` `inherit `` for missing nested settings.
- A key whose keys are data is a map, not a nested table: `handlers:` and
  `env:` (`Map String`). A closed vocabulary is a table: `limits:`, `theme:`.
  A written handler map is checked arm by arm, and a `plugins:` list written
  without a spread element by element against the manifest's type. Each key's type is a rule
  instantiated at its occurrence, as a builtin's is; a hook handler's grade
  alone is free, so the manifest's type is ground up to grades.
- Field equations are ordinary uses during inference and reach decoder
  admission sites before end-of-unit sealing. The type establishes the rc's
  shape; the rc's decoder and the plugin installer retain domain checks and
  trust the type for every hook and handler. Grant's decoder also validates
  grants received as data.

After `Generator::finish` succeeds, a module's public definitions are judged by
`undecided_exports` **before snapshotting schemes**. A public type reaching any
weak variable, data included, is refused at its definition, with the
boundary call's provenance. Finish errors take precedence. The importer
instantiates each accepted public scheme into a closed record; an importing
`let` generalises normally.

`typecheck` then mints one `UnitId`, snapshots each `Define`'s schemes,
snapshots first-use readmissions into `Toplevel.admits`, and — if the unit has
any boundary `Exec`s — rebuilds the phrases through `ir::SiteMap`. A stored
name whose scheme reaches a weak residual beneath a thunk or handle
(`delays_weak`) is refused at use in a later unit; accepted residual occurrences
remain plain variables. The walk follows the scheme's node graph in both data
and delayed contexts, so a shared cyclic node cannot hide a delayed residual. A
decided function beside undecided data is allowed. Recursive groups are memoised
by `Arc` identity during inference and sealing, so projections share one group.
An erroneous unit is refused whole and its inferred IR discarded.

Before any phrase runs, `run_phrases` readmits the whole checked `Toplevel`
against the `Env` supplied for its execution, using the session's fixings.
Only existing data needs readmission; no future argument, result or handle
payload owes a later check, and the runtime builds no contract IR.
This holds in every mode. `run_module` and `evaluate_closed` run under
`Env::new()` with Σ lookup in `Mode::Local`; they import no session names.
Exarch's agent library uses `extend_session`, whose definitions join the
session; the rc uses `stage_session`, whose definitions join the session only
when the rc is applied. A refusal returns the supplied environment
unchanged; no phrase runs. It names the use that imposed
the type, with the loaded file's own location and, for `use`, its loader context.
See [[map/core/evaluator|evaluator]].

A script's check is seeded from the live session — one `SessionSchemes`, the
scope's name→scheme map, handled names for diagnostics and the host's manifest.
A binding made in one run enters the next run's check at its inferred scheme
rather than a fresh variable. The evaluator installs each top-level bind's
scheme next to its value; rc `let`s above the options `return` use this same
path. A host installs a session value with `set_var` and an explicit
`Arc<Scheme>`, so every session binding has a scheme. A host installs a hook
or handler on the same trust: the value was checked, or built, at its key's
type, and installation infers nothing. Handler entries carry no schemes: head
typing and argument gates depend only on Σ and lexical bindings, not the dynamic stack.

The prelude is baked once at build time as a schema-less `postcard` blob of this
same IR, so any field added to `Comp`, `Val`, or `Pattern` invalidates every
emitted blob — a hazard closed by each host's build-dependency on `ral-core`,
which reruns the host's build script, whose one call to `shell::boot::bake_prelude`
(`core/src/shell/boot.rs`) is the only encode site; the only decode site
(`BakedPrelude`) lives there too, together as the host-embedding
seam ([[decisions/260610_host-embedding-api|host-embedding-api]]). The bake runs
the checker: it parses, elaborates, and hands the comp to `bake_prelude`
(`core/src/typecheck.rs`), which checks it against core's manifest and returns
the *annotated* prelude; each `Define` already carries its schemes, so there
is no second list. The
one blob — annotated IR — is returned as bytes, which the host's build script
writes to `OUT_DIR`; a host embeds it through the
`baked_prelude!` macro into a `BakedPrelude`, decoded lazily on first use. The typed IR is then handed to the
[[internals/evaluator-machine|evaluator]], which a host reaches only through the
synchronous framed run entries ([[decisions/260616_unify-turn-evaluation|unify-turn-evaluation]]).

`--check` follows the run's full engine boot, including profiles and recursion
limit, then dispatches `Program::Check` through the same compilation path
without evaluation. Root text registers before compilation because linking
registers nested sources. A static refusal retains its dispatch trail,
including filesystem denials stamped at their `use`; hosts render the rejection
at the protocol seam ([[map/core/diagnostics|diagnostics]]).

See also [[design/cbpv|cbpv]], [[design/types|types]]; map hub
[[map/core|core]]. The formal account is `docs/SPEC.md`.
