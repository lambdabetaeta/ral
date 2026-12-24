# A decoded record names exactly its fields

**A ral record decoded into a fixed host shape has exactly that shape's keys; a missing, duplicate or unknown key is refused, with the nearest key or the expected ones.**

## Why

A host struct reads a fixed key set, and no row can say that an optional key is absent. A misspelt optional key would be read by nobody and silently change the call: a `grep` over the whole transcript where a narrowing was meant. Refusing every key the struct does not read keeps the keys a caller writes equal to the keys the host reads.

The rule binds decoding into a fixed shape, not ral programs: a structural builtin observes every field a record has ([[design/records-and-maps|records-and-maps]]).

## Where

- `#[derive(Datum)]` (`ral-derive/src/lib.rs`) reads the keys off the struct, and `exact_keys` (`core/src/data/datum.rs`) refuses a record whose keys are not exactly those, each once. An attribute that the derive does not know does not compile. `DecodeCause::UnknownField` carries the offered keys, and its text lists them and names the nearest one (`core/src/fact/error/decode.rs`).
- Pinned by `a_struct_arm_reads_and_refuses_as_a_record_in_a_tuple_arm_does` (`core/src/data/datum.rs`).

## See also

[[invariants/absence-is-a-variant|absence-is-a-variant]], [[design/row-types|row-types]].
