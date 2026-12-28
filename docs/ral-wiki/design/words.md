# Words

**A word is one atom and whitespace separates words; two atoms that touch are a parse error unless the grammar attaches them, so text is built only inside double quotes.**

An atom is a bare word, a literal `'…'`, an interpolation `"…"`, or a splice (`$name`, `$[…]`, `!{…}`). `--prefix=$d`, `$dir/file`, `$n.txt` and `'a'"b"` are refused; the diagnostic names both readings, a space between them or one word, `"…"`, which it spells out, because the parser cannot know which was meant. The rule's statement is [[invariants/atoms-never-touch|atoms-never-touch]]; this page argues it.

## The rule

- Passing a value and constructing text are different operations, and the source shows which one happens: `$x` passes a value of any type, `"$x"` renders it as text, and only text, numbers and booleans may be rendered (SPEC §4.4).
- A program's name built from parts is constructed text like any other, and `^` runs it: `^"$dir/bin/x" a`.
- Interpolation is ral's one conversion, with one syntax. Contact between fragments would be a second, implicit one, with its own typing: a lone splice is its value, anything compound is text.
- ral never splits a word after substitution, so gluing would be harmless to evaluate, but it would make a missing space between two arguments valid concatenation that no command's typing can tell from the intended one: `printf '%s\n'"$x"` would be one format argument and no data.
- Where gluing is legal, quoting the part that needs it becomes idiomatic, and there is no principled line between `--prefix='/opt/my dir'` and `'a'"b"'c'`. Keeping a quoted string a whole word keeps the discipline: separate arguments; constructed text inside an interpolation.
- Without the rule the failure is silent: `$dir/file` would pass two arguments, `[/tmp] [/x]`, and run. With it, the error comes before anything runs and carries the correct spelling.
- The suggested spelling is built from the lexed atoms, not by quoting the source text: a bare word processes no escapes and an interpolation does, so `C:\tmp\$leaf` comes back as `"C:\\tmp\\$leaf"`. It always spells the text of the atoms it joins, `$x'y'` as `"$(x)y"`, and where no spelling on one line does, none is offered.
- `a\ b` is two words: backslash is an ordinary character so that `C:\Users\x` is one word.

## Where the rule is checked

- **The delimiter stack is the lexer's only mode.** The innermost open delimiter decides whether newlines separate statements (`{…}`) or are whitespace (`[…]`, `$[…]`), and whether the comparison and arithmetic spellings are operators (`$[…]` only). There is one stack and one predicate, not the separate arithmetic, test and glob lexers a POSIX shell inherits ([[decisions/260909_expression-block-is-a-lexical-mode|expression-block-is-a-lexical-mode]]). An operator is never a word, which is how `$[1+1]` differs from touching atoms.
- **The rule is checked once, at the end of each unit.** After a word, string, splice, keyword head, binder or closer has been read, nothing may begin where it ends, so the rule holds in every position, collections and `$[…]` included, with no per-construct check.
- **A comment obeys it.** A `#` begins a comment only where a word could begin; where a unit has just ended it is refused, because read as a comment it would silently drop what looks like the rest of the word (`$url#top`). A `#` that is text is quoted with its word. The mistyped raw-string opener `#\'` still reads as a comment; a diagnostic for it is proposed in [[decisions/260608_raw-delimiter-near-miss|raw-delimiter-near-miss]].
- **The grammar's attachments touch by rule.** An index, a spread, `^` and `!` must touch what they mark (`^ ls` is an error), and a redirect operator may touch its target.
- **A collection entry is one atom.** A second atom after a list element, entry value or spread is refused with its own diagnostic that offers `!{…}` or a missing `,`.
- **An entry never touches the `,` before it.** Outside brackets `a,b` is one word, so `[a,b]` has two readings and is refused, whatever the entries are.

## One reading per spelling

- **Inside `"…"` three spellings are special, wherever they stand:** `\` opens an escape, `$` and `!{` a splice. Every other character is itself, so a quoted string means one text in every position, a text that holds none of them is the same in `'…'` and in `"…"`, and two strings join as their texts do except at the boundaries described in SPEC §4.4. A `\` or `$` that opens nothing is refused rather than read as text.
- **A splice inside `"…"` is the tokens it would be outside,** so `"!{f}[k]"` and `!{f}[k]` are one form. `$(name)` exists to end a name and takes no key, so `"$(red)[$host]"` is a colour then a bracketed host, and outside a string `$(red)[x]` is two touching words.
- **A bash spelling is refused by name, never reread:** `${…}`, `$(cmd …)`, `$((…))`, `$1`, `$@`, `&>` and a line-ending `\` each fail with ral's spelling in the message. `$(cmd)` is a dereference, so it fails only when `cmd` is unbound, and its T0071 help says `!{cmd}`.
- **A mismatched closer is a definite error, not incomplete input,** so the REPL never waits for a line that cannot repair it.

Literal shape is lexical as well: a bare word is its text, and a numeral denotes a number only in `$[…]` ([[invariants/a-word-is-its-text|a-word-is-its-text]]), and the redirect spellings are a closed table ([[invariants/redirects-are-the-three-standard-streams|redirects-are-the-three-standard-streams]]). Where these live in the code: [[map/core/syntax|syntax]].

## Rejected

- **Touching fragments form one word, meaning their interpolation.** Reuses interpolation's semantics, but its slogan, *a word is an interpolation and quotes only admit whitespace*, is false: a bare fragment processes no escapes, `'…'` suppresses interpolation, and a lone bare fragment `true` is a Bool while `"true"` is text.
- **A bare word is a double-quoted string without the quotes; a quote is a boundary.** Admits `$dir/file` but not `--prefix="$dir"`, so whole-word quoting must still be learned, and its justifying analogy is false: `echo hi` runs a command and `"echo" hi` is a type error.
- **Quotes and `$` ordinary inside a word.** `--prefix=$d` becomes the literal word `--prefix=$d`: it fails silently in the same situations, with nothing for a diagnostic to hook on.
- **A string-only concatenation operator.** Redundant: interpolation is that operation.
- **Hybrids** (glue only after `=`, only with a literal fragment, only for `--flag=`). They keep the quoting dispute and add exceptions.
