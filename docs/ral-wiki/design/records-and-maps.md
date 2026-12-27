# Records and maps

**A written key is a name and a computed key is data: records type labels, maps type data, the parser classifies, and the two types never unify; a partial table is written, a total table is a closed record type.** Quotes never choose between them ([[decisions/261102_a-written-key-is-a-name|a-written-key-is-a-name]] fixes the surface and its three read rules).

## One carrier, two types

Both are one runtime carrier, an ordered collection of `String → Value` pairs. The static types never unify:

- **Record** `[l₁: A₁, …, lₙ: Aₙ | ρ]`: known labels, heterogeneous fields, an open row for further fields ([[design/row-types|row-types]]).
- **Map** `Map α`: a runtime keyset, homogeneous values, no promise that a key is present.
- There is no record-to-map coercion: an equation between them would also run backwards and invent record fields.
- Both iterate sorted by key; written order is not data. Ordered data is a list. A set is `Map Unit`.
- `handlers:` and `env:` are maps because their keys, command and variable names, are data.

## The parser classifies

A bare word, a single-quoted word, or a double-quoted string without a splice is a written label (`true` and `false` name fields too). `$k`, `"k$i"`, `!{f}` and `$[…]` are computed keys and must produce `String`. A tag names a constructor, never a field or key.

- **All written keys give a record:** `[a: 1, "b c": 2, 'd': 3]`.
- **Any computed key gives a map:** `[$k: 1, b: 2]`; the written keys become data too and every value has one type.
- **`[:, …]` builds a map explicitly:** `[:, a: 1]` or `[:, ...$m, a: 1]`. Unkeyed entries are refused. `[:]` is the empty map, `[]` the empty list; there is no empty-record literal.
- **Patterns take written keys only:** `let ["user name": u] = $r`; a spliced key is refused.
- A map spread must be a map. Entries are laid down left to right, a later one replacing an earlier; two written entries with one key are refused. A record spread is an update of one base ([[design/row-types|row-types]]).

## A read has one rule

| key | reads | constraint |
|---|---|---|
| `$r[host]`, `$r['user name']`, `$r[true]` | record field | `r = [label: α \| ρ]` |
| `$xs[0]` | list element | `xs = [α]` |
| `$m[$k]`, `$m["k$i"]`, `$m[!{f}]` | map value | `m = Map α`, key `String` |

- A written position is a whole number from zero; a numeric field name is quoted, `$r['0']`. A computed list position is `nth $i $xs`.
- The AST and IR carry the form (`Label`, `Position`, `Data`); no pass recovers it from a value's shape.
- Each read unifies at once, with no deferred read constraint and no index-made weak variable, so `let lookup = { |m k| $m[$k] }` generalises over map element types.
- A refused read is explained from the read's `Reason` and the head it met: the message says which kind of key the value needs and the spelling that fits ([[map/core/typecheck|typecheck]] locates the help).

## Structural builtins see the whole record

A record's type names the fields a program may read, not the fields a value has. `to-json`, `to-string`, `to-line` and `==` are `∀α:data`, so a record reaches them at any open row and they observe **every field it has, including those outside the row's named labels**: `let f = { |r| to-json $r; echo $r[a] }` applied to `[a: 'x', secret: 'y']` writes both fields. Compare and encode whole; read by name. `to-csv` alone writes only the columns it is given. Only a boundary that decodes a record into a fixed Rust shape refuses extra keys ([[invariants/a-decoded-record-names-exactly-its-fields|a-decoded-record-names-exactly-its-fields]]).

## Tables

A *table* is the key set of a form's options. Each key has a type, a closed rule instantiated at each occurrence as a builtin's scheme is, so a key's type may be polymorphic.

- **A total table is a closed record type**, with every key present, and unifies as such. The rc is total: its tail is any expression of the table's type, checked through binds, sequences and join arms; a record literal there is checked key by key, which changes blame and not acceptance; a clash is worded by the key that clashed. Its nested `limits:` and `theme:` are total too.
- **A partial table is written.** `within`, `grant`, `exec:`, `fs:` and a capability profile give an absent key a meaning a row slot cannot say, so they have no type: the options are written in the form's own bracket and checked key by key.
- **Option names are written.** In `within` and `grant` the parser refuses a spread, a computed key, a bound bundle and a repeated name. In a host file, a tail that is not a written record (a bound, spread, map or computed value) is T0077, a nested partial table that is not a written record is T0079, and the missing keys of a total table are one T0081. A profile with no phrase at all is T0077: it would restrict nothing, and `return ()` says that on purpose.
- **A key whose keys are data is a map; a key whose keys are a closed vocabulary is a table.** `handlers:` and `env:` are maps. A plugin's `adds:` is a list of entries tagged from a closed vocabulary (`handlers`, `key` and the hook events), each tag fixing its payload's type; a tag may be listed any number of times.
- One instance types every element of a list, so the plugin manifest has a type ground up to grades.
- A plugin's options are a list of tags too, folded from the defaults: a `case` closes their type, so a misspelled option is refused, and one left out has its default. A record has no optional field, and a map ignores a misspelled key.
- `()` is empty options for a partial table, not for the rc.

Why a table is not always a record: a row slot is a label and a type and nothing else, so a table whose every key is present is typed exactly by plain rows, while a table whose absent keys mean something would need a presence flag per field, which [[design/row-types|row-types]] rejects. The checking procedure is in [[internals/type-inference|type-inference]]; the rc's loading is in [[map/repl/loop|loop]].

## Data is checked where it enters

`from-json`, `from-csv` and `env` take the shape the script uses, checked at that call ([[decisions/260930_a-boundary-is-checked-against-its-type|a-boundary-is-checked-against-its-type]], [[design/codecs|codecs]]).

- `env : ∀α:nonunit. Returns α`: `!{env}[HOME]` uses a record and checks the field is present; `keys !{env}` uses a map. Values are text, so a numeric use fails at that call.
- `from-csv : ∀α:nonunit. Returns [columns: [String], rows: [α]]`: label reads make rows records, computed reads make them maps. Cells are text; a numeric use fails at decode and names the column and the line of use.

## Evaluation order

All operands run before assembly validates the keys. Map operands are hoisted into binds in written order, each key then its value, a spread in place. An operand failure stops the rest, and a repeated computed key is refused only after every operand has run. Assembly is a primitive on values ([[decisions/261102_the-checked-ir-is-the-calculus|the-checked-ir-is-the-calculus]]).

See also [[design/types|types]]. Formal rules: `docs/SPEC.md` §4.7–4.9, §24.
