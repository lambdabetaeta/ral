---
status: active
amended_by: [decisions/261102_a-written-key-is-a-name, decisions/261206_single-pass-graph-hm]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [BOUNDARY_BUILTINS, BuiltinEntry::boundary, Decl::is_boundary, Site, Site::admit, Fixings, readmit, Generator::boundary]
---

# A boundary is checked against its solved type

**A boundary admits a decoded value against the type the checker solved at its call; it never converts, and its result is data.**

## Context

Hindley–Milner cannot know the shape of a value decoded from JSON, CSV or the environment, but the checker does know what the program does with it. Checking the value against that use turns a failure that would surface later and elsewhere into one that names the field and the line that needed it. For exarch this matters most: `$r[reply][verdict]` on a child's reply fails at the `` `read ``, saying `/reply/verdict` is missing.

## Decision

- **The boundary set is the builtins registered as boundaries.** Core registers `from-json`, `from-jsonl`, `from-json-at`, `from-csv` and `env`; a host registers its own (exarch's `exarch-agents`, `exarch-pins` and `exarch-transcript`, the editor's `_ed-state`). A registered boundary's body is handed the site of its call. A linked module is not a boundary ([[decisions/260606_cacheless-module-loader|cacheless module loader]]).
- **The site is on the call.** The checker marks the call's result weak ([[decisions/260930_a-let-generalises-what-is-not-weak|a let generalises what is not weak]]), and at the unit's end seals the solved type as a `Site`: a graph with one node per variable root, so cycles close and sharing survives, keeping the span that imposed each structure and each free variable's kind. The site travels with the IR, so an engine child admits too. There is no check frame: a frame would see the value only after the boundary had let it go.
- **`Site::admit` walks the value and the graph together:**
  - a ground scalar position needs that scalar's head; a JSON `3` is an `Int` and `2.5` a `Float` there as under a variable, and a boundary never reads `3` as `3.0`;
  - a free variable is checked against its kind alone at every occurrence; the one exception is a weak `comparable` variable, which is fixed at its first scalar to numbers or to text, because ordering a number against text is the one operation that fails on two admissible values of different types;
  - an open row checks the fields it names and its tail's deep bit the rest; a closed row requires exactly its fields, so a decoded value joined with a closed record literal refuses an extra field rather than dropping it;
  - a block position needs a closure.
- **The report is a pointer.** A mismatch names an RFC 6901 pointer into the value, what was found, what the script uses it as, and the line of the use that imposed it, with a secondary caret on that use.
- **A boundary used as a value is η-expanded,** so `$from-json` is `{ from-json }` and an under-applied call is saturated; the block holds a call that carries a site.
- **Residual data is readmitted.** A stored name whose type is weak first-order data is admitted again, against the type a later unit solved for it, before that unit's first phrase ([[invariants/a-weak-type-beneath-a-thunk-does-not-cross-units|a weak type beneath a thunk does not cross units]]).
- **`from-json-at tokens` walks reference tokens** (an object member by exact key, an array element by canonical decimal), so a path needs no escaping and a miss names the pointer prefix and the keys or the length.
- **The perimeter is a test.** A builtin whose scheme quantifies a variable only its result mentions is a boundary or diverges ([[invariants/only-a-boundary-decides-a-type|only a boundary decides a type]]), and every boundary's result is data ([[invariants/a-boundary-returns-data|a boundary returns data]]).

## Rejected

- **Declared casts,** which are unsound.
- **A JSON sum type,** which is verbose and is why `from-json-at` exists.
- **A check frame wrapping the call:** the boundary knows what the frame would have to be told.
- **Reading a JSON integer as a `Float` where the type says so:** a decoder that converts by type is a second decoder.
- **Fixing every free variable at its first scalar,** which refuses `for $xs { |x| echo $x }` over `[1, "a"]`, a parametric use.

## Where

- `core/src/shell/builtins.rs`: `BOUNDARY_BUILTINS`; `core/src/builtin.rs`: `BuiltinEntry::boundary`; `core/src/typecheck/builtins.rs`: `Decl::is_boundary`.
- `core/src/typecheck/generate/call.rs`: `Generator::boundary`; `core/src/typecheck.rs`: `typecheck` seals each call's site.
- `core/src/ty/site.rs`: `Site`, `Fixings`; `core/src/shell/runtime/admit.rs`: `Site::admit`; `core/src/shell/evaluator.rs`: `readmit`.

See [[design/codecs|codecs]] and [[design/records-and-maps|records and maps]].
