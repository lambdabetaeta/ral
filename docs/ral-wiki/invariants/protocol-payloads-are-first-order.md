# Protocol payloads are first-order

**Every open payload of the engine protocol is first-order data, whose type has no arm for anything else, so no handle, closure or descriptor crosses.**

Open payloads are the positions a host reads or fills: a surfaced value, an enquiry and its answer, a probe's reading, a hook's arguments, a root's `config`, a settled run's value and a trail. Each is `FOValue`, which is data all the way down. The envelope around them is closed Rust types, and the one opaque payload, a child's marshalled parent, withholds live handles in place.

## Why

- A value that cannot be serialised cannot cross a socket, and one that could (a descriptor, a thunk's captured environment) would carry authority or state the far side cannot honour. A type with no arm for them turns a rule a reader might forget into one the compiler holds.
- It is what lets a payload be typed once for both ends, and a host decode it with one refusal wording.

## Where

- `FOValue` (`core/src/data.rs`): its arms are the scalars, and lists, maps and variants of `FOValue`.
- The positions: `Event::Surface`, `Enquiry`, `Reading`, `SessionEvent::DeferredSurface`, `Frame::Answer`, `Program::Hook` arguments, `FreshSession::host_config`, `RunResult::trail` (`core/src/protocol.rs`), and the probe payloads (`core/src/protocol/probe.rs`).
- A run's value becomes `FOValue` through `TryFrom<&Value>`, and where that refuses, through `FOValue::scrubbed`: each block or handle crosses as an `` `opaque `` placeholder, and the report carries a note (`core/src/shell/run/report.rs`, pinned by `a_value_that_is_not_data_crosses_with_placeholders_and_one_note`).

## See also

[[design/engine-protocol|engine-protocol]], [[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]], [[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]].
