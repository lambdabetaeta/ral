# Row-typed records

**Records are open-row-polymorphic: a slot is a label and a type, a spread updates one base and adds no field, and absence is a variant's job.** `[host: String, port: Int]` has type `[host: String, port: Int | ρ]`, where the tail variable `ρ` stands for the unknown further fields.

## Rows

- **Field selection** unifies the target with `[label: α | ρ]` and returns `α`.
- **Label order is free.** Unification pairs labels wherever they sit and gives each open tail the other side's leftovers over one fresh tail.
- **Open rows compose.** A block `{ |opts| … }` accepts `[host: String, port: Int | ρ]` and replaces fields without knowing the tail.
- **`Empty` says every label off the spine is absent.** A field met against it is an error: *no field `l` in this record* or *this record needs `l`*, by which side lacks it. No slot may be missing.
- **Equality of closed records ignores order:** `[a: 1, b: 2] == [b: 2, a: 1]`.
- **Row spines are finite; field types may be recursive.** `ρ = x: Record(ρ)` denotes the finite row `x: T` with `T = μT. Record(x: T)`. A cycle through the tail, `ρ = x: A | ρ`, is refused; recursive types are governed by [[decisions/260930_recursion-is-guarded-by-data|data-guarded recursion]].
- Rows type data only, never effects ([[related/rows-and-handlers|rows-and-handlers]]).

## Scoped labels, and the term rules that keep them unique

- The unifier's row unification is scoped-label (Leijen): the *i*-th occurrence of a label pairs with the *i*-th on the other side, and duplicate labels in a row are tolerated ([[related/extensible-records|extensible-records]]).
- **No ral term builds a duplicate label.** A literal that writes a key twice is refused (E0007), and an update keeps its base's label set. On the rows programs can write, row unification is therefore plain Rémy unification.
- **Field and case labels never meet in one row.** A record's labels and a variant's are different alphabets, and a row whose spine carries both is refused, so a record row and a variant row cannot meet through a shared tail. Pinned by `scoped_label_rows_handle_permutations_duplicates_mixed_and_recursive_fields`.
- A `case` closes a variant row at its written arms, or leaves it open beside a last arm `_:`, so coverage is always decided there ([[decisions/260811_case-is-syntax-try-is-not|case-is-syntax-try-is-not]]). An open scrutinee absorbs an arm label it has not been seen to construct: `` let v = `ok 5 `` and a `case` with an `` `err `` arm typecheck, because the row records what the program has shown.

## A spread is an update of one base

**`[...b, l̄: v̄]` demands of `b` a slot at each written label and yields a record over the same tail.** Concretely, `b : Record(l̄: β̄ ; ρ)` with payloads and tail fresh, and the result is `Record(l̄: τ̄ ; ρ)`.

- A field may change its type, and the result is flat: `[...[x: "old"], x: 1]` is `[x: 1]`.
- A spread never adds a field. Naming one the base lacks is the error *`$b` has no field `l` to update*, which offers the nearest spelling, or else the three idioms: give the record the field from the start, nest it, or make it a map.
- The spread comes first and there is one. A later spread, or a spread after a field, is a parse error against the bracket's final classification: a computed key makes the bracket a map, whose spreads are entries and never bases.
- Rule and enforcement: [[invariants/a-record-spread-adds-no-field|a-record-spread-adds-no-field]].

## Absence is a variant

- No term asks whether a field is there, so a field that may be absent over a record not known where it is read cannot be typed by a row. It travels as a variant: [[invariants/absence-is-a-variant|absence-is-a-variant]].
- Where the records in hand are known, a default is an update. Over an unknown record a default is application: a block that takes the record.
- Structural builtins observe a record whole, including fields no row names: [[design/records-and-maps|records-and-maps]].

## Rejected

- **Record concatenation** (`[...a, ...b]`, or an open spread with fields behind it). It has no most general unifier, so unification would stop being unitary and schemes would need a predicate slot (Wand; Gaster–Jones): [[related/extensible-records|extensible-records]].
- **An open spread must come last.** The rule that refused entries behind an open spread existed only to make concatenation sound; with one base there is no last part.
- **Presence flags per field** (Rémy's `Pre`/`Abs`). They would type a partial table as a record, but option tables are written, not unified ([[design/records-and-maps|records-and-maps]]); flags would add a unifier sort and a confinement obligation on every term rule for nothing else.
- **The options of `within` and `grant` as a list of tags** (`` within [`dir $d, `env $e] M ``). A tag says *which of* several alternatives, a key *which part of* one value, and options are parts, each there at most once.
  - A list has an order and repeats, and `within [...$xs, ...$ys] M = within $xs { within $ys M }` holds for `env` and `dir` only: a handler frame and a grant layer are not two. Gathering the list into one layer needs a rule per tag for a repeat.
  - A computed list would leave a grant's text silent on what it restricts, and an empty one would restrict nothing.
- **Map-pattern defaults** (`[port: p = 8080]`). A pattern computes nothing; a default is an update where the record is known and a variant where it is not.

## See also

[[internals/type-inference|type-inference]] (row unification), [[design/types|types]], [[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]]. Formal rules: `docs/SPEC.md` §4, §4.7.
