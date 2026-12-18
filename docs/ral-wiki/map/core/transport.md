---
generated_at_commit: a31af0f9
generated_at_date: 2026-12-18
covers_paths: [core/src/marshal.rs, core/src/marshal/, core/src/shell/grant/spawn.rs, core/src/data.rs, core/src/data/]
---

# Map: core / transport

**What crosses a process boundary is first-order values, a marshalled parent and length-prefixed frames, and each passes an admission on arrival; this page points at `marshal/`, `shell/grant/spawn.rs` and the wire files.** Pipeline stages cross nothing: they are threads ([[decisions/260902_stages-are-threads|stages-are-threads]]). The frame algebra is [[map/core/engine-protocol|engine-protocol]]; the laws are [[design/engine-protocol|engine-protocol]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]] and [[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]].

## First-order values

- `data.rs` — `FOValue`, the one first-order vocabulary, with no arm for anything but data; its containers `Items`, `Entries` and `Payload` drop in a loop (`shed`, `dismantle`) ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]]).
- `data/token.rs` — `Token` and `FOValue::tokens`, a value's pre-order walk, and `assemble`, which builds any `Assemble` tree from one; `Clone`, `PartialEq` and `Debug` for `FOValue` are these loops.
- `data/datum.rs` — `Datum`, the strict codec every typed payload uses (`encode`, `decode`, `as_datum`), and the `record!`, `variant!` (unit, tuple, and inline struct arms wire-identical to `record!`) and `label!` derivations; records ral reads back live in `fact`.
- `data/json.rs`, `data/json/` — typed JSON boundaries: `JsonDocument` (syntax with source ranges), `decode_structural` into raw representations, then validation; every refusal is a `DecodeFailure` at its JSON path ([[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]]).
  - `data/json/raw.rs` — `RawFOValue` is a data node's text, not a tree: `from_value` writes it in the transport spelling, `validate` walks its parsed arena into `assemble`; `RawDatum` wraps it. `FOValue`'s serde delegates to it, for serde's self-describing formats.
  - `data/json/de.rs` — the structural decoder hands a node named `RawFOValue::NODE` over as its source text instead of descending. `FOValue::SERDE_NODE`, the name `FOValue`'s own serde asks for, it refuses by panicking on any input: that serde refuses bad data through `custom`, which the decoder cannot carry, so a graph naming `FOValue` or a serde-through-`Datum` leaf (`as_datum`, `ErrorFact`, `WireError`) where it means `RawFOValue` fails its first test, not its first bad input.
  - `data/json/write.rs` — `write`, the one JSON writer for data, driving serde_json's formatter from tokens in the `Spelling` it holds: `Transport`, or a reader's, `Codec` (`to-json`), `Legible` (`--audit`) or `Conventional` (exarch's headless result).
  - `data/json/user.rs` — `read`, any JSON document as data, for `from-json`.
  - `Structural<T>` — a plain serde representation, decoded and encoded as it stands: naming it is the caller's audit that it has no semantic validator, which would panic the decoder, and a total `Serialize`.
- `data/bytes.rs`, `data/byte_encoding.rs`, `data/string.rs`, `data/finite.rs` — `Bytes` (base64 in JSON), the shared `Str`, and `Finite`, a float that is neither NaN nor infinite by type (a non-finite one on the wire is `DecodeCause::FiniteBits`).
- `data/print.rs` — `pretty_print` over `Printable`; the printer, not the codec ([[map/core/builtins|builtins]]). It quotes strings and labels through `syntax/quote.rs`, so a printed value pastes back as itself ([[map/core/syntax|syntax]]).
- Conversion between `Value` and `FOValue` lives in `shell/runtime/value/first_order.rs` ([[map/core/shell-state|shell-state]]).

## Marshalled parent

- `marshal.rs` — `write` and `read` over `protocol::Marshalled` (re-exported here), one JSON document over a parent's `Image` (carrying `Terms.ceiling_len` so post-ceiling narrowings stay delimited across children) and a spawn's `SpawnGrant`; the host relays it unread, just as it relays `protocol::SealedGrants` (`SealedGrants::{seal, open}`, [[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). `Shell::marshal` and `Shell::child_of` (`shell/runtime/state/construct.rs`) are the two ends; both carriers read it through `child_of` ([[map/core/shell-state|shell-state]]).
- `marshal/wire.rs` — flat-DAG `Wire` (`Row::{Env, List, Map}`, `WireValue { tags, foot }`, `Foot`), generic over `D: IrData`: the writer emits `RuntimeData`, the reader decodes `RawData`, with one spelling.
- `marshal/write.rs` — one borrowed iterative walk (`NodeKey::{Env, List, Map, Supplied}`) interns shared heap nodes and emits rows dependencies-first with flattened variant tag spines; writing refuses only a non-Unicode cwd ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]]).
- `marshal/read.rs`, `marshal/read/ir.rs` — `read` bounds depth (`NESTING_LIMIT` 65 536, a 64 MiB decode stack), decodes structurally, then admits and constructs rows in wire order: `admit_val`, `admit_comp` and `admit_module` rebuild pure-syntax IR through its constructors, schemes and sites through their own checks. Row `i` refers only to rows `j < i` of the expected `RowKind`; map rows validate ascending distinct keys; builtins resolve through Σ (refusing empty or saturated `supplied` rows as `SaturatedBuiltin`); a `ceiling_len` past the stack is `CeilingOverrun`; handles arrive withheld.

## Spawn grant

- `shell/grant/spawn.rs` — `SpawnGrant` is `Inherit`, `Base(name)` or `Restrict(record)`, unfrozen; `layer` and `narrow_onto` resolve it against the child's cwd and push one layer ([[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]], [[design/capability-freeze|capability-freeze]]). `GrantNarrower` is the host's resolver of a `Base` tag, a field of `EngineInstaller`.

## Frames and wire JSON

- `protocol/frame.rs` — `encode`, `put`, `read_frame` and the `MAX_FRAME_LEN` fuse ([[map/core/engine-protocol|engine-protocol]]).
- `protocol/json.rs`, `carrier/json.rs` — the raw wire graphs, validated before they become values ([[map/core/engine-protocol|engine-protocol]]).
- The `Raw*` mirrors (those two, `authority/policy/json.rs` encoding `GrantStack` as independent chains `Vec<Vec<RawGrantLayer>>`, `path/handle/json.rs`, `shell/runtime/state/json.rs` carrying `ceiling_len`) are each wire type's one schema: the types they stand for carry no serde, and only the leaves they name keep theirs. A leaf keeps serde only where its derive is structural and every value it spells is valid, so a mirror of it would be itself: `fact::Probe` (unit arms and `String` paths, [[map/core/engine-protocol|engine-protocol]]), `Control` and the dispatch and enquiry ids cross whole. A mirror decodes structurally, then `validate` makes each semantic refusal a typed `DecodeFailure` at its path, where serde has only a string; `from_value` refuses what has no JSON, a non-Unicode host path, as a typed `JsonEncodeFailure` before the total `serialize_structural`; a data position is a `RawFOValue`, read by an arena walk. `Severed` and `WireError` keep serde for exarch's record derives.
- A run's captured stream, `Retained`, crosses as `RawRetained`: its kept prefix in base64, as every byte string, and its total. A prefix longer than the total is refused as `CaptureOverrun`, so none is read as whole.
