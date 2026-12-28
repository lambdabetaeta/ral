# Builtins

**A name is a builtin exactly when the value language cannot express it: it reaches the world or shell state, is a base computation, or needs a type no binding can have. Its manifest row binds its declared type to its body.** The prelude is written over the builtins, so anything expressible as a function over values and thunks is a prelude binding, not a builtin.

## Why a capability earns a Rust body

- **It reaches outside the value language.** A structured OS query (`list-dir`, `file-info`, `glob`, `resolve-path`) or the shell's own state, which a spawned process cannot touch (`cd`, `cwd`, `warn`, `ask`). A query is a syscall bridge: it answers with records and lists, so a shell-out to `stat` or `ls` and a re-parse of its text never arises.
- **It is a base computation.** The prelude has no smaller pieces to build it from: the regex engine, string transforms, in-memory UTF-8 decoding (`bytes-to-string`), structural comparison dispatched on the runtime value (`==`, and `elem`, which ral could write over `==`, but then `nub` and `contains` would pay an evaluator step for every comparison), stable ordering of positions (`sort-indices`), scalar coercion.
- **Its type cannot be given to an ordinary binding.** A decoder returns an `A` the byte stream decides, an encoder writes, and `fail` diverges with an open result ([[design/codecs|codecs]], [[design/types|types]]).

A filesystem effect is none of these. There is no `copy-file` or `make-dir`: `cp`, `mv`, `rm` and `mkdir` own them, and a second spelling would be a second thing to keep capability-checked ([[design/name-resolution|name-resolution]]).

`use`, `spawn` and `gather` are not builtins either: each needs a machine frame or check-time linking ([[design/control-operators|control-operators]]).

The prelude defines `each` and `fold` by tail recursion, `map` and `filter` by `fold`, and `sort-list` and `sort-list-by` by `map`, `sort-indices` and `nth`. Only `fold-lines` among core builtins applies a function: it holds one buffered reader across calls ([[design/codecs|codecs]]).

**A prelude combinator that collects values cannot be polymorphic in its callback's grade.** A [[design/capture|`let`]] fixes an undecided grade to `p`, and a command would contribute only `()`. That does not warrant a second, uncoerced binder beside `let`. A traversal frame per combinator would add machine rules for library functions outside the [[invariants/a-primitive-takes-only-values|IR partition]].

**A temporary path is a structured acquisition.** `temp-dir` and `temp-file` return a fresh path, under the shell's `TMPDIR` as `within [env: …]` scopes it, only if `rm`, bundled or on `PATH`, is admitted by the active grants, because a program should make only what it may remove. The prelude's `with-temp-dir` and `with-temp-file` pair the acquisition with its removal in a `guard`.

**`glob` passes over hidden names that the pattern does not write; `glob-all` is the same without that rule.** It is a second name rather than a flag, since a name has one arity and `*` should not change meaning by an argument. It is why there is no recursive listing builtin: `within [dir: $root] { glob-all '**/*' }` is one, with `file-info` for the rest.

## The manifest

**A builtin is one manifest row; its facets cannot drift apart.** A row binds its names, a doc line, a type rule, a body and an optional diagnostic facet.

- **Arity is derived, not declared.** The checker reads a value row's arity off the curry depth of its closed type scheme, so the arity it enforces is the one the body assumes ([[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]]).
- **The facet says what a misuse means for this verb**, which no scheme can state: an argument written to a decoder is a misreading of where the bytes come from.
- **Everything a type can state is in the scheme**, including whether a row writes: that is its result grade, `Command`, not a facet ([[design/capture|capture]]).

The core manifest has three sets:

- `CORE_BUILTINS`: value rows. A row is a curried, first-class function (`$upper`), installed in the base signature as a native value and reached as a binding.
- `BOUNDARY_BUILTINS`: the decoders (`from-json`, `from-jsonl`, `from-json-at`, `from-csv`) and `env`, whose bodies receive the call's solved type and admit data against it ([[invariants/a-boundary-returns-data|a-boundary-returns-data]]).
- `CORE_ARGV_BUILTINS`: argv rows, of which `echo` is the only one everywhere; an engine in a guest has `apt` and `apt-get` too ([[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]). An argv row takes `[String] → Command` by construction, has no arity and no curried form, and lives at the bottom of the handler stack ([[internals/handler-dispatch|handler-dispatch]]).

The two conventions show in the source: `warn` takes one `String`, so `$warn` is a value; `echo` takes an argv, so there is no `$echo`, and a handler stacked on `echo` intercepts it ([[decisions/260819_diagnostics-are-a-builtin|diagnostics-are-a-builtin]]).

**The manifest is a boot manifest, not a resolution layer.** Natives are bindings and argv builtins are handlers; the runtime installs the sets and the checker's signature is read from the same list, so the two cannot disagree. A binding under a native's name shadows it ([[design/name-resolution|name-resolution]]).

## Hosts and bundled tools

- **Host layers install their own builtins above core.** The REPL's editor builtins (`_ed-*`) and exarch's atoms sit beside core's sets in `Builtins`; core never inspects them, and a name that collides with a core builtin fails the boot. Some core-implemented entries are host-optional so a host that cannot honour one omits it: `watch`, `detach`, and `surface` (exarch installs its own as `exarch-surface`) ([[invariants/a-host-lacks-what-it-cannot-run|a-host-lacks-what-it-cannot-run]]).
- **exarch's `mcp-list` and `mcp-call` are builtins and not prefixed `exarch-`**, since they act on the world; the prefix marks an operation on the agent itself ([[design/mcp|mcp]]).
- **A host operation is a builtin only if its answer is needed.** A plugin's handler is given the line and returns what to draw or do, so changing, drawing and running are values, not operations; history, parsing, state, clipboard, hyperlinks and an interactive command answer something ([[map/repl/plugins|plugins]]).
- **Bundled coreutils, diffutils and `rg` are not builtins.** They are programs: a bare invocation is always a re-exec'd child of ral's own image, so it shares an external's admission, wait and confinement ([[invariants/ral-is-one-executable|ral-is-one-executable]]). The child is not optional: the tools read and write process-global state (descriptors, environment, cwd, uucore's exit-code cell), which ral keeps on the shell, so running one in process is sound for no booted shell.

The families and their types are SPEC §15; the files holding the bodies are [[map/core/builtins|map: builtins]].
