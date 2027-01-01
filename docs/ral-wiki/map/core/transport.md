---
generated_at_commit: bcb49aa32
generated_at_date: 2027-01-01
covers_paths: [core/src/marshal.rs, core/src/marshal/, core/src/shell/grant/spawn.rs, core/src/data.rs, core/src/data/]
---

# Map: core / transport

**What crosses a process boundary is first-order values, a marshalled parent and length-prefixed frames, and each passes an admission on arrival; this page points at `marshal/`, `shell/grant/spawn.rs` and the socket carrier files.** Pipeline stages cross nothing: they are threads ([[decisions/260902_stages-are-threads|stages-are-threads]]). The frame algebra is [[map/core/engine-protocol|engine-protocol]]; the laws are [[design/engine-protocol|engine-protocol]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]] and [[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]].

## First-order values

- `data.rs` — `FOValue`, the one first-order vocabulary, with no arm for anything but data; `NodeChildren` holds a list's, a map's or a variant's children and drops them in a loop ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]]).
- `data/token.rs` — `Token` and `FOValue::tokens`, a value's pre-order walk, `assemble`, which builds any `Assemble` tree from one, and `one_value`, which checks that tokens from outside spell one value; `Clone`, `PartialEq` and `Debug` for `FOValue` are these loops.
- `data/datum.rs` — `Datum`, the strict codec every typed payload uses (`encode`, `decode`, `as_datum`). `#[derive(Datum)]` and `#[derive(Typed)]` (`ral-derive/src/lib.rs`) read a type's codec and its ral type off its declaration: a struct is a record, an enum a variant, a struct of one unnamed field that field, under kebab-case names unless `#[datum("name")]` gives another. `u64` and `usize` use the full-range `Count` codec in `fact/error/shared.rs`; `UnsignedInt` keeps the written ral `Int` boundary explicit.
- `data/json.rs`, `data/json/` — typed JSON boundaries: `JsonDocument` (syntax with source ranges), `decode_structural`, a type's own serde over that document, and `serialize_structural`, whose `Serialize` must be total; every refusal is a `DecodeFailure` at its JSON path ([[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]]).
  - `data/json/raw.rs` — a value crosses as the list of its tokens: `[1, \`ok]` is `[{"list":2},{"int":1},{"bare":"ok"}]`, bytes are base64 and a float is its bits. `RawDatum<T>` is such a list as it arrived; `validate` refuses it at the token that does not fit, or reads a `T`. `FOValue`'s serde is this list.
  - `data/json/de.rs` — the structural decoder. It reports what a type's own reader refuses as `DecodeCause::Refused` at its path.
  - `data/json/write.rs` — `write` drives `serde_json`'s formatter from data tokens for a user, in a `JsonDialect`: `Codec` (`to-json`), `Legible` (`--audit`) or `Conventional` (exarch's headless result).
  - `data/json/user.rs` — `read_as`, any JSON document as data, which `from-json`, `from-json-at` and `from-jsonl` build as a `Value` directly; `read` is its `FOValue` form.
- `data/bytes.rs`, `data/byte_encoding.rs`, `data/finite.rs` — `Bytes` (base64 in JSON) and `Finite`, a float that is neither NaN nor infinite by type (a non-finite value as sent is `DecodeCause::FiniteBits`).
- `data/print.rs` — `pretty_print` over `Printable`; the printer, not the codec ([[map/core/builtins|builtins]]). It quotes strings and labels through `syntax/quote.rs`, so a printed string pastes back as itself ([[map/core/syntax|syntax]]). `max_string` elides the middle of a string or bytes wherever it stands, a tag's payload included; the REPL and exarch write a bare string or bytes themselves, whole.
- Conversion between `Value` and `FOValue` lives in `shell/runtime/value/first_order.rs` ([[map/core/shell-state|shell-state]]).

## Marshalled parent

- `marshal.rs` — `write` encodes a parent's `SessionImage` and a spawn's `SpawnGrant` in one `protocol::Marshalled` JSON document; `read` decodes it structurally. `Terms.ceiling_len` delimits post-ceiling narrowings across children. The host relays the document unread. It relays `protocol::RecordedGrants` too (`RecordedGrants::{seal, open}`), which it opens only before a resume ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). `Shell::marshal` and `Shell::child_of` (`shell/runtime/state/construct.rs`) are the two ends; both carriers read it through `child_of` ([[map/core/shell-state|shell-state]]).
- `marshal/flat.rs` — flat-DAG `Flat` (`Row::{Env, List, Map}`, `FlatValue { tags, scalar }`, `FlatScalar`). Terms and schemes cross as `Unadmitted`. `SessionImage::context` crosses as `context: RawDatum<Context>` (env overrides, cwd, grants, `args`) and `SessionImage::handlers` apart as `handlers`, their arms in the value graph; `grant: RawDatum<SpawnGrant>` is separate.
- `marshal/write.rs` — `flatten` uses one borrowed iterative walk (`NodeKey::{Env, List, Map}`) interns shared heap nodes and emits rows dependencies-first with flattened variant tag spines ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]]).
- `marshal/read.rs` — `nesting` bounds JSON depth (`NESTING_LIMIT` 65 536, with a 64 MiB decode stack). `image` admits and constructs rows in order: row `i` refers only to rows `j < i` of the expected `RowKind`, and map keys must be ascending and distinct. Builtin names resolve through Σ, handles arrive withheld, and a `ceiling_len` past the grant stack is `CeilingOverrun`.
- `marshal/read/ir.rs` — `Unadmitted<T>` holds a decoded term or scheme, and `admit` is the only way out: it checks in place, over `ir::Part`, what the types cannot say ([[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]]).

## Spawn grant

- `shell/grant/spawn.rs` — `SpawnGrant` is `Inherit`, `Profile(name)` or `Restrict(record)`; `resolve` uses the child's environment, and for a profile the machine's, `push_onto` pushes the resulting layer, and `Shell::grants_under` says what a child under it would be given ([[design/capability-freeze|capability-freeze]]). `EngineDefinition::named_profile` says what grant a profile's name means.

## Frames

- `protocol/frame.rs` — `encode`, `put`, `read_frame` and the `MAX_FRAME_LEN` fuse ([[map/core/engine-protocol|engine-protocol]]). A frame body is a `Datum`'s tokens, which `json::to_datum_vec` writes and `json::from_datum_slice` reads.
- A core type that crosses a process boundary implements `Datum`, whose `decode` makes each semantic refusal a typed `DecodeFailure` at its path; a serde graph that embeds one names `RawDatum<T>` or `as_datum`. `GrantStack` crosses as its independent chains of peers, `Context` and `SpawnGrant` as the marshalled parent's `context` and `grant`. A path leaf is its type's `Datum`, an OS string crossing losslessly as a `unix` (bytes) or `windows` (UTF-16 units) variant that the other platform refuses; a data position is an `FOValue`.
- A run's captured stream, `Retained`, is a `Datum` of its kept prefix and its total; a prefix longer than the total is refused as `CaptureOverrun`, so none is read as whole.
