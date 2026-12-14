---
generated_at_commit: 41a1ca7e
generated_at_date: 2026-12-13
covers_paths: [core/src/marshal.rs, core/src/marshal/, core/src/shell/grant/spawn.rs, core/src/data.rs, core/src/data/, core/src/ir/value/first_order.rs]
---

# Map: core / transport

**What crosses a process boundary is first-order values, a marshalled parent and length-prefixed frames, and each passes an admission on arrival; this page points at `marshal/`, `shell/grant/spawn.rs` and the wire files.** Pipeline stages cross nothing: they are threads ([[decisions/260902_stages-are-threads|stages-are-threads]]). The frame algebra is [[map/core/engine-protocol|engine-protocol]]; the laws are [[design/engine-protocol|engine-protocol]], [[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]], [[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]] and [[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]].

## First-order values

- `data.rs` — `FOValue<X = NoExt>`, the one first-order vocabulary; `NoExt` is uninhabited, so a default `FOValue` is data all the way down.
- `data/datum.rs` — `Datum`, the strict codec every typed payload uses (`encode`, `decode`, `as_datum`), and the `record!`, `variant!` and `label!` derivations; records ral reads back live in `fact`.
- `data/json.rs`, `data/json/` — typed JSON boundaries: `JsonDocument` (syntax with source ranges), `decode_structural` into raw representations (`RawFOValue`, `RawDatum`), then validation; every refusal is a `DecodeFailure` at its JSON path ([[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]]).
- `data/bytes.rs`, `data/byte_encoding.rs`, `data/string.rs`, `data/finite.rs` — `Bytes` (base64 in JSON), the shared `Str`, and `Finite`, a float that is neither NaN nor infinite by type (a non-finite one on the wire is `DecodeCause::FiniteBits`).
- `data/print.rs` — `pretty_print` over `Printable`; the printer, not the codec ([[map/core/builtins|builtins]]).
- `ir/value/first_order.rs` — the one walk between `ValClos` and `FOValue`: `TryFrom<&ValClos>` refuses a block, function or handle with `NotData`; `FOValue::scrubbed` writes it as an opaque placeholder; `From<FOValue> for ValClos` is a fold.

## Marshalled parent

- `marshal.rs` — `Marshalled`, one JSON document over a parent's `Image` and a spawn's `SpawnGrant`; `write` and `read`; the host relays it unread. `Shell::marshal` and `Shell::child_of` (`shell/runtime/state/construct.rs`) are the two ends; both carriers read it through `child_of` ([[map/core/shell-state|shell-state]]).
- `marshal/wire.rs` — the row family `Wire`, generic over a leaf representation: the writer emits runtime leaves, the reader decodes raw leaves, with one spelling.
- `marshal/write.rs` — one borrowed walk emits rows dependencies-first; writing refuses only a non-Unicode cwd ([[invariants/value-depth-costs-no-stack|value-depth-costs-no-stack]]).
- `marshal/read.rs`, `marshal/read/ir.rs` — `read` bounds depth (`NESTING_LIMIT` 65 536, a 64 MiB decode stack), decodes structurally, then admits and constructs in one pass: `admit_val`, `admit_comp` and `admit_module` rebuild each node through its constructor, schemes and sites through their own checks. Row `i` refers only to rows `j < i`; builtins resolve through Σ; handles arrive withheld.

## Spawn grant

- `shell/grant/spawn.rs` — `SpawnGrant` is `Inherit`, `Base(name)` or `Restrict(record)`, unfrozen; `layer` and `narrow_onto` resolve it against the child's cwd and push one layer ([[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]], [[design/capability-freeze|capability-freeze]]). `GrantNarrower` is the host's resolver of a `Base` tag, a field of `EngineInstaller`.

## Frames and wire JSON

- `io/frame.rs` — `encode`, `put`, `read_frame` and the `MAX_FRAME_LEN` fuse ([[map/core/io|io]]).
- `protocol/json.rs`, `carrier/json.rs` — the raw wire graphs, validated before they become values ([[map/core/engine-protocol|engine-protocol]]).
