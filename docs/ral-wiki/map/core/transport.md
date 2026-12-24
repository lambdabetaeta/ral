---
generated_at_commit: 680e4796e625b408ca4fc68ab140f4b08b282bfb
generated_at_date: 2026-12-24
covers_paths: [core/src/marshal.rs, core/src/marshal/, core/src/shell/grant/spawn.rs, core/src/data.rs, core/src/data/]
---

# Map: core / transport

**What crosses a process boundary is first-order values, a marshalled parent and length-prefixed frames, and each passes an admission on arrival; this page points at `marshal/`, `shell/grant/spawn.rs` and the wire files.** Pipeline stages cross nothing: they are threads ([[decisions/260902_stages-are-threads|stages-are-threads]]). The frame algebra is [[map/core/engine-protocol|engine-protocol]]; the laws are [[design/engine-protocol|engine-protocol]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]] and [[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]].

## First-order values

- `data.rs` — `FOValue`, the one first-order vocabulary, with no arm for anything but data; its containers `Items`, `Entries` and `Payload` drop in a loop (`shed`, `dismantle`) ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]]).
- `data/token.rs` — `Token` and `FOValue::tokens`, a value's pre-order walk, and `assemble`, which builds any `Assemble` tree from one; `Clone`, `PartialEq` and `Debug` for `FOValue` are these loops.
- `data/datum.rs` — `Datum`, the strict codec every typed payload uses (`encode`, `decode`, `as_datum`). `#[derive(Datum)]` and `#[derive(Typed)]` (`ral-derive/src/lib.rs`) read a type's codec and its ral type off its declaration: a struct is a record, an enum a variant, a struct of one unnamed field that field, under kebab-case names unless `#[datum("name")]` gives another. `u64` and `usize` use the full-range `Count` codec in `fact/error/shared.rs`; `UnsignedInt` keeps the written ral `Int` boundary explicit.
- `data/json.rs`, `data/json/` — typed JSON boundaries: `JsonDocument` (syntax with source ranges), `decode_structural`, a type's own serde over that document, and `serialize_structural`, whose `Serialize` must be total; every refusal is a `DecodeFailure` at its JSON path ([[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]]).
  - `data/json/raw.rs` — `RawFOValue` is a data node's text, not a tree: `from_value` writes it in `JsonDialect::Transport`, `validate` walks its parsed arena into `assemble`; `RawDatum` wraps it. `FOValue`'s serde delegates to it.
  - `data/json/de.rs` — the structural decoder. It hands a node named `RawFOValue::NODE` over as its source text instead of descending, and reports what a type's own reader refuses as `DecodeCause::Refused` at its path.
  - `data/json/write.rs` — `write` drives `serde_json`'s formatter from data tokens in a `JsonDialect`: `Transport`, `Codec` (`to-json`), `Legible` (`--audit`) or `Conventional` (exarch's headless result).
  - `data/json/user.rs` — `read`, any JSON document as data, for `from-json`.
- `data/bytes.rs`, `data/byte_encoding.rs`, `data/string.rs`, `data/finite.rs` — `Bytes` (base64 in JSON), the shared `Str`, and `Finite`, a float that is neither NaN nor infinite by type (a non-finite one on the wire is `DecodeCause::FiniteBits`).
- `data/print.rs` — `pretty_print` over `Printable`; the printer, not the codec ([[map/core/builtins|builtins]]). It quotes strings and labels through `syntax/quote.rs`, so a printed string pastes back as itself ([[map/core/syntax|syntax]]). `max_string` elides the middle of a string or bytes wherever it stands, a tag's payload included; the REPL and exarch write a bare string or bytes themselves, whole.
- Conversion between `Value` and `FOValue` lives in `shell/runtime/value/first_order.rs` ([[map/core/shell-state|shell-state]]).

## Marshalled parent

- `marshal.rs` — `write` encodes a parent's `Image` and a spawn's `SpawnGrant` in one `protocol::Marshalled` JSON document; `read` decodes it structurally. `Terms.ceiling_len` delimits post-ceiling narrowings across children. The host relays the document unread. It relays `protocol::RecordedGrants` too (`RecordedGrants::{seal, open}`), which it opens only before a resume ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). `Shell::marshal` and `Shell::child_of` (`shell/runtime/state/construct.rs`) are the two ends; both carriers read it through `child_of` ([[map/core/shell-state|shell-state]]).
- `marshal/wire.rs` — flat-DAG `Wire` (`Row::{Env, List, Map}`, `WireValue { tags, foot }`, `Foot`). Terms and schemes cross as `Unadmitted`. `Image::dynamic_env` splits into the `context: RawDatum<DynamicEnv<()>>` field and the handler `Frame`s; `grant: RawDatum<SpawnGrant>` is separate.
- `marshal/write.rs` — one borrowed iterative walk (`NodeKey::{Env, List, Map}`) interns shared heap nodes and emits rows dependencies-first with flattened variant tag spines ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]]).
- `marshal/read.rs` — `nesting` bounds JSON depth (`NESTING_LIMIT` 65 536, with a 64 MiB decode stack). `image` admits and constructs rows in wire order: row `i` refers only to rows `j < i` of the expected `RowKind`, and map keys must be ascending and distinct. Builtin names resolve through Σ, handles arrive withheld, and a `ceiling_len` past the grant stack is `CeilingOverrun`.
- `marshal/read/ir.rs` — `Unadmitted<T>` holds a decoded term or scheme, and `admit` is the only way out: it checks in place, over `ir::Part`, what the types cannot say ([[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]]).

## Spawn grant

- `shell/grant/spawn.rs` — `SpawnGrant` is `Inherit`, `Profile(name)` or `Restrict(record)`; `resolve` uses the child's environment, and `push_onto` pushes the resulting layer ([[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]], [[design/capability-freeze|capability-freeze]]). `EngineDefinition::resolve_profile` supplies the `ProfileResolver` for named profiles.

## Frames

- `protocol/frame.rs` — `encode`, `put`, `read_frame` and the `MAX_FRAME_LEN` fuse ([[map/core/engine-protocol|engine-protocol]]). A frame body is a `Datum` in `JsonDialect::Transport`: `json::to_datum_vec` writes it, `json::from_datum_slice` walks the text to an `FOValue` and decodes it.
- A core type that crosses a process boundary implements `Datum`, whose `decode` makes each semantic refusal a typed `DecodeFailure` at its path; a serde graph that embeds one names `RawDatum<T>` or `as_datum`. `GrantStack` crosses as its independent chains of peers, `DynamicEnv<()>` and `SpawnGrant` as the marshalled parent's `context` and `grant`. A path leaf is its type's `Datum`, an OS string crossing losslessly as a `unix` (bytes) or `windows` (UTF-16 units) variant that the other platform refuses; a data position is a `RawFOValue`, read by an arena walk.
- A run's captured stream, `Retained`, is a `Datum` of its kept prefix and its total; a prefix longer than the total is refused as `CaptureOverrun`, so none is read as whole.
