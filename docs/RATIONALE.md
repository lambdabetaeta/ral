# `ral` — design rationale

The [specification](SPEC.md) says what `ral` is. This document says why it has
that shape: which distinctions carry the design, what follows from them, and
what each choice costs. It is motivation, not contract; the specification is
normative where the two disagree.

**`ral` is a shell that refuses to confuse data with action.** A shell has two
jobs: compute with values, and cross into an operating system. `ral` keeps those
jobs separate, then gives them explicit ways to meet.

The argument has two foundations:

- *call-by-push-value* separates inert values from commands which do work;
- an open external call is an *algebraic effect operation*, interpreted by a
  handler or, by default, the operating system.

The rest follows in layers: surface and scope; pipelines and structured
crossings; handlers and grants; failure and the grammar which remains.

## Values and commands

**A value *is*; a command *does*.** A string, list, record, or block may be
named, passed, and inspected without running anything. A command may read,
write, return a value, or fail.

Conventional shells collapse these categories. A string can be data, a command
name, or source to be split and evaluated again. Captured output is therefore
re-lexed, word-split, and glob-expanded. `ral` refuses that round trip: once bytes
become a value, the value is never silently turned back into source.

Call-by-push-value supplies the formal account. A block `{ M }` *thunks* a
command into a value; `!` forces it. A parameterised block `{ |x| M }` is the
same abstraction awaiting an argument. Blocks therefore replace the several
mechanisms conventional shells keep apart:

- functions;
- command handlers;
- `eval`;
- subshell bodies;
- handlers and callbacks.

A bound block in head position is forced implicitly, so `greet alice` remains
ordinary application. So is a block that a call returns with arguments left for
it, as in `make 2 3`, and a name that stands as an arm of `if` or `case`.
Everywhere else the crossing is visible.

Capturing byte output in a `let` decodes it as strict UTF-8, strips one trailing
newline, and binds a `String`. Invalid text fails with a hint to finish the
pipeline with `from-bytes`. The convenience is deliberate, but so is the
strictness: text is easy, a capture never corrupts binary data to pretend that
it was text (`echo` of `Bytes` does, being a display).

The cost is explicit suspension and forcing. `ral` pays it because an invisible
crossing from data to execution is dearer.

## System calls are algebraic effects

The value/command split leaves a question: what is an external command?
**A call such as `git status` is the performance of an algebraic effect
operation.** The operation is the open name and its arguments; its
interpretation is supplied separately.

Head lookup first offers a name to the language's bindings — bindings are the
primitives' home, so this is one lookup, not two. If the bindings decline it,
the name belongs to the open command interface. A handler may interpret it
in-process; otherwise the operating system resolves and runs it. The program
says *which operation to perform* without baking in *how that operation is
performed*.

This claim is about the shell's external-process boundary, not every host call
made by the implementation. `list-dir` and `file-info` reach the kernel, but
they are closed, structured primitives: their meaning is fixed by `ral` and their
result is a value. `git` is open and interpreted. Openness, not mere contact
with the kernel, marks the effect boundary: a name is a value or it is handled,
and the handler stack's base is the host's interpretation of the command-shaped
names.

Several consequences follow:

- authority is permission over operations, so it is checked where an operation
  would be performed;
- a failure is an operation's exceptional outcome, not a `Bool`;
- an audit is a trace of the operations that reached the world;
- a handler may replace an operation's interpretation;
- `grant` may narrow the set of permitted operations.

Handlers do not need first-class continuations for this domain. An external
operation happens once, returns once, and the ordinary continuation consumes
its result. `ral` therefore keeps the continuation implicit and resumes it once
in tail position.

## One form, one meaning

**The surface makes the value/command boundary visible rather than recovering
it from context.**

- `$name` retrieves a value. It never performs command lookup.
- `!$block` forces a stored command.
- `^` runs the program that a text names; a path at the head is short for it.
- A bound name in head position is application, a convenient implicit force, and
  so is a returned block given the arguments left over; an arm of `if` or `case`
  is the other.

The same rule explains why `ral` breaks from POSIX. POSIX compatibility requires
word splitting, `$IFS`, glob expansion on unquoted variables, and several
context-sensitive quoting and lexing modes. Those mechanisms are not an
incidental syntax to emulate; they are the data/source collapse `ral` is built to
avoid.

`ral` consequently has:

- one lexer, whose only mode besides the ordinary one is for the expressions of
  `$[…]`;
- no implicit word splitting or globbing;
- interpolation for construction rather than quoting for protection;
- strings for paths, because a path no longer needs a second quoting
  discipline;
- one `$[...]` expression language for arithmetic, comparison, and Boolean
  logic.

Outside quotes, `$dir/file` is refused: whitespace separates words and nothing
joins them, so the error offers both readings, `$dir /file` and
`"$dir/file"`. The quoted form is one constructed string. Quoting
concatenates; it does not disinfect.

The cost is real: POSIX habits transfer imperfectly, and scripts are rewritten
rather than ported. The gain is a surface small enough to hold in one head,
with no form whose meaning changes behind the reader's back.

## A written key is a name

**How a key is written decides what it reads; quotes do not decide a type.**
A word or a constant quoted string names a record field, a whole number reads
a list element, and a computed string reads a map value. `["host": db]` is a
record; `[:, host: db]` is a map on written keys. A computed list position
uses `nth $i $xs`.

Each read has one typing rule: record projection, list indexing, or map lookup.
No read waits for another use to choose its container, defaults a type's shape,
or makes a helper monomorphic. Naming a helper therefore preserves its
principal type rather than changing what the same body may read.

External data need not choose between records and maps in advance.
`from-json`, `from-csv` and `env` admit each result against the type the script
uses at that call, before the value escapes. CSV and environment cells remain
text: a numeric use is refused when the data is read in, not silently
converted. The cost is one explicit word, `nth`, for a computed list position;
the gain is one meaning for each written read.

## Lexical data, dynamic authority

**Data is lexically scoped; ambient authority is dynamically scoped.** The two
kinds of context answer different questions and should not share a mechanism.

A `let` binding is immutable. Re-`let` introduces a fresh binding which shadows
the old one, and a closure captures the bindings present where it was defined.
A name's meaning is therefore its defining expression, not the history of
assignments which happened to precede its use.

Stateful iteration threads state explicitly through `fold`, `reduce`, or
`fold-lines`: the step returns the next accumulator. Likewise `map`, `cross`,
and `par` collect returned values, not output. `each` needs no value, so it
can run a command directly. Where a value is required, a block such as
`{ |x| echo $x; return () }` lets the output through and supplies `()`.

Giving up mutable accumulators buys local reasoning and safe concurrency:
a `spawn` receives an isolated copy of the captured environment, with no
shared cell on which parent and worker can race but the handles, whose results
are claimed once.

The working directory, environment overlays, and capability restrictions
follow the call instead. `within` and `grant` scope this context for a body's
extent. Command lookup also starts with the caller's handlers, but a selected
arm runs with fewer of them, as described below.

The braces show where a context begins; dynamic reach ensures that a callee
cannot escape it merely because it was defined outside.

## The pipe is the operating system's

**A pipe carries bytes, because that is what the boundary it names carries.**
The surface keeps exactly the composition its model can state, and nothing
more.

- Every interior edge is a positional operating-system byte pipe, connected from
  the left stage's stdout to the right stage's stdin — a fact about stage
  position, not a promise that either side writes or reads. A ral-written
  stage runs on its own thread; an external command runs as its own process;
  every external in the pipeline, however deeply nested (those of a worker
  spawned in a stage apart), shares one process group the parent shell remains
  outside of.
- Values are combined by application and `let`, the ordinary composition of
  the calculus. There is no second, value-shaped pipe to learn, and no rule
  the model would have to invent to describe one.
- Only the *final* stage may return a value, which is the pipeline's own
  result rather than an edge. A decoder is therefore a legal tail.

The parent must remain outside a pipeline's process group so it can hand
the terminal to the group and later reclaim it. A shell cannot both manage a
foreground group and be one of its members.

Typed codecs make the crossing explicit. `from-X` consumes bytes and returns a
value; `to-X` consumes a value and emits bytes. A value cannot drift into an
external command merely because its printed form looks plausible.

Failure is independent of this routing. `|` moves data; it does not branch on
success. A failing stage fails the pipeline, while `?` and `try` decide how to
recover.

The cost is isolation. A `ral` stage inside a byte pipeline is a subshell:
its working-directory, environment, handler, and module changes do not flow back
to the parent, whether the stage ran on a thread or as a process (a worker it
spawns is the session's, or the enclosing `gather`'s, a script being one, and a
handle it claims stays claimed). Only the pipeline's data and
final value cross the boundary.

## Structured values cross once

The operating-system boundary has three deliberately different routes:

- *queries* such as `list-dir`, `file-info`, and `glob` return structured
  values directly;
- *bytes* cross through redirects and the typed `from-X` / `to-X` codecs;
- *effects* retain command names such as `cp`, `mv`, `mkdir`, and `rm`.

A query belongs on the value side because parsing the textual output of `ls` or
`stat` would perform a bytes-to-text-to-record round trip for no benefit. An
effect stays a command because a second structured spelling would add no value
and create another path which capability enforcement must cover.

This also keeps danger legible. Recursive destruction is written `rm -rf`; no
pleasantly named `remove-file` primitive gets to decide, invisibly, whether
recursion is required.

Structured results need types which compose. `ral` uses Hindley–Milner inference
with Rémy rows: a row slot is a label and a type, with no presence flags. A
record spread is an update, `[...$r, k: v]`: the spread comes first, it replaces
fields its record already has (a field may change its type), and it never adds
one. Labels are therefore distinct, and no absence predicate or restriction
operator is needed.

The cost is that a record cannot be extended by spreading. A new field is
given to the record from the start, the record is nested (`[cfg: $cfg, total:
…]`), or a map is used (`[:, ...$cfg, total: …]`) when the keys are data. Only
the dynamic context re-exposes what it shadows, since a scope changes it for
its body alone.

## Effect handlers reinterpret external names

**A handler supplies another interpretation for an open operation.**

`within [handlers: [:, git: H], handler: K] { body }` installs interpretations for
the dynamic extent of `body`. Value lookup comes first: a lexical binding,
a native, or a prelude function wins over a handler of the same name. A caret or path head skips the handler
stack entirely.

Handlers in `ral` are deliberately restricted:

- *deep*: the handler remains installed for later operations in the body;
- *innermost-first*: the nearest frame that handles the name wins, using its
  named arm before its catch-all; a catch-all skips base commands;
- *self-masking*: an arm sees only the frames outside its own and the frames
  it installs. A handler installed nearer the call cannot intercept commands
  in the arm;
- *tail-resumptive*: the returned value replaces the operation and the body
  resumes once, without a first-class `resume`.

Self-masking makes wrap-and-forward finite:

```ral
within [handlers: [:, git: { |args| git ...$args }]] {
  git status
}
```

This matches the scoping of handler clauses in Plotkin and Pretnar: the
nearest handler interprets the operation, and operations in its clause go
outward. The restriction is on handler lookup alone. The arm still uses the
call site's directory, environment, grants, redirects, captures and audit
trail. A wrapper forwards text arguments as it receives them, so a relative
path must have the same meaning in the arm as at the call site.

The calling convention comes from the boundary being interpreted. A per-name
handler is a unary function receiving the whole argv as one `List String`; the
catch-all is a binary function receiving the name and that list. The element
type is what substitutability demands rather than a simplification: a handler
exists to stand in for a command, and a command is sent text, so an arm which
expected typed arguments could not be put in that command's place. Every
argument is therefore rendered on the way in, and an arm reads `'1'` where the
call site wrote `$[1]`.

Ordinary functions still have the parameter list declared by their lambda.
There is no variadic exception in the value calculus: command dispatch packs
variable arity into an argument list. Base commands consume the original
values; handler arms and external commands receive rendered strings.

Arity is the handler's type, not its spelling, and every handler is checked
statically: in `within` and the rc where it is written, and in a plugin's
manifest at its element of `plugins.ral`. Installation checks only that each is
a block. Inferring arity at dispatch would be unsafe under currying: a binary
lambda given one argument waits for a second, so a malformed handler would fail
far from its cause, or take an argument meant for something else.

`handlers:` is a map everywhere, with type `Map(U([String] → Command))`.
Its keys are data, so a table may be computed, bound, or extended by a spread;
a record is not silently converted to one. The option names of `within`
remain syntax, but their values are ordinary values. A written handler map is
checked entry by entry so each diagnostic names its command and points at its
handler. Other values, and the rc and manifest fields, take one equation
against the map type. Written map labels inform diagnostics in the body,
never typing. The static check is total.

Every handler is a command: a named arm has type `U([String] → Command)`,
the catch-all `U(String → [String] → Command)`, independent of the name and Σ.
An argv manifest row likewise has `[String] → Command` by construction, with
no type rule a host could vary. A handler changes interpretation, not typing:
Σ and lexical bindings determine the head's argument gate — in-shell for a
base frame, external for every other command name. The stack contributes names
only to diagnostics, never persisted arm schemes. Handling `ls` cannot make
`ls [1, 2]` valid.

Persistent handlers come from the host, between units, through the rc's
`handlers:` and a plugin's `` `handlers `` entries. Scoped handlers use
`within [handlers: …]`. No statement or builtin value installs persistent
handlers; an interactive helper is an ordinary `let`-bound function.

The cost is expressiveness `ral` does not need: handlers cannot capture, discard,
or invoke a continuation more than once. In return, their control flow matches
the once-only external operations they interpret.

## `grant` attenuates authority

**`grant` is authority over effects, narrowed by intersection.**

`grant [exec: ..., fs: ..., net: ...] { body }` places a visible bound around a
body whose dynamic extent includes every callee. Each capability axis composes
by itself, but for one tie: what may run may be read.

- an omitted axis inherits the ambient authority;
- a named axis can only narrow it;
- nested grants meet;
- a denial cannot be reopened by an inner grant.

The body still evaluates in the caller's process. `ral` checks operations it can
see at their in-process dispatch point, and confines spawned children with the
platform sandbox. These are complementary enforcers: the OS cannot see a
structured action `ral` performs itself, while `ral` cannot inspect every action a
child performs after `exec`.

Relative filesystem paths are resolved against the scoped working directory
before policy matching, with aliases such as symlinks accounted for. A
`within [dir: ...]` inside a grant therefore changes where a path starts, not
which paths the grant permits.

Network restriction has no in-process substitute because `ral` exposes no network
primitive. Where the platform cannot confine a child's network access, a
network-restricting grant fails closed.

The capability model is deliberately honest about its limits. A bare permitted
command name still depends on `PATH` integrity, path checks face the usual
time-of-check/time-of-use surface, and platform sandboxes differ. These are
limits to address, never reasons to pretend that an advisory check is a
sandbox.

This boundary is also used by `exarch`: an agent run executes beneath a
host-supplied grant on the same dynamic stack.

## Failure is not truth

**Failure is a runtime outcome; `Bool` is a value.** `ral` never asks a Boolean to
stand in for an exit status, or an exit status to stand in for a proposition.

- `if` branches on a `Bool`;
- `?` tries the next command only when the preceding command fails;
- `try` turns a failure into an error record and chooses recovery;
- `exits` hands over a status that it lists, and `passes` makes a `Bool` of 0
  and 1; a failure of ral's own has 125, so it is never the "no" of 1;
- `guard` shields acquisition, passes the resource to the body, and releases
  it with the body's ending; the release cannot consume that ending, but a
  release that halts pre-empts it;
- `audit` turns execution, including failure, into structured data: a report
  pairing an `outcome` — `` `ok `` of the value, or `` `err `` of the very
  record `try` would have handed a handler — with the `trail` of what
  happened. One failure vocabulary serves `try`, `poll`, and `audit`, so a
  reader learns it once.

A predicate returning `false` succeeds with the value `false`. Conversely, an
external tool whose exit status is data must be handled explicitly. This is why
`ral` has no command-level `||`: `try` already expresses recovery without adding
another precedence relation against `?` and `|`. The `||` inside `$[...]` is
only Boolean disjunction.

A shell takes every failure for "no": `if grep` skips its branch where nothing
matched, and as well where the pattern is wrong or there is no `grep`. In `ral`,
`passes { grep -q p f }` is `false` only in the first case, and fails in the
others: ral's own failures have 125, as those of `env` and `timeout` do, and
never 1.

## The grammar is the residue

Most control flow is library: `for`, `map`, `each`, `retry`, `attempt`, and
`with-temp-*` are ordinary functions over values and thunks. A construct is a
control operator when it is a named form whose meaning needs the machine, or a
worker, across an operand's whole dynamic extent: for a frame that intercepts
or releases at its end, or for a dynamic context set for its body, which the
machine alone can do without a nested run. Typing plays no part: `try`,
`guard`, and `gather` have ordinary Hindley–Milner types.

Exactly nine control operators qualify: `within`, `grant`, `try`, `exits`, `guard`,
`audit`, `spawn`, `gather`, and `use`. They scope handlers and context
(`within`), capabilities (`grant`), halts (`try`, `exits`, `guard`), observations
(`audit`), ownership of work (`spawn`, `gather`), or the unit that is evaluated
(`use`). A native function could run such an operand only on a nested machine,
losing tail position and meeting the nested machine limit. The list combinators
are prelude functions, so recursion through `map` uses the same stack as a
direct call. Only `fold-lines` among core builtins applies a function: it must
keep one buffered reader open across calls to the step.

Capture `!{…}` and redirection also scope machine frames, but are not named
forms: they are already syntax in block and command notation. `if`, `case`,
and `?` remain syntax because their set of alternatives is syntax, not because
their types demand it. They do not enlarge the primitive dynamic machinery.

The small core is therefore not another foundation. It is what remains after
the value language, effect boundary, and scoping discipline have done their
work.

## Influences and relatives

- **rc** and **es**: lists and functions as values; control structures in a
  library.
- **Algol 60** and **Modernised Algol**: block structure, lexical scope, and the
  distinction between a value and a computation producing one.
- **Levy's call-by-push-value**: values, computations, thunks, and forcing.
- **Plotkin and Power; Plotkin and Pretnar**: algebraic operations and handlers.
- **Haskell** and **Backus**: immutable bindings, combinators, and equational
  reasoning in the pure fragment.
- **Tcl**: commands as ordinary names resolved at evaluation time.
- **Shill** and capability systems: explicit, attenuable authority.
- **Leijen**: extensible records with scoped labels.
- **JavaScript** and **Rust**: destructuring, closures, spread, and string
  interpolation.

The closest contemporary relatives are **YSH/Oil** and **nushell**. YSH/Oil
retains POSIX compatibility; nushell requires structured data throughout a
pipeline. `ral` chooses neither. It keeps Unix byte pipelines where bytes are the
right interface, values where values are the right interface, and a typed,
explicit crossing between them.
