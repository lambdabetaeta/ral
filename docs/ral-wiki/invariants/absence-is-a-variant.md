# Absence is a variant

**ral has no option type and no null: a value that may be absent is an open variant, `` `some v `` or `` `none ``.**

## Why

- Arguments are not where optionality lives, because every function has [[invariants/a-function-has-fixed-arity|fixed arity]]: the value supplied carries the presence or absence.
- A null inhabiting every type would erase the distinction the type system keeps; a variant makes both cases distinct in the type and forces the consumer to `case` on both.
- A record field that may be absent cannot be typed by a row, because a slot is a label and a type and no term asks whether a field is there ([[design/row-types|row-types]], [[design/records-and-maps|records-and-maps]]). Over a record not known where it is read, absence therefore travels as a variant.

## Where

- Every `Option<T>` a record carries across a boundary is this variant: `impl Datum for Option<T>` (`core/src/data/datum.rs`) encodes `` `some v `` and `` `none ``.
- The grammar has no null literal, and no `Option` or `Maybe` builtin exists.

## See also

[[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]], [[invariants/a-record-spread-adds-no-field|a-record-spread-adds-no-field]].
