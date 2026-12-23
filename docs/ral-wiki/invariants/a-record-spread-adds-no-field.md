# A record spread adds no field

**A record literal has at most one spread, written first, and it may replace its base's fields but never add one.**

## Why

A spread that could add fields, or two spreads, would be a merge: which of two unknown remainders wins cannot be decided from a literal, and the type would need a concatenation constraint, which has no most general unifier ([[design/row-types|row-types]], [[related/extensible-records|extensible-records]]). An update of one base keeps rows plain, so a record's row never gains a label it did not have.

## Where

- The parser refuses a spread after a field (`a record's spread comes first`) and a second spread (`a record can be written over one other record, not two`) in `core/src/syntax/parser.rs`; pinned by `a_key_is_written_as_a_name_text_or_a_value` (`core/src/syntax/parser/tests.rs`), `tests/reject/second-base-in-a-literal.ral` and `spread-not-first-in-record-literal.ral`.
- `Generator::update` equates the base's type with a record that has a fresh slot at each written label, and yields a record over the same tail (`core/src/typecheck/generate/data.rs`); pinned by `update_replaces_a_slot_type_but_preserves_the_other_fields`.
- A label the base lacks is T0020, whose help reads `$b has no field l to update` (`record_update_hint` in `core/src/typecheck/explain.rs`). A label written twice is E0007, refused by the elaborator.

## See also

[[design/row-types|row-types]], [[design/records-and-maps|records-and-maps]], [[invariants/absence-is-a-variant|absence-is-a-variant]].
