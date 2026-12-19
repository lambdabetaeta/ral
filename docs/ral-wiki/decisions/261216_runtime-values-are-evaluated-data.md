---
status: active
verified_at_commit: 4acbde62
verified_at_date: 2026-12-19
anchors: [Value, View, ListRef, MapRef, Value::close, Value::thunk, Value::builtin, Machine, Stack::step, Stack::resume, Handle]
---

# Runtime values are evaluated data

**A runtime value is evaluated semantic data where only thunks carry an environment and a builtin is a bare descriptor, and the CEK machine steps one configuration ⟨M, ρ | K⟩, delivering every returned value and failure to K at once.**

## Context

In call-by-push-value, positive values — scalars, bytes, lists, maps, variants and handles — are inert evaluated data, while only suspended computations (`U(C)`) close over lexical bindings. Keeping runtime values as unevaluated syntactic expressions paired with environments mixes runtime carriers into the compiler IR, and forces containers to retain parent environments across projections and list suffixes.

Equally, peeking inside a thunk's syntax to distinguish functions from zero-argument blocks breaks α-equivalence and CBPV extensionality, while wrapping conditional and case branches in value thunks adds indirection to both checking and stepping.

## Decision

- **Evaluated values; only thunks carry an environment.** Runtime values are evaluated data: unit, booleans, integers, floats, strings, bytes, persistent lists, key-ordered persistent maps, variants, thunks, builtins and handles. Only a thunk carries a lexical environment, restricted to its occurrences at formation ([[invariants/a-closure-keeps-only-what-it-mentions|a closure keeps only what it mentions]]). Denoting value syntax evaluates positive literals recursively (bounded by source nesting and wire IR admission) into evaluated containers that carry no environment. Records and maps share one key-ordered runtime map carrier while compiler syntax keeps them distinct for inference ([[decisions/260930_a-boundary-is-checked-against-its-type|a boundary is checked against its type]]). Bare tags allocate no payload, reference-counted payloads make cloning any runtime value O(1) in time and stack, and thread-local dismantling with reference-count-aware spine peeling keeps deep drops constant-stack and linear in what dies ([[invariants/value-depth-costs-no-stack|value depth costs no stack]], [[invariants/a-drop-costs-what-dies|a drop costs only what dies with it]]).
- **A builtin is its descriptor; no value holds a partial application.** A builtin value is its reference-counted builtin descriptor, so cloning it takes O(1) time and stack. Under-application is a function meeting its arguments: the checker suspends a function-typed `let` right-hand side as syntax, so an under-applied call binds a thunk ([[decisions/261102_the-checked-ir-is-the-calculus|the checked IR is the calculus]]).
- **Extensional `Block` shape for `U(C)`.** Every thunk and every builtin has one runtime shape (`Block`). Every thunk prints `<block>` and a builtin prints `<native NAME>`, preserving α-equivalence and CBPV extensionality.
- **One configuration in the CEK machine.** The machine is ⟨M, ρ | K⟩ stepped in one loop ([[internals/evaluator-machine|evaluator-machine]]): a returned value or a failure is delivered to K at once, and no state holds a returned value, a break or a function awaiting arguments. A λ or a forced builtin takes its arguments from K across only provenance and `try` frames; any other frame, `to` or the empty stack, raises `unapplied-function`, which checked code never reaches. Both `if` and `case` step computation arms directly.
- **Persistent lists and maps.** Empty lists and empty maps allocate nothing. Lists provide amortized O(1) cons and snoc, O(log N) prefix and suffix that drop skipped chunks directly, and small-side-push concatenation: when either side has at most 64 elements, its elements are pushed onto the larger side one by one instead of joining trees, avoiding relaxed-tree degradation on repeated small appends. Maps update persistently in O(k log M) while preserving left-to-right operand evaluation, first-spread-wins and explicit-beats-spread precedence.
- **Iterative token walks to and from first-order data.** Crossing between runtime values and first-order data runs iterative token walks that refuse blocks and handles as non-data (or scrub them to opaque placeholders) and assemble evaluated values directly in constant host stack ([[invariants/protocol-payloads-are-first-order|protocol payloads are first-order]]).
- **Flat-DAG child marshalling and withheld handles.** Child images intern shared environments, lists and maps into topologically ordered rows referenced by earlier row indices, with variant tag spines flattened onto each wire value so wire nesting stays bounded at any value depth. Wire IR admission enforces the same syntactic positive-value nesting bound as the parser, and a builtin crosses as its name alone, and a live handle crosses only as its title and arrives withheld ([[invariants/no-live-handle-reaches-a-child|no live handle reaches a child]]).
- **Pure compiler IR.** Compiler value and computation syntax carries no runtime-only variants — no bytes, builtins, handles or runtime builtin instruction.

## Rejected

- **Syntactic value closures with synthetic item placement.** Representing every runtime value as a pair of IR syntax and a closing environment with synthetic item bindings makes list suffixes and projected fields retain the parent's entire environment — leaking dequeued queue elements and sibling captures across projections and child images — causes quadratic probing on synthetic keys, and forces runtime-only variants into compiler syntax.
- **Separate function shape and `<|x| block>` syntax-peeking.** Inspecting a thunk's body to distinguish a function shape from a block shape and print its parameter names violates α-equivalence (renaming a parameter alters printed output) and CBPV extensionality (a block returning a function reports a different shape from a literal lambda of the same type).
- **Runtime-only builtin IR form and η-expanded λ-chains.** Entering a builtin through a generated λ-chain ending in a runtime-only builtin instruction embeds host dispatch in IR syntax and requires residual-chain reconstruction and validation across the wire.
- **Boxing a function at `to`, with partial applications as values.** A machine that boxes a stopped function or native at `to` or an empty stack needs a focus for stopped functions, a partial-builtin value with its own clone, drop, display and wire rows, and lets `M to x. N` take a function-typed `M` that the calculus does not type. Suspension as syntax removes all three.
- **Omitting live handles from marshalled child images.** Omitting a handle binding is not unbinding it: lookup falls through to Σ (dropping `lines ↦ h` exposes Σ's `lines`), removing a list element renumbers positions, and removing a record field changes the shape ([[invariants/no-live-handle-reaches-a-child|no live handle reaches a child]]).

## Consequences

- Projecting a field or dropping list prefixes releases unreferenced values and handles immediately, and child images ship no unreferenced sibling captures.
- Repeated cons, small concatenation, FIFO stepping and map accumulation stay linear or O(N log N) without relaxed-tree blowups or full-map copies.
- The compiler IR depends on none of builtins, shell runtime state, I/O or host records.
- Every suspended computation has one observable shape and α-equivalent display.

## Where

- `core/src/shell/runtime/value.rs`: `Value`, `Repr` (including `Repr::Variant { label, payload }` with `Option<Arc<Value>>` and `Repr::Builtin(Arc<BuiltinEntry>)`, making `Value::clone` O(1) in time and stack), `View`, `Value::thunk`, `Value::thunk_node`, `Value::builtin`, `Value::withheld`, and thread-local `DISMANTLE_QUEUE` `Drop` with refcount-aware iterative spine peeling (queuing `Handle::Live` alongside other nesting representations).
- `core/src/shell/runtime/value/list.rs` and `map.rs`: `ListRef` (`cons`, `snoc`, small-side-push `concat`, `prefix`, `suffix`, `alloc_addr`) and `MapRef` (`insert_many`, `alloc_addr`).
- `core/src/shell/runtime/value/first_order.rs`: `FOValue::walk`, `FOValue::scrubbed`, `TryFrom<&Value> for FOValue`, `Assemble for Value` and `From<FOValue> for Value`.
- `core/src/shell/runtime/close.rs` and `env.rs`: recursive `Value::close`, `Value::close_argv`, `Env` and `Env::restrict`.
- `core/src/shell/evaluator/machine.rs` and `assemble.rs`: `Machine`, `Stack::{step, resume, next_arg, enter}`, `eval_list`, `eval_update`, `eval_map`.
- `core/src/shell/concurrency/handle.rs`: `Handle::Withheld`.
- `core/src/marshal/{wire,write,read,read/ir}.rs`: `Wire`, `Row::{Env, List, Map}`, `WireValue`, `Foot`, and `admit_val`'s `NESTING_DEPTH_LIMIT` bound on positive value syntax.
- `core/src/ir.rs`, `core/src/elaborator/branches.rs`, `core/src/typecheck/generate/control.rs`: pure `Val` / `CompKind` with `Arc<Comp<D>>` arms on `CompKind::If` and `CaseArm`.
