<!-- verified_at_commit: c99a55845 -->
<!-- verified_at_date: 2026-12-24 -->
<!-- generated_at_commit: b75811581 -->
<!-- generated_at_date: 2026-12-29 -->
# ral(1) — language specification

# Part I. The language

## 1. This document

This document is the reference for what a ral program does and what can be observed of it. The tutorial teaches the language step by step.

### 1.1 What it specifies

It covers the core language, which every host must provide; the standard surface that the `ral` program provides; and the features that depend on a host or an operating system.

A *host* is a program that runs ral: the `ral` executable, or an agent or a graphical program that embeds it. A host can add builtins, which belong to it and not to the portable core. A platform note changes only the rule that it names.

The document specifies results that a program can observe. It does not specify the implementation's modules, its internal process layouts or its algorithms.

### 1.2 Which text rules

**Must** and **must not** state requirements. **May** states a permitted choice. "Is an error" means that ral rejects the program or the operation, and "ral **refuses** it" means the same. A rule states the phase of the rejection when that phase is observable.

Part II, the formal definition, governs the grammar, the types and the steps of each form. Part I governs everything else. It states a rule of behaviour with an example, and leaves out the premises that Part II repeats. Where the code differs from either part, one of the two is wrong, and neither by default. Examples show the rules but do not replace them. The letters of Part II are listed at its head.

### 1.3 Parts

| Part | Sections | Subject |
| --- | --- | --- |
| I. The language | 1–15 | what a program is and does |
| II. The formal definition | 16–20 | grammar, core, types, typing, machine |
| III. The `ral` program | 21–27 | invocation, diagnostics, the interactive shell, hosts |
| IV. The platforms | 28–32 | who holds a grant, and what each system does |

## 2. ral on one page

ral is a shell. It runs programs, pipes their bytes and redirects their streams. It differs from other shells in one respect that the rest of this document follows from: it keeps values apart from computations.

A **value** is a string, a number, a list, a record, a tagged value, a block or a handle. A value does nothing by itself.

A **computation** is work. It takes an argument, or returns a value, or is a command. It can also write bytes, change the state of the shell, or break with an error.

A **command** is a computation whose value is its output. An external program is a command, and so is `echo`. `cd` is not: it returns `()`, the value that carries no information.

A **call** is a head with its arguments, as `greet 'world'` or `ls -l`. A **program** is what the operating system runs. A **base command** is a command that is written into ral and takes a list of words, as `echo` does.

Braces make a computation into a value, a **block**, and `!` runs it, which is to **force** it. A block with parameters is a function.

```ral
let greeting = 'hello'
let greet = { |name| "$greeting, $name" }
let shout = { echo !{greet 'world'} | tr a-z A-Z }
let loud = !$shout
echo "heard: $loud"
```

The program prints `heard: HELLO, WORLD`.

1. The first line binds a value, the string `'hello'`. Bindings do not change.
2. The second binds a function. Nothing runs. The block remembers `greeting`, so it keeps it wherever it is called. Its type is `∀α:scalar. α → Returns String`: given a string, a number or a Bool, it returns a string.
3. The third binds a block that holds a command, a pipeline. Again nothing runs. Its type is `Command`.
4. The fourth forces the block. `let` runs its right-hand side and binds the value. The value of a command is its output, so `let` captures what `tr` writes, less one final line end (§5.3).
5. The last line reads two bindings into one string and writes it.

Without the `$`, a word is text: `echo greeting` prints `greeting`. So is a word of digits: `head -n 5` passes `5` as typed, and `let n = 5` binds text, while the number is written `$[5]`, as in `nth $[2] $xs` (§4.3). A bare word at the start of a statement is looked up: it names a binding, a handler, a base command or a program (§6.3).

ral checks a whole program before it runs any of it. It infers every type, and there is no syntax for writing one. A list that is used as a string, or a branch that yields a number where another yields text, is refused before anything runs.

A computation returns a value, or it breaks. It breaks with an **error**, which a program can catch, or with an `exit` or a **stop**, which it cannot (§7). `false` is an ordinary value, not a failure: `if` chooses by a `Bool`, and `?` and `try` by whether a computation succeeded.

A `let` made inside a block does not leave it. A block does not confine a change to the working directory or other shell state. `within` and `grant` change and restore those for the extent of a body (§10.1, §12). A `|` carries bytes and nothing else (§9.1).

## 3. Source text

### 3.1 Units and runs

A **unit** is what ral checks at once. A script, the text given to `-c`, a program read from standard input and an entry at the prompt are each one unit. So is each module that `use` links (§14.2), and each file a host loads, such as the rc, a plugin, a profile or a library.

A **run** is one script, one `-c` text, one prompt entry or one call that a host makes. A session is what outlives a run. When ral checks a later unit of a session, all it knows of a binding that an earlier unit made is its type.

Source text must be valid UTF-8. When ral loads source, it converts `CRLF` and lone `CR` line ends to `LF`, so source means the same on every platform however it is supplied.

### 3.2 Lines and spaces

A unit is a sequence of statements. A newline or a semicolon separates them.

```ral
echo 'first'
echo 'second'; echo 'third'
```

An empty program does nothing and succeeds. Blank lines and extra semicolons have no effect.

Spaces and tabs separate words but not statements. A newline usually ends the current statement (§3.4, §3.5), and a semicolon always does.

Outside strings and comments, any other spacing character, such as a no-break space, and any control character are refused: such a character would look like a separator, or like nothing, and still join the words around it. A bidirectional control or mark is refused everywhere, inside a string too; a double-quoted string writes it as `\u{…}`. The prompt drops spaces of any kind at the two ends of an entry.

There is no backslash continuation. A backslash outside a double-quoted string is an ordinary character. A lone `\` that ends a line is refused, because it is the shell's line continuation: passed as an argument, it would leave the next line to run as a command of its own. Quote it, `'\'`, to pass a backslash.

### 3.3 Comments

`#` starts a comment where a new word could start. The comment ends at the next newline or at the end of the source.

```ral
# A complete comment line.
echo 'ready'  # A comment after a command.
curl http://example.test/page#part
```

The last `#` is part of the URL, because it stands inside a word.

A `#` that touches the end of a quoted string, a `$name`, a closing bracket or any other word that a `#` cannot continue is an error (P0001), not a comment, since it would cut off what reads as the rest of the word, as in `$url#top`. Put a space before a comment, and write a `#` that is text inside the quotes of its word: `"$url#top"`. After an opening `{` or `[`, a `;` or a `,` a comment needs no space.

A run of `#` followed at once by `'` starts a raw string (§4.4). ral has no block comments. A comment does not close an open delimiter: at the prompt ral asks for more input, and in a script an unclosed delimiter is an error. A first line such as `#!/usr/bin/env ral` is read as a comment.

### 3.4 Newlines and continuation

Outside brackets (§3.5), a newline continues a statement only in the cases of this section. A semicolon never does.

`|` and `?` may come before or after a newline, and blank lines and comment lines may stand at that point.

```ral
generate
| transform |
  consume
read-primary
? read-backup
```

The first three lines are one pipeline. `generate; | consume` is an error, since the semicolon ends the first statement.

A newline may also stand in these places:

- after the `=` of a `let`, so that the right-hand side starts on a later line;
- before the condition and before the body of `if` and `elsif`, and before the body of `else`;
- between a body of `if` or `elsif` and the `elsif` or `else` that follows it;
- between `case` and its value, between the value and its arm list, and anywhere within the list's brackets (§3.5).

```ral
let report =
  build-report

if
  $ready
  { deploy }
else
  { explain-delay }

case
  $result
  [`ok: { |value| consume $value }, `err: { |error| raise $error }]
```

A block's parameters open on the line of its `{`. A newline after `return` ends that statement. Indenting a line does not make it continue a command's arguments: bind a long argument list to a value and spread it.

### 3.5 Braces, brackets and parentheses

`{ … }` holds a block. Newlines inside it separate statements.

`[ … ]` holds a list, a record, a map, a pattern, an index or an arithmetic expression `$[…]`. Newlines are whitespace while a bracket is the innermost open delimiter, but they do not replace the commas between entries.

```ral
let ports = $[[
  8080,
  8081,
]]

let prompt = [render: {
  let mark = '>'
  return $mark
}]
```

The second example's newlines separate the `let` from the `return`, since the braces are the innermost delimiters.

Parentheses have three uses: `()` alone is the unit literal, they group inside `$[…]`, and they delimit the name in `$(name)`. They do not group commands.

A `!` before a dereference applies to the value that the keys select, so `!$item[key]` forces the field. Any other primary is forced first and indexed after, so `!{cmd}[key]` selects from the result.

ral reports mismatched and unclosed delimiters. It rejects source with more than 64 nested forms.

### 3.6 Words and punctuation

A **bare word** is source text that needs no quotes. Most visible characters may occur in one. Spaces, tabs, line ends and these characters end a bare word or start another form:

```text
|  {  }  [  ]  $  ^  !  <  >  "  '  `  (  )  ;
```

Some characters depend on where they stand.

| Character | Meaning |
| --- | --- |
| `#` | starts a comment only at the start of a word |
| `~` | at the start of a word, alone or before a path separator, abbreviates the home directory, which `home` returns; elsewhere an ordinary character, so `foo~bar` and `~bob/x` name no home |
| `xdg:NAME` | at the start of a word, alone or before a separator, `NAME` one of `config`, `data`, `cache`, `state`, `bin`, abbreviates that XDG base directory (§15.5) |
| `,` | separates entries while `[…]` is the innermost form, and no entry may touch the `,` before it: write `[a, b]`, not `[a,b]`; outside brackets part of a word, as in `--features=a,b` |
| `:` | punctuation before whitespace, a newline, `,`, `]`, `}`, `)` or the end of input; otherwise part of a word, as in `localhost:5432` |
| `?` `&` | punctuation where a new word can start, part of a word otherwise; `?` is the fallback chain. A lone `&` is refused, as are `&&` and `\|\|`, whose jobs belong to `;` and `?` |
| `...` | the spread marker where a new word can start |

Inside `$[…]`, and only there:

- `<`, `>`, `<=`, `>=`, `!=`, `&&` and `||` are operators, not redirects and punctuation;
- `+`, `-`, `*`, `/`, `%` and `=` end a word, so `$[1+1]` is a sum that needs no spaces;
- a numeral (§4.3) is a number. It is read whole, with the sign of its exponent and, where a value is expected, its own sign: `$[1.5e+3]` and `$[-9223372036854775808]` are numbers.

Outside `$[…]` all of these are word characters or shell punctuation: `1+1` is a word, and `a >= b` writes to a file named `=`.

`~` and `xdg:` abbreviate only in a written word, where it stands. A string that a program reads or computes, such as a file name, a line of JSON or a quoted `"~/x"`, is a path taken as it is: it names a file under a folder called `~`.

**Whitespace separates words, and nothing joins them.** Two words written with nothing between them, such as `--prefix=$d` or `'a'"b"`, are an error (P0002), not two arguments and not one: write `--prefix= $d` for two or `"--prefix=$d"` for one. The rule holds in every position, not only in arguments: `if $c{a}`, `try{a}{b}`, `let x =$y`, `[a'b']` and `[a,b]` are errors like `--prefix=$d`.

Only the grammar's own attachments touch:

- an index after a `$name` or a forced block (`$h[k]`, `!{f}[k]`);
- a spread before its list (`...$xs`);
- a `^` or a `!` before its operand;
- a redirect before its target (`>file`).

A space after `^`, `...` or `!` is an error.

A backslash escapes nothing in a bare word: `C:\Users\name` is one word. A dot is ordinary, so `.env` and `archive.tar` are words.

A bare word with a path separator is a path, and as a head it runs that path directly (§6.2). `/` is a separator on every platform, and `\` on Windows only, so on Linux and macOS `a\b` is an ordinary word, which as a head is a name searched on `PATH`.

### 3.7 Names and reserved words

A binding name starts with an ASCII letter or `_`. Later characters are ASCII letters, digits, `_` or `-`, and a name never ends with `-`. Names are case-sensitive.

These words cannot be names of bindings or parameters:

```text
if  elsif  else  let  return  case
within  grant  try  exits  guard  audit  spawn  gather  use
true  false
```

The words are reserved by position: a quoted occurrence is string data, and `^try` is the program named `try`.

### 3.8 Statements

A statement is either a `let` or a chain. A chain is pipelines joined by `?`; a pipeline is stages joined by `|`. `let` is a statement, so it cannot follow `|` or `?`:

```ral
let result = produce | consume

produce | let result = consume   # error
produce ? let result = fallback  # error
```

Rules: §16.

## 4. Values and their types

ral never splits a value into words, expands or globs it, or reads it again as source text: a string that contains spaces remains one value and one argument.

### 4.1 Kinds of value

| Value | What it is | Type as `explain` prints it |
| --- | --- | --- |
| `()` | the one value that carries no information | `Unit` |
| `true`, `false` | a Boolean | `Bool` |
| integer | a signed 64-bit integer | `Int` |
| float | a finite 64-bit floating-point number | `Float` |
| string | Unicode text | `String` |
| bytes | an arbitrary finite sequence of bytes | `Bytes` |
| list | an ordered sequence of one type | `[Int]` |
| record | values under fixed field names | `[host: String, port: Int]` |
| map | values under keys that are data | `Map Int` |
| variant | a tag carrying one value | `` [`ok: Int \| ...ρ] `` |
| block | a computation held as a value | `{…}`, around the computation's type |
| handle | a reference to concurrent work (§11.3) | `Handle Command`, `Handle (Returns Int)` |

A block with parameters is a function; it is still a block. A value is **data** when neither it nor any part of it is a block or a handle. A block or a handle cannot be compared or encoded.

### 4.2 How types are written

`explain name` prints the type of a name. A computation's type says what it does:

| Printed | Meaning |
| --- | --- |
| `Command` | a command: its value is its output |
| `Returns A` | returns a value of type `A`, never a command |
| `Returns[ν] A` | returns `A`, and may be a command where `A` allows it, as ν is chosen |
| `A → C` | takes an argument of type `A`, then computes `C` |

A block that is a value is written in braces: `{α → Returns β}` is a function from `α` to `β` passed as an argument. A bound block is printed by what forcing it gives, without the braces: a binding of `{ echo hi }` prints as `Command`, while a record holding it prints as `[f: {Command}]`.

```text
cd     : ∀ν. String → Returns[ν] Unit
echo   : [String] → Command
length : ∀α. [α] → Returns Int
map    : ∀α β. {α → Returns β} → [α] → Returns [β]
fold   : ∀α β ν. {α → β → Returns α} → α → [β] → Returns[ν] α
await  : ∀α ν. Handle (Returns[ν] α) → Returns[ν] α
```

`Returns[ν]` appears only where the choice is visible. Where `A` cannot be `Unit`, the type is printed as `Returns A`: a command's value is `()`, so this one cannot be a command.

`∀` lists the variables a type is polymorphic in. `ρ` stands for the other fields or tags of a record or variant: `[host: String, ...ρ]` is a record with at least a `host`, and `∀ρ^d.` says that the others must be data. A type that contains itself is written `μβ. …`. A variable written `_α` is weak: it has one type, which the program has not yet fixed (§5.5).

A quantified variable may carry a **kind**, the set of types it admits:

| Kind | Admits | Where it arises |
| --- | --- | --- |
| `number` | `Int`, `Float` | `+ - * /`, negation, `< > <= >=`, `lt`, `gt`, `sort-list` |
| `numeric` | a number, or a `String` that spells one | `int`, `float`, statuses (§7.2) |
| `scalar` | `Bool`, `Int`, `Float`, `String` | interpolation and redirect targets |
| `nonunit` | data other than `Unit` | what enters through a checked boundary (§9.4) |
| `data` | everything but blocks and handles | `==`, `!=`, `str`, the encoders |

Each kind is within the next, and a variable without a kind admits every type. `nonunit` and `data` apply to the parts of a value too: to the elements of a list, the fields of a record and the payloads of a variant. Rules: §18.3.

### 4.3 Scalar literals

**A plain word is its own text.** `W` is `'W'`: `echo 007 3.10 -0` writes `007 3.10 -0`, and so does `let v = 3.10; echo 007 $v -0`. The exceptions are `true` and `false`, which are the Booleans, and a word that begins with `~` or `xdg:NAME` as §3.6 describes, which is a path. `()` is the unit literal; it is punctuation, like `[]` and `[:]`, and the bare word `unit` is text.

**A number is written in `$[…]`**, where a word shaped like a numeral is that number:

```text
numeral   ::= integer | float
integer   ::= sign? digit+
float     ::= sign? ( digit+ "." digit* | digit* "." digit+ ) exponent?
exponent  ::= ("e" | "E") sign? digit+
sign      ::= "+" | "-"
digit     ::= "0" … "9"
```

One `$[…]` serves a whole list, record or tag: its words are read so at any depth, down to the next `{`, where program text begins again.

```ral
let n = $[5]
let sizes = $[[1, 2, 3]]
let server = $[[host: 'db', port: 5432]]
echo $[!{nth $[0] $sizes} + 1]
```

In `$[…]` the text 5 is written `'5'`. A word that is no numeral is its own text there too, `true` and `false` apart.

An integer is an `Int` and a float is a `Float`. A float has a decimal point with digits on at least one side, so `.5` and `2.` are floats. An exponent alone is not enough: `1e6` is no numeral. There are no digit separators and no other base, so neither is `1_000` or `0x10`. Leading zeros and a leading `+` mean nothing.

An `Int` must fit in 64 bits and every `Float` is finite: a numeral that does not fit, such as `$[9223372036854775808]` or `$[1.8e308]`, is refused (P0001). One too small for a `Float` is `0.0`. The `float` conversion rejects NaN and the infinities, and floating-point arithmetic fails if its result would not be finite.

Outside `$[…]` a word shaped like a numeral differs from other text in two places only. As an index it is a list position, `$xs[0]` (§4.9), and so it is no unquoted key: `[1: a]` is refused, and `['1': a]` is meant. At the head of a statement it is a value and names no program, so `let version = 3.10` binds the text; `^7` runs a program called `7`.

Each number has exactly one printed spelling, the shortest decimal that reads back as the same number. A `Float` keeps its point, and takes an exponent where plain digits would run long: `$[1.50]` prints as `1.5`, `$[3.0]` as `3.0`, and ten to the three hundredth as `1.0e300`. To read a number from text, use `int` or `float` (§15.4).

Where ral writes a `String` as source, as the value printer and `ral-quote` do, it writes a raw string (§4.4). There are two exceptions.

- `ral-quote` writes a bare word where one, outside `$[…]`, reads back as that `String`.
- A `String` that holds a control character other than newline and tab, or a bidirectional control, is double-quoted, with each such character escaped, as `\r` or `\u{1B}`, so that no terminal acts on it.

### 4.4 Strings

A `String` holds valid UTF-8. `chars $s` is its Unicode scalar values, each a one-character `String`. `slice` counts in them, and `length !{chars $s}` counts them, not bytes.

**Single quotes** make literal text, with no escapes and no interpolation. Such a string is a **raw string**:

```ral
return 'literal $name and \n'
```

Put `#` marks outside the quotes when the text holds a quote, and add more when the text holds what could open or close such a fence:

```ral
return #'it's literal'#
return ##'body with '# and #' inside'##
```

In a raw string fenced by `n ≥ 1` hashes, a `'` that does not close it but is preceded by at least `n` hashes in the body is an error (L0007). If that is text, fence with more hashes than the longest run before a `'`.

Literal strings may span lines. Their contents are exact after the line ends of §3.1.

**Double quotes** process escapes and interpolation:

```ral
return "hello $name"
return "field: $record[key]"
return "host: !{hostname}"
return "sum: $[2 + 3]"
```

A **splice** is `$name`, `$(name)`, `$[…]` or `!{…}`, and means what the same text means outside the string. Every splice but `$(name)` is indexed by the `[key]` groups written at once after it: `"$h[k]"`, `"!{f}[k]"`, `"$[$xs][0]"`. `$(name)` marks where the name ends and takes nothing after it: `"$(red)[$host]"` is a colour followed by a bracketed host, while outside a string `$(red)[x]` is two words that touch.

The **escapes** are `\n`, `\r`, `\t`, `\e`, `\\`, `\"`, `\$`, `\!` and `\u{X..}`, which is one Unicode scalar value written with one to six hex digits. A `\` that begins none of these is an error, at the end of a line too.

A `$` that begins no splice is an error, and a dollar sign is written `\$`, as in `"price: \$5"`. Where it spells a parameter or an expansion of the shell, as `$1`, `$@` and `${x}` do, the message names ral's spelling: `$1` is `!{args}[0]`, `$@` is `...!{args}`.

Every other character is text wherever it stands, a head `~` and a `!` with no `{` after it included: `"~/x"` is `'~/x'`, and `"hi!$who"` is `hi!` and then `who`. A path under the home directory that needs quotes is written `"!{home}/my folder"`.

So `'s'` and `"s"` are the same text if `s` holds no `\`, `$`, `"`, `'` or `!{`. Likewise `"uv"` is the text of `"u"` and then that of `"v"`, except where the two meet in a splice: a `$name` reads on through what can continue the name, any splice but `$(name)` through a `[`, and a `!` through a `{`. Write `$(name)` for the first, and `\!` for the last.

Interpolation accepts a `Bool`, `Int`, `Float` or `String`, each in its usual text form. It refuses every other value (T0074), `()` included: `()` is nothing to print, so it is not a word either, and `'()'` is the text. Render a list, record or map with `!{to-json $x}`, and join a list of text with `!{intercalate ', ' $xs}`.

### 4.5 Bytes

`Bytes` may contain any byte, including NUL and invalid UTF-8. There is no byte literal. Codecs and input operations make byte values (§9.3). `to-bytes` is a command that writes a `Bytes` value unchanged, and `ints-to-bytes` is a command that writes the bytes named by a list of integers from 0 to 255. To hold what such a command writes as a value, pipe it into `from-bytes`:

```ral
let b = ints-to-bytes $[[104, 255]] | from-bytes
```

A `let` of the command alone would capture its output as text, and fail here since 255 is not UTF-8.

Equality compares bytes exactly. Showing bytes replaces invalid UTF-8, so it can lose information. `from-string` decodes strictly and fails on invalid input.

### 4.6 Lists

A list is ordered, and its elements have one type. Commas separate them, each followed by a space. A trailing comma is allowed.

```ral
let names = ['Ada', 'Grace', 'Edsger']
let empty = []
let two_flags = [-Wl, --as-needed]
let one_flag = ['-Wl,--as-needed']
```

`...` puts the elements of another list at its place, making a new list:

```ral
let middle = $[[2, 3]]
return $[[1, ...$middle, 4]]
```

Spreading what is not a list is an error.

### 4.7 Records and maps

A record and a map are the same value at run time, a collection keyed by strings. They differ in what the checker knows. A **record** has known fields, which may hold different types. A **map**'s keys are data, and its values have one type.

```ral
let server = $[[host: 'db.example', port: 5432]]
let key = 'primary'
let ports = $[[$key: 5432]]
let empty_map = [:]
```

A key is a label or data, and its form says which. A **label** is a bare name, a `'single-quoted'` word or a `"double-quoted"` string with no splice; `true` and `false` are labels too, and a word shaped like a numeral is quoted. A computed key, such as `$key`, `$r[name]`, `"k$i"`, `!{f}` or `$[…]`, is data and has type `String`. Quotes never decide the kind of a collection.

A literal that does not begin with `[:` is decided by its keys:

| Keys | The literal is |
| --- | --- |
| all labels | a record |
| any computed key | a map, in which every label is data too |
| no key | a list |

`[:]` is the empty map. `[:, a: 1, b: 2]` builds a map on written keys and permits spreads, as in `[:, ...$m, a: 1]`; every entry that is not a spread then needs a key, and `[:,]` is refused. There is no literal for the empty record, since `[]` is the empty list.

Keys are unique, and a collection iterates in sorted key order. A tag is not a key (§4.8). The written entries of one literal never repeat a key, apart from those a spread brings. A repeat among labels and constant strings is refused (E0007 in a record, E0008 in a map); any other repeat fails at run time.

A map literal lays its entries down from left to right, and a later one replaces an earlier one. So `[:, ...$a, ...$b]` is `union $a $b`, `[:, ...$defaults, editor: vi]` overrides a default, and `[:, editor: vi, ...$given]` supplies one.

A record literal with a spread is an update of that one record: `[...$r, k: v]`. The `...` comes first and there is only one; a spread after a field, or a second one, does not parse. The fields after it replace fields that the base already has, each at whatever type is written, and the rest of the base stays in the result. A spread never adds a field: naming one that the base lacks is refused (T0020). To carry a new field, declare it from the start, or nest the record, as in `[cfg: $cfg, total: $n]`, or use a map.

Spreading what is not a record or map is an error. A spread does not change its source.

### 4.8 Variants

A variant records one named outcome. A bare tag carries `()`: `` `t `` and `` `t () `` are one value.

```ral
let absent = `none
let answer = `ok $[42]
let problem = `error [message: 'not found']
```

A tag takes the next value as its payload, so two tags in a row nest: `` `a `b `` is one value. To pass two tags as two arguments, bind the first: `` let a = `a `` and then `` f $a `b ``. A statement boundary, a comma, a closing bracket, `|`, `?` or a redirect leaves a tag bare.

A tag names *which of* several alternatives, and a key names *which part of* one value, so tags and keys belong to different types and never meet. A tag is not a key: `` [`dev: 8080] `` does not parse, in a literal or in a pattern. The one place a tag stands before a `:` is a `case` arm (§8.3).

### 4.9 Reading parts of a value

An index is postfix, and the `[` follows the value at once: `$items[0]`, `$server[host]`, `$config[database][port]`. The written form of the key chooses the rule:

| Key | Reads | The value must be |
| --- | --- | --- |
| `$r[host]`, `$r['user name']`, `$r[true]` | a record field | a record with that field |
| `$xs[0]` | a list element | a list |
| `$m[$k]`, `$m["k$i"]`, `$m[!{f}]`, `$m[$[…]]` | a map value, by a `String` key | a map |

A double-quoted key with no splice is a label, and a splice makes it computed. `true` and `false` name fields, not Boolean keys. Quote a numeric field name, as in `$r['1.5']`, and also a path or tilde word used as a field name. List positions are whole numbers from zero, and a negative or fractional position is refused when the program is read. A tag is not a key.

For a list position computed at run time, use `nth $i $xs`, which checks its bounds as a written position does; a computed key on a list is refused with that advice. A written key does not read a map: use a computed key or `get`. A helper such as `{ |m k| $m[$k] }` works on maps of any element type. The prelude's `get $m key default` supplies a map default.

A missing field or key, or a position out of range, is an error. A program that reads a record field the record lacks is refused (T0020). A key missing from a map, or a position past the end of a list, fails at run time.

`env` is the environment, a checked boundary (§9.4): `!{env}[HOME]` reads a field and checks that it is there, while `keys !{env}` or `has !{env} X` reads it as a map. Its values are text, so using one as a number fails there rather than converting it.

### 4.10 Operators

`$[…]` is an expression block. It holds arithmetic, comparison and the Boolean connectives `&&`, `||` and `not`, and `!` is force, never negation. `&&` and `||` do not evaluate their right operand when the left one decides. Grouping is with parentheses.

`==` and `!=` compare data structurally. The two sides have one type, and it is data: no block or handle at any depth.

- Unit, Booleans, strings and bytes compare by value.
- Numbers compare numerically.
- Lists compare element by element.
- Records and maps compare their pairs without regard to insertion order.
- Variants compare tag and payload.

Comparing a block or a handle is refused (T0074), also inside a collection. Comparing two different types is refused too (T0010): `$[42 == hello]`, and `$[3 == 3.0]`, since `Int` and `Float` are kept apart.

`<`, `>`, `<=`, `>=`, `lt` and `gt` compare two numbers of one type, integers at full precision, and refuse everything else. Text has no order of its own: `sort-text` sorts a list of it as a map sorts its keys (§15.3).

`+ - * /` take two numbers of one type and `%` two `Int`s. `"a" + "b"` is refused; join text by interpolation. On `Int`s, `/` rounds toward zero and `%` gives the remainder with the sign of the left operand: `$[-7 / 2]` is -3 and `$[-7 % 2]` is -1. An operation fails if it divides by zero or its result is out of range, negation included. `%` of the least `Int` by -1 fails too. A `Float` too small to hold becomes zero.

### 4.11 Display

ral has a **text conversion**, for what programs write. What an interactive host shows is rendered in ral's own syntax instead (§23.2).

The text conversion writes a string without quotes and every other scalar in its usual form. It shows lists, records, maps and variants with brackets and tags, bytes as lossy UTF-8, every block, a builtin included, as `<block>`, and a handle as `<handle:TITLE>`. It is what `echo` writes. `str` and `to-string` apply it to data only. The result is readable but is not always valid ral source, and it is not a serialisation format.

Rules: §18.3, §19.2, §19.3.

## 5. Blocks and bindings

`let` binds the value of its right-hand side to a name. Use `$name` to read it, except at the head of a call, where a bare name is looked up (§6.3).

```ral
let branch = git branch --show-current
let port = 8080
let greeting = 'hello'
echo "$greeting from port $port"
```

The first line runs `git` and binds what it writes. The next two bind values without running anything.

### 5.1 Blocks

A block holds a computation as a value. Making it runs nothing.

```ral
let announce = { echo 'ready' }
```

`!` forces a block, that is, runs it:

```ral
!$announce
!{echo 'run this anonymous block'}
```

A bound block is also forced when its bare name is the head of a statement, so `announce` and `!$announce` are the same. Elsewhere `$announce` is the block itself, as a value.

A block remembers the bindings that were visible when it was made, and sees the other blocks of its stretch (§5.6). Its body runs in a fresh local scope, so a `let` inside it does not leave it:

```ral
let outside = 'outer'
let result = !{
  let outside = 'inner'
  let local = 42
  return $outside
}
echo $result                  # inner
echo $outside                 # outer
```

`echo $local` after this is refused before anything runs.

A block is not a boundary for the state of the shell: a `cd`, a `use` or another change that no `within` or `grant` brackets stays after it (§10.1).

The value of a block is that of its last statement, and earlier values are discarded. An empty block, or one that ends in `let`, returns `()`. A value written alone is a statement that returns itself, so `{ 'ready' }` and `{ [host: 'db', port: 5432] }` return their values. A quoted string written before another statement, with or without splices, is refused (`E0009`), since it was likely meant to run: `^` before a text runs the program it names. So `'./my tools/run'; echo done` is refused.

`return value` returns `value`, and bare `return` returns `()`. It takes at most one value. It is not an early exit: it does not skip later statements in a block, function or file.

```ral
let example = {
  return 1
  return 2
}
return !$example              # 2
```

To choose what runs, use `if`, `case` or a failure. ral has no non-local early return.

### 5.2 Functions and application

A block with parameters is a function. Its patterns stand between two `|`, with spaces and not commas between them:

```ral
let add = { |x y| return $[$x + $y] }
let describe = { |[name: name, port: port]| echo "$name:$port" }
add $[2] $[3]                 # returns 5
```

`{ || … }` is invalid: write a plain block. Each parameter is a pattern of its own, so a later one may reuse an earlier name and hides it.

A function is applied one argument at a time, left to right, at the arity its definition declares. So is a builtin. A call treats scope and the state of the shell as a forced block does (§5.1).

**Too few arguments.** A call that is bound, by `let` or `!{…}`, may supply fewer arguments than the function takes. It then binds a block that waits for the rest. The arguments given are evaluated once, at the binding, and each application of that block runs the call afresh.

```ral
let add = { |x y| return $[$x + $y] }
let add-five = add $[5]
add-five $[3]                 # returns 8
```

A call that is too short in a place where its value would be discarded is refused (T0011): `add $[1]` as a statement.

**Too many.** Arguments left over after the function returns are applied to the value it returned, which must be a function:

```ral
let make = { |x| let y = $[$x * 10]; return { |z| $[$y + $z] } }
make $[2] $[3]                # returns 23
let h = make $[2]; h $[3]     # the same
```

This call is the two-step form written out: `make $[2]` runs once, on its own argument, and the block it returns runs on the rest. Where the rest is still too few, `let g = f a b` runs `f a` at the binding and only what it returned waits. All arguments are evaluated first. A redirect on the call covers both parts, and so does a capture: where the returned block is a command, `let x = make $[2] $[3]` binds what both parts write.

What the function returns must be a block: `identity a b` is refused, since `identity a` returns a `String`. So is a surplus argument to a function that never returns, as in `fail [status: 1, message: 'no'] 'no'`.

`{ |a b| M }` and `{ |a| return { |b| M } }` can both be called as `f 1 2`, but they are different functions with different types, `{α → β → Returns[ν] γ}` and `{α → Returns {β → Returns[ν] γ}}`. Neither stands for the other as an argument: `fold { |acc| { |x| … } }` is refused, where `fold { |acc x| … }` is meant. To pass a function you cannot change, wrap it: `{ |a b| f $a $b }`. A function received as a parameter and applied to several arguments is taken to be of the first kind: `{ |f| f 2 3 }` takes a function of two parameters.

An application's arity is always known, so ral checks arity and argument types before it runs anything. A value takes no argument list, so `...` among the arguments of a function is refused (§6.4).

### 5.3 What `let` binds

A computation has two products: the **bytes** it writes to standard output, which go where its position and redirects send them, and the **value** it returns. Neither implies the other. As a statement, a computation's bytes go to the current output and its value is discarded.

`let x = M` runs `M` and binds its value. What that value is depends on the type of `M`:

- if `M` returns a value, `x` is that value;
- if `M` is a command, `x` is what the command writes to standard output, decoded as text;
- if `M` is a call that ran out of arguments, `x` is the block that waits for the rest.

A command is one whether written inline or reached through a block or a function. A command's output is **captured** in three places, and nowhere else:

- the right-hand side of a `let`;
- a forced block (`!{…}`, `!$f`) that stands where a value is wanted, which is treated as a `let` of its own;
- the acquisition of a `guard`.

Arguments and the arms of `if` and `case` are not captured.

The capture is of the whole computation, so everything it writes is its value:

```ral
let answer = !{ echo first; echo second }   # prints nothing
```

`answer` is `"first\nsecond"`. Captures nest, and output goes to the nearest one: `let x = !{ let y = echo a; echo b }` prints nothing and binds `b` to `x`.

The captured bytes are decoded as **strict UTF-8**, and **one final `LF` or `CRLF` is removed**; nothing else changes. Invalid UTF-8 is an error. Where the bytes are binary, pipe the command into `from-bytes`. A command that writes nothing binds `""`.

A capture keeps at most **16 MiB**. Past that it fails rather than bind part of the output, and the failure is an ordinary one, which `try` catches. The limit counts the bytes written to the stream, wherever any were lost: `let x = await $h` fails too when the worker's own buffer (§11.2) has dropped some. Send larger output to a file, and for a worker do so inside its block.

**A failed capture writes nothing.** If the captured computation breaks, the bytes it wrote are dropped with its value, and the failure's report counts them (§7.7). `audit` keeps a command's output. A block that ends in `fail` returns nothing, so it is no command and is not captured: `let x = !{ echo one; fail [status: 1, message: 'oops'] }` prints `one` and fails.

A redirect of standard output takes the output away, so the binding gets the call's value: `let saved = echo hi > f` binds `()` (§9.6). Where the value of a command is wanted beside what it writes to a file, capture it before redirecting.

The choice between a capture and a value is made when the right-hand side has been checked, from what the program has said by then. A right-hand side whose type is still undecided is run for its value, and a later use never turns the binding into a capture.

Rules: §19.6.

### 5.4 Patterns

The left-hand side of `let` is a pattern, and function parameters use the same patterns.

| Pattern | Binds |
| --- | --- |
| `name` | the whole value |
| `_` | nothing |
| `[first, second]` | a list of exactly that length |
| `[first, ...rest]` | the first element, and the other elements as a list |
| `[host: h, port: p]` | fields of a record |

Patterns nest:

```ral
let [first, ...rest] = [10, 20, 30]
let [name: user, address: [city: city]] = $account
```

A pattern cannot bind a name twice (P0001), also when the repeat is nested or is the tail of a list.

A list pattern without `...rest` must match the whole list, and a list of the wrong length fails at run time, with `need 2 values, got 1`, which `try` can catch. A record pattern requires every field it names and allows others. A field that the record lacks is refused (T0020), and so is a record pattern on a map: read a map with `$m[$key]` or `get`.

A pattern binds all of its names or none. Patterns are structural: they cannot test for a literal value. Use `if` for a Boolean and `case` for a variant.

### 5.5 Scope and polymorphism

A binding cannot be changed. A later `let` of the same name makes a new binding that hides the old one:

```ral
let colour = 'blue'
let colour = 'green'
echo $colour                  # green
```

Scope is lexical: a block uses what was visible where it was written.

```ral
let rate = $[10]
let add-rate = { |n| return $[$n + $rate] }
let rate = $[20]
add-rate $[5]                 # returns 15
```

Every name is known before the program runs. Reading a `$name` with no binding or builtin of that name is refused (T0071), and ral suggests near names. Bash writes `$(date)` to run `date`, so an unbound name in that form is answered with ral's spelling, `!{date}`. Environment variables are not names: read them as `!{env}[NAME]`.

A `-` inside a name continues it, so `"$os-gnu"` reads the name `os-gnu`, and `"$(os)-gnu"` ends it at `os`. Since no name ends with `-`, `"$os-$arch"` is `$os`, a `-` and `$arch`.

A binding hides a command of the same name, at every scope, whatever is on `PATH`, so a program means the same on every host. `^name` reaches the program, and `^$name` runs the one whose name the binding holds:

```ral
let dd = { echo mine }
dd                            # mine
^dd --version                 # the program on PATH
```

Prelude functions and builtins can be hidden in the same way.

A `let` is **polymorphic**: the type of a bound function is general in every type variable that the rest of the program does not mention, so `let first = { |xs| return $xs[0] }` applies to lists of any element type. The exception is a **weak** variable: the type of a value whose shape the program did not decide, entering through a checked boundary such as a decoder or `env`. A weak variable has one type per unit, every use in it must agree, and `explain` prints it `_α`.

### 5.6 Recursion and forward references

A named block may refer to itself:

```ral
let countdown = { |n|
  if $[$n == 0] { return () }
  else { countdown $[$n - 1] }
}
```

Consecutive named blocks form a **stretch**, and the blocks of a stretch may refer to one another in any order:

```ral
let even = { |n|
  if $[$n == 0] { return true }
  else { odd $[$n - 1] }
}

let odd = { |n|
  if $[$n == 0] { return false }
  else { even $[$n - 1] }
}
```

A stretch is a maximal run of simple named bindings, each of a plain block or a function, whose names are distinct. Any other statement ends it. So does a definition that repeats a name of the stretch, and that definition begins the next one.

A stretch hides every binding of its names from outside it, whether earlier in the statement list or around it: an enclosing block or parameter, the prelude, or an earlier run. Inside a stretch every block sees every name that the stretch defines, its own included. Every other reference sees only the bindings above it.

So a block that names a block defined later in the same list, past its own stretch, is refused (E0004), unless a `let` above it in the list, or a parameter of the block whose body the list is, already binds the name. A binding from outside that body does not lift the refusal.

```ral
let limit = 10
let check = { limit }           # 20: `check` and `limit` are one stretch,
let limit = { return 20 }       # so `limit` is this block, not the word above

let main = { helper }           # refused: `echo 'ready'` ends `main`'s stretch,
echo 'ready'                    # so `main` cannot see `helper`
let helper = { echo 'help' }
```

It follows that cutting an accepted program between two of its parts, each a statement or a whole stretch, and running the halves one after the other never changes what it means. The exception is `use`, whose file is found when its unit is checked, before an earlier `cd` in the unit has run (§14.2). Cutting can only refuse the second half, where a `let` that now stands in the first was what allowed a block to name one defined past its stretch. Conversely, a program refused for such a block may be accepted in halves: the first half knows nothing of the later block, so the name there means what it otherwise would, such as a program's name. Types are decided for each unit on its own, and this law does not cover them.

Tail calls do not grow the stack; other recursion is limited (§7.4).

### 5.7 Local bodies

A forced block is a local body, and so are the bodies of `within`, `grant`, `try`, `exits`, `guard`, `audit`, `spawn` and `gather`: a `let` in one does not become a binding of the session. The acquisition and release of a `guard` are local too. The resource reaches the body and the release only as their parameters.

Rules: §17.3, §19.4, §19.6.

## 6. Calls

A call is a head with its arguments. The head decides whether ral applies a value, runs a handler or starts a program. Arguments are never looked up.

### 6.1 Heads and arguments

A statement and the right-hand side of a `let` begin with a head:

```ral
hostname
let host = hostname
```

Arguments, operands of `return`, collection entries and splices are values:

```ral
echo hostname
return hostname
let tools = [hostname, uname]
```

Here `hostname` and `uname` are strings. A call written as a collection entry, `[n: length $xs]`, is refused (P0003), and the message offers it as a value, `[n: !{length $xs}]`.

### 6.2 Head forms

The spelling of the head selects one of three forms.

| Form | Examples | What happens |
| --- | --- | --- |
| Bare name | `git status`, `map $f $xs` | the lookup order of §6.3 |
| Value | `$f 3`, `!$make 3` | the value is applied; no program is sought |
| Caret | `^git status`, `^'./my tools/x' a`, `^"$dir/x" a`, `^$tool` | the text names a program; value bindings and every handler are skipped |

`^` is valid only at the head of a call. It takes one atom, which must touch it, and the `String` of that atom names the program. A plain word after `^` is read as its text, so `^true` and `^7` name programs too. The text is neither split nor globbed, and it must not be empty.

- Text with a path separator is a path. It consults no binding, handler, bundled command or `PATH`, and a relative path is read against the working directory.
- Any other text is sought as a bundled command, then on `PATH`, under the capabilities in force.

`^echo` thus skips both the user's handlers for `echo` and ral's own `echo`.

A head that is a path word is short for `^` before it: `./build`, `/usr/bin/env`, `~/bin/tool` and, on Windows, `.\build` are `^./build` and so on.

A head of the form `name=value` is refused (P0001), with or without a `/` in the value: it is the shell's assignment, and here it would run a program of that name. Bind with `let name = value`, or set an environment variable for one command with `within [env: [:, name: value]] { … }`. `^name=value` still runs such a program.

A literal word, a bare `~` and a `$[…]` block are values wherever they stand. So `let h = ~` binds the home directory, and `42 foo` or `~ foo` is refused (T0011) rather than taken as a missing command.

A value head is never treated as a command name: if ral cannot apply it, ral reports an error. A `$f` with no arguments is only the value:

```ral
let copy = $f       # store f
let result = f 3    # apply f
let same = $f 3     # apply f explicitly
```

The reserved forms (§3.7) are not looked up as names.

### 6.3 Lookup of a bare head

The first match wins:

1. **A value binding**: a binding in scope, a session binding or a name of the prelude. Builtins are values and are found here. The value must be one that ral can apply; otherwise the lookup fails and does not go on. So `let date = 5; date +%s` is refused (T0072) with advice to write `^date`. Where the value is text, the advice also offers `^$date`, which runs the program that the text names.
2. **A handler** installed by `within`, the rc or a plugin (§10.4).
3. **A base command**, such as `echo`; a host may add more. It has type `[String] → Command`, takes the whole argument list and has no arity.
4. **A program**: the bundled command of that name if the build supplies one, or else the file found on `PATH`.

A prelude function behaves like a user function: its bare name calls it, and `$name` passes it. A builtin is a function held as a value: it takes the arguments its entry declares, and can be partially applied and passed to another function. A base command is not a value: `$echo` is refused (T0042).

What a head is, and what its arguments may be, depend on the host's builtins and prelude and on the lexical bindings, never on the handlers in force. A base command has the type above and the argument rule that its entry states (§6.4). Every other command name has the type and argument rule of a program, whether or not it is handled. So `ls [1, 2]` is refused even under a handler for `ls`: spread the list, or bind a function.

### 6.4 Arguments

Arguments are values. Ordinary and quoted words are strings, and `true` and `false` are Booleans. `$[…]` supplies what it computes, such as a number; `$name` supplies a binding; `!{…}` supplies a forced block's value. What happens to the arguments depends on the head.

A function is **applied** to them one at a time, as §5.2 says. A handler, a base command and a program instead receive an **argument list**, a `[String]`, and have no arity.

`...value` spreads a list into an argument list:

```ral
let flags = ['--all', '--long']
ls ...$flags '/tmp'
```

The spread value must be a list, and its elements go in order at that place. A function has no argument list, so a spread among its arguments is refused (E0006): `add ...$numbers`. The same `...` builds and matches lists (`[1, ...$middle, 4]`, `[first, ...rest]`); that forms no argument list.

**A base command and a handler** receive each argument as text, by the text conversion of §4.11. Lists, records, variants, bytes, blocks and handles can be passed to `echo`:

```ral
echo hello [a: 1]             # hello [a: 1]
let f = { |x| $x }
echo $f                       # <block>
```

A handler receives strings only. `echo`, and a handler over it, refuse `()` as an argument (T0057), since it is not a word: write `'()'` for the text. A guest's `apt` and `apt-get` (§30.3) take only what a program takes, and so does a handler over any name but `echo`.

**A program's argument is a word**, and a word has a type of the kind `scalar`: text, a number or a `Bool`. Every other single argument is refused (T0057): spread a list, send bytes through a pipe or decode them first, and take a tagged value apart with `case`.

```ral
let r = [a: 1]
cat $r                        # refused: a record is not an argument of `cat`
```

The checker judges an argument's final type once the whole unit is checked, so a parameter or a decoded value is refused if the rest of the unit fixes it to what is refused. An argument whose type no part of the unit fixes is judged at run time, and so are the elements of a spread, since how many it contributes is known only then; an empty spread contributes none.

Hence a function's parameter that stays general is not judged where the function is called: with `let f = { |x| echo $x }`, `f ()` passes the check and fails as `echo` runs. The run judges by the same rules, and does so before the call's redirects open, so a refused call leaves the files alone.

### 6.5 Running a program

A program's name with no path separator is searched for on the `PATH` in force, so `within [env: [:, PATH: …]]` changes the search for its body. A `PATH` entry is taken as it is spelled: `..` cancels the name before it even where that name is a link. A path that names the program, by contrast, is followed link by link. ral resolves the name once, then starts the program with the current directory, environment, redirects and capability restrictions.

Where the build supplies a **bundled command** of the requested name, it wins over a file of that name on `PATH`. It runs as a child, with the same pipes, failure, audit and sandbox behaviour as an external program. To run a particular system binary instead, name it by a path.

A program that cannot be found or started fails with status 127 or 126 (§7.4), and the message says why. Under a grant this is said only of a command that the grant admits running; any other is refused (§12.3).

A path typed without `^` and without arguments may have been meant as text. The error's hints then offer it as text, `#'…'#`, if it names a directory or a file that is not executable, or if a grant refuses it.

A program that does not exit with status 0 is a failure (§7.4). The exception is a pipeline stage that ral cuts off because its reader has gone (§9.2).

Rules: §19.9, §20.4.

## 7. How a computation ends

A computation ends in one of four ways.

| Ending | What it is | Who catches it |
| --- | --- | --- |
| **value** | it returned a value | — |
| **error** | it could not go on: a status, a message, a place | `try`, `?`, `exits` for a listed status, `audit` |
| **exit** | `exit n` asked the session to end | none within a program |
| **stop** | it was cancelled: an interrupt, a timeout, a signal | none within a program |

An `exit` and a stop pass through `try`, `?` and `exits` unchanged. Unhandled, each of the last three endings ends the run.

A fifth ending, a **panic**, is a defect of ral itself. It is not an error: nothing catches it, and no release of a `guard` runs.

A failure is not `false`. A computation may successfully return `false`, `()`, an empty list or an empty string.

```ral
cat 'optional.conf' ? echo 'default'
```

### 7.1 The error record

An error carries a typed cause and where it arose. A program reads it as a closed record:

```text
[frame: String, message: String, site: [col: Int, line: Int, script: String], status: Int]
```

`message` is the failure's one description, including any coordinate that a checked boundary resolved. `status` is its exit code, from 1 to 255. Both derive from the cause. The cause stays typed for hosts, logs and the protocol, and a program never reads it. Only a message that a program gave to `fail` or `raise` is its own wording. ral derives every other message from typed subjects and causes, and it includes foreign text only where it meets a foreign system. The record carries no output bytes.

`frame` is the name of the failing frame, which is not always a command: an operation of ral's names itself (`index`), and a `fail` written in the program names `fail`. `frame` and `site` come from one frame, the innermost operation whose place lies in a source of the session. The built-in prelude is invisible, so for `last []` they are the name and place of the user's call of `last`. A message about a failed program names it by its head as dispatched (`grep: exited with status 1`); that name is not a place.

Every failure has a site. A failure that no frame claims is placed at the start of the run (`script:1:1`), or, in a hook, at 1:1. The sites that ral makes count lines and columns from 1. A worker completes its error before publishing it, so `poll`, and `try` around `await`, receive the same record.

An external program that fails and a runtime operation that cannot go on make ordinary errors, which `?` and `try` treat like a `fail`. A program that ral refuses to run, by syntax or by type, is not an error of this kind. It is a diagnostic (§22), and nothing of the program runs.

### 7.2 `fail` and `raise`

`fail` takes a status and a message and raises an error of them:

```ral
fail [status: 64, message: 'bad command line']
```

**A status is a number, or text that spells one,** and is read as `int` reads it (§15.4). So a script may write it as a word, and a program may pass on the `Int` of an error record. This holds of `exit`, `fail`, `raise`, `exits` and `tolerate`; of the other functions, only `int` and `float` read text as a number. A status that comes back, as `$e[status]` or as the argument of an `exits` handler, is always an `Int`. Text that spells no whole number fails when the call runs.

There is no default status. Unhandled, the failure ends the run with the status given. By the custom of `grep`, `test` and `diff`, 1 is the answer "no" and 2 is trouble.

`fail` and `raise` refuse a status of 0, for which `return` serves, and a status above 255.

`raise` takes an error record and raises it:

```ral
try { risky-work } { |e| raise $e }
```

An error record is plain data, whatever its origin: handed over by `try`, changed (`[...$e, status: 2]`), built by hand or read from data. `raise` takes it as it stands, `frame` and `site` included, with `line` and `col` as written, from 0 to 4294967295. So `[frame: f, message: m, status: 3, site: s]` is reported with those values and exits 3 if unhandled, and to a program `try M { |e| raise $e }` is the same as `M`. A record read from data must match the closed type, with no extra fields.

The record holds no typed cause, so a raised error has none. It therefore carries no intrinsic advice and no exit hints (§7.7), and its site is shown as `script:line:col` without an underline.

```text
fail  : ∀α:numeric β ν. [message: String, status: α] → Returns[ν] β
raise : ∀α:numeric β ν. [frame: String, message: String, site: [col: Int, line: Int, script: String], status: α] → Returns[ν] β
```

Neither returns, so each may stand wherever a value or a command is wanted.

### 7.3 `exit`

`exit`, also spelled `quit`, asks the host to end the session:

```ral
exit
exit 7
```

The default status is 0, and a status outside 0 to 255 is refused at run time. An `exit` is not a failure: `?` and `try` do not catch it. A `guard` releases on the way out.

`await` and `race` raise a worker's `exit` again, so an `exit` in a worker ends the run that awaits it, and no other. `poll` reads it as data (§11.3). A session worker that nothing awaits ends no run.

A command-line host turns the status into the process's exit status (§21.7). An embedding host receives the request.

### 7.4 Statuses

Every ending of a run has a status, and this table is all of them.

| Ending | Status |
| --- | ---: |
| a value | 0 |
| `exit n` | `n` |
| `fail` or `raise` | the status given |
| a program that exited with nonzero `n` | `n` |
| a program that died of signal `s`, other than by a cancellation | 128 + `s` |
| a program that does not exist, or only a directory of the name is on `PATH` | 127 |
| a program that could not be started: not executable, a directory named by its path, permission denied, or a missing `#!` interpreter or loader | 126 |
| a failure of ral's own, including a refused program (§21.7) | 125 |
| a worker stopped by a cancel inside the session or a timeout on an enclosing scope, observed by `await` or `poll` | §11.3 |
| a stop | its cause's status, §7.5 |
| a panic of ral | 101 |

**A failure of ral's own has the status 125.** An ending whose code does not fit in a byte, such as a crash on Windows, has 255, so 1 is always a status that a program chose.

A program confined by a grant reports these statuses exactly as an unconfined one does: one that cannot start is not found or not runnable, and one that ends by a signal or an exit is reported as such. A failure of the confinement itself, before the program could start, has status 125 and a message that names the failed step and its cause.

Runaway recursion is a failure of ral's own. Two limits apply, and a pipeline stage and a worker each start their own count.

- Recursion deeper than the limit stops with `recursion limit exceeded (100000 frames)` and status 125. It is 100000 by default and may be set to any positive number (§21.2, §24.1). It bounds three things apart:
  - the work that remains, such as the rest of a sequence, a `try`, a `guard` or a `dir` to put back, which a tail call leaves none of;
  - the handlers in force;
  - the layers of the grants.

  Each of the two lists may grow by the limit from its length where the phrase, module, stage, worker or called-back block began, so what a profile or a plugin had laid down by then does not count. A loop through `within [env: …]` therefore runs in constant space. One through `within [handlers: …]` or `grant` piles them up, and one through `within [dir: …]` has a directory to put back each turn.
- Some blocks nest at most 24 deep: those that `fold-lines` and the line functions over it, a host's builtin or a hook call, and the modules that `use` runs. This limit cannot be raised. Past it the error is `native re-entry depth exceeded (24)`.

### 7.5 Stops

A stop is not a failure. It carries a cause and no error record, `try` does not catch it, and the run that it reaches ends stopped, with the cause's status.

Cancellation is cooperative and scoped. ral looks for a stop before each computation it runs, between sequenced steps, fallback arms and iterations, before a builtin, and while it launches or waits for programs and pipelines. A call under a stop therefore opens none of its redirects' files: `f > out` leaves `out` as it was. A cancelled external process is terminated and reaped before control returns. The check of a unit looks for a stop too, before each module and within a long file.

A stop is observed at the next step. While ral is blocked in a read or wait of its own, or in a write into one of its own pipes or to the standard output it inherited, it is observed within ten milliseconds. A write to a file first finishes.

The causes rank in the order below, lowest first, and a stop never changes to a lower-ranked cause.

| Cause | Tag | Message | Status |
| --- | --- | --- | ---: |
| reader gone | `` `reader-gone `` | `its reader ended` | 141 |
| foreground interrupt | `` `interrupted `` | `interrupted` | 130 |
| explicit cancellation | `` `cancelled `` | `cancelled` | 143 |
| deadline | `` `timed-out `` | `timed out` | 124 |
| session termination | `` `terminated `` | `terminated` | 143 |
| root abort | `` `aborted `` | `aborted` | 131 |

The statuses are those of a POSIX shell, 128 plus the signal, and of `timeout(1)` for a deadline. The tag is what a program sees, as the cause of a `` `stopped `` ending (§7.6, §8.7).

A stop reports the same cause, message and status whether it arrives before a program starts or while it runs. A program that dies of the signal ral sends to tear it down, or of the final kill, is reported as the cause in force, confined or not. An exit status is never read as a signal: `exit 130` is the program's choice.

**Who owns a stop.** Two boundaries within a program own stops.

- A **worker's** boundary owns `cancelled` and `timed out` struck anywhere inside the session: on its own handle, on a worker that started it, or on the call that owns it (§11.1). `await` raises such a stop, and `poll` reads it, as a failure (§7.4).
- A **pipeline** owns the stops that name its own stages: the reader-gone stop of a stage whose reader has left, and the stops of the teardown that it runs when it ends at once (§9.2). It forgives them.

Every other stop is the host's and reaches the top of the run unexamined, as `exit` does.

**A closed standard output** is the reader-gone stop at the run's own boundary. When the reader of the run's output leaves, ral's own write to it ends the run with status 141 and no diagnostic, as a death by SIGPIPE would. That stop attaches only to the lost stream: a cleanup after it is not hurried, and only the cleanup's own write to that stream ends it.

**Reach.** A **foreground interrupt** affects the work that was running when it arrived, including nested runs and the workers of a `gather` in flight, but not a session worker and not a later prompt. An explicit cancellation targets its handle, and a deadline its run scope. Session termination and root abort reach the session's root, and therefore its workers as well as the foreground. Nothing that a worker starts sits where the terminal reaches it, so a terminal gesture reaches a worker only as a session termination or root abort that ral raises itself.

A terminal that ral lent to a program changes how a key is read: the program's death by it can count as a cancellation rather than a failure (§29.4).

### 7.6 Shielded cleanup

The acquisition and release of a `guard` (§8.7) run shielded from ral's cooperative stops for the host's **cleanup grace**, five seconds by default. A root abort passes the shield.

The grace counts from the moment the stop arrives. Acquisition and release, and every release in one unwinding, share one budget; a release gets no new one.

Suppose a stop arrives during an acquisition:

- If the acquisition finishes within the grace, the body is stopped at its first step and the release runs. One that finishes late leaves little for the release: once the grace is spent, even the release's first command is stopped, and the resource may leak.
- If it outlasts the grace, it is stopped and no release runs, so anything it holds leaks.

The shield is cooperative, not an operating-system signal mask. A terminal's SIGINT still reaches the external children of an acquisition or release, and a child that dies of it fails as a signalled program does. If that halts the acquisition, no release runs.

The shield follows ownership, not the place where work was started. It covers pipeline stages, external children, nested evaluations and the workers of a `gather` opened inside the acquisition or release. A worker of a `gather` that was already open, and a session worker, are not covered merely because they were started there. To delegate an acquisition or release to a shielded worker, open its `gather` inside that operand, not around the `guard`:

```ral
guard {
  gather { let h = spawn { acquire-resource }; await $h }
} { |r| use-resource $r } { |r _| release-resource $r }
```

### 7.7 What a failure tells

A diagnostic (§22) explains a failure to a person. ral never puts its explanation into a command's captured `stderr`, and no program reads the explanation's text, since a program may write to standard error without failing and may fail without writing anything.

Hints, context prefixes and notes on the unwinding stay on the live error, outside its record, so `try` does not hand them over, and raising the record drops them.

- A **hint** is advice that a place attaches as the failure unwinds. An error keeps its hints in the order they were attached.
- **Intrinsic advice** is the advice that the typed cause determines: advice about a signal, remedies for a refused operation, the advice that a host's failure carries. A program that exited also gets the session's matching exit-hint entry. Intrinsic advice is computed each time the failure is shown, and is never in the record.

A failure shows the following, in this order; no hint or advice replaces another:

1. For a refused capability, the intrinsic advice, then the hints. For every other cause, the hints, then the intrinsic advice and the exit-hint entry.
2. One count of the bytes that failed captures discarded, summed and capped at 4294967295.
3. A note that later steps of a sequence were not run. It is left out for a program that was not found or could not be run, and whenever any hint or advice is shown.

An `exit` or a stop carries neither the count nor the note.

`audit`'s `` `err `` outcome and `poll`'s `` `ready `` `` `err `` outcome carry the same record that `try` receives.

### 7.8 What leaves a run

Only data leaves a run. A block or handle in the value of a run, at any depth, leaves as `` `opaque [type: 'block'] `` or `` `opaque [type: 'handle'] ``, and the rest of the value is unchanged. The host says so in a note (`--audit` does not), and the run has not failed.

Rules: §20.2, §20.6.

## 8. Control

### 8.1 Sequencing

A newline or a semicolon sequences statements from left to right:

```ral
prepare
let result = calculate
publish $result
```

Execution stops at the first break, so the later statements do not run. A sequence that returns has the value that a block of those statements has (§5.1). Bytes that earlier statements wrote remain observable when a later one fails, unless a capture around the sequence fails (§5.3).

**Within a statement, operands are evaluated in the order written, and then the statement itself.** So every `!{…}` runs where it stands, in a redirect as in an argument:

```ral
cmd > !{a} !{b}               # a, then b, then cmd
$x[0][!{k}]                   # k, then both reads
!{a} > !{b}                   # b, then a: here `!{a}` is the statement
```

A block, a stage of a pipeline and an alternative of `?` hold statements of their own. The condition of an `elsif` and the right operand of `&&` or `||` are evaluated only when reached.

### 8.2 `if`

```text
if condition { then-body }
elsif other-condition { other-body }
else { fallback-body }
```

`else if` is refused (P0001): write `elsif`. Conditions are evaluated in order and must be `Bool`. The body of the first true one runs, or the `else` body if none is, and no other body is evaluated.

An arm is a block, or a `$name` that holds one: `if $c $yes else $no` runs the block `$yes` or `$no`. Anything else that would have to be computed before `if` chose is refused (E0005), so bind it first with `let arm = $arms[a]`. A value such as `5` is refused (T0010).

With `else`, the bodies have one type, and no arm is captured. Commands join commands, and bodies that return values must return values of one type. So `if $c { hostname } else { return 'none' }` is refused (T0011): write `{ return !{hostname} }` to return the command's output. A fresh `return ()` may join a command.

Without `else`, `if` runs for effects and returns `()`.

`if` adds nothing to an ending: a value is the chosen body's, and an error, an `exit` or a stop passes through it, from the condition as from the body.

### 8.3 `case`

`case` takes apart a variant. Its arms are written out at the `case`, one per tag, with an optional last arm `_:` for the tags that no arm names:

```ral
let result = case $reply [
  `ok:  { |value| return $value },
  `err: { |error| raise $error },
]
```

The value must be a variant (T0032). `case` runs the arm whose tag matches, as a function applied to the variant's payload, which is `()` for a bare tag. An arm is a block of one parameter, or a `$name` that holds one, so `` `ok: $handle `` does exactly what `` `ok: { |p| $handle $p } `` does.

The last arm `_:` handles every tag that no arm above it names. It receives the whole variant, not the payload:

```ral
let bump = { |v| case $v [`ok: { |n| return `ok $[$n + 1] }, _: { |r| return $r }] }
```

At least one tagged arm comes before it, and nothing after it. Its type is the whole variant's, so a `case` on what it receives must cover the named tags too, and it cannot pass the value on with a named tag's payload type changed.

All arms have one type, as the bodies of `if` do, and no arm is captured or reordered.

Which tags there are is decided before the program runs. Without `_:`, the value can carry only the arms' tags, and a tag with no arm is refused (T0030). With `_:`, the value may carry other tags, and only an arm for a tag it cannot carry is an error.

Anything that would hide the set of arms from this check does not parse (P0001): a computed table in place of the arm list, a `...` arm, a repeated tag, `_:` with no tagged arm before it, or no arm at all.

Bind a tagged value before `case`, since a tag would take a following `[` as its payload.

A `case` adds nothing to an ending: a value is the arm's, and a break passes through it.

### 8.4 `?`

`?` tries alternatives from left to right:

```ral
cached-value ? fetch-value ? fail [status: 1, message: 'no value available']
```

The first alternative that returns supplies the value. An error moves on to the next alternative, and if every one fails, the chain fails with the last error. A false Boolean is a value, so it does not move on. An `exit` or a stop passes through the chain and selects nothing; a stop is looked for between alternatives.

The alternatives are returners of one type: commands join commands, and returned values agree. A command alternative is never captured; return an explicit capture to join it with text. An alternative that still waits for an argument is refused (T0011): take the argument outside the `?`, as in `{ |i xs| nth $i $xs ? nth $[0] $xs }`.

An alternative is a statement's computation. So a block written there is a value and does not run, and neither does a `$name` that holds one. `cmd ? { echo b }` is refused (T0011); write `cmd ? !{ … }`.

To inspect how a chain failed, use `try`.

### 8.5 `try`

`try` runs a body and, only if the body fails with an error, calls a handler with its record:

```ral
let value = try {
  return !{read-config}
} { |error|
  warn $error[message]
  return default-config
}
```

The handler takes one argument, the record of §7.1.

- If the body returns, its value is the `try`'s and the handler does not run.
- If the handler returns, it has recovered the failure, and its value is the `try`'s.
- An error in the handler is the `try`'s.
- An `exit`, a stop and a panic pass through unchanged. The one stop that a handler can meet is a worker's, which `await` raises as an error (§7.5).

The body and the handler are returners of one type, without capture or coercion. In the example, the body returns the captured text explicitly, so the handler returns text. Neither may want a further argument (T0011): what is to be given to both is taken outside the `try`.

```ral
let at = { |i xs| try { nth $i $xs } { |_| nth $[0] $xs } }
```

`try` covers what runs inside it. A block that the body returns has not run, so it runs outside.

`try` does not capture. What the body writes goes on to the current output, and `$error[message]` is the failure's description, not the command's standard error. Use `audit` (§13) for the bytes and the whole trail. To take the "no" of a program such as `grep` as an answer, and nothing else, use `passes`, `tolerate` or `exits` (§8.6).

### 8.6 `exits`, `passes` and `tolerate`

`exits` runs a body and hands an exit status that is an answer to a handler:

```ral
exits [1] { diff old new } { |status| echo 'they differ' }
```

The first operand is a list of statuses, each from 1 to 255, written as a number or its text (§7.2). It is read before the body starts, and anything else is refused, so `tolerate [nope] { rm f }` removes nothing. A list has one element type, so beside an `Int` a status is written in `$[…]`, as in `$[[1, $n]]`.

If the body fails with a listed status, the handler receives it, an `Int`, and the handler's result is the form's. Every other ending passes on untouched: an unlisted status, with its cause, place and advice; an `exit`; a stop; and a success, whose value is the form's. The body and the handler join as those of `try` do.

Provided that the list is valid, `exits` means the same to a program as the following, where `N` holds the list's integers:

```text
try B { |e| if !{contains N $e[status]} { H $e[status] } else { raise $e } }
```

Two prelude functions stand on it:

```text
tolerate : ∀α:numeric ν. [α] → {Returns[ν] Unit} → Returns[ν] Unit
passes   : ∀ν. {Returns[ν] Unit} → Returns Bool
```

`tolerate` counts a listed status as success: `tolerate [1] { grep p f }`. `passes` runs a test, which is a command that answers by its exit status. If the test succeeds, the result is `true`; if it fails with status 1, the result is `false`; if it fails with any other status, that failure goes on.

```ral
passes { ^test 2 -lt 1 }                          # false
passes { ^test x -lt 1 }                          # fails: test exited with 2
passes { grpe x y }                               # fails: there is no such program
passes { let s = from-string < /no/such }         # fails: the read, with 125
```

The body of `passes` is a command: `passes { is-dir x }` is refused (T0011), since `is-dir` returns a `Bool`, which is the answer already.

The whole body counts: in `tolerate [1] { cat f | grep p }` a failure of `cat` with 1 is tolerated too, so write `cat f | tolerate [1] { grep p }` to spare `grep` alone. Likewise, a `>` inside the body leaves its file as it was when the command fails (§9.6).

### 8.7 `guard`

`guard ACQUIRE BODY RELEASE` runs in that order. The acquisition returns a resource, the body receives it, and the release receives the resource and how the body ended.

```ral
guard { temp-file } { |file|
  echo 'staged contents' > $file
  mv $file destination
} { |file end|
  case $end [
    `ok: { |_| () },
    `err: { |_| rm -f $file },
    `exited: { |_| rm -f $file },
    `stopped: { |_| rm -f $file }
  ]
}
```

All three operands are blocks: the acquisition takes no argument, the body one and the release two. The resource is bound as `let` binds it (§5.3): a command's output is captured as a `String`, so `guard { mktemp -d } { |d| … } …` receives the path. An acquisition that is still waiting for an argument is refused. A two-operand form does not exist; with no resource, write `guard { () } { |_| … } { |_ end| … }`.

The ending passed to the release is

```text
[`ok: Unit | `err: Error | `exited: Int | `stopped: Cause]
```

where `Error` is the record of §7.1 and `Cause` one of the six cause tags of §7.5. The `` `ok `` arm carries `()`, not the body's value. There is no `panic` arm, since a panic runs no release. To raise the body's error again, a release passes the `` `err `` payload to `raise`, which takes the record as it stands (§7.2).

The release runs however the body ends, and the `guard` then ends as the body did. The release's value is discarded. A release that itself fails, exits or stops replaces the body's ending with its own. To ignore an ordinary failure of the release, write `guard $acquire $body { |r _| attempt { release-resource $r } }`; a `try` inside the release can instead report it and carry on.

If a stop is already pending when `guard` is reached, neither acquisition nor release runs. If the acquisition breaks, with an error, an `exit` or a stop, the `guard` breaks in the same way and no release runs. Acquisition and release are shielded (§7.6).

`guard` takes its type from the body alone; acquisition and release contribute none. What the body and the release write goes to the current output. So in `let x = guard { () } { |_| echo hi } { |_ _| () }`, where the body is a command, `x` captures `hi` by the ordinary rule of `let` (§5.3).

Rules: §19.7, §19.8, §20.3, §20.6.

## 9. Bytes

A computation writes bytes and returns a value (§5.3). This section says where the bytes go, how they become values and back, and how files are opened.

### 9.1 Pipelines

A pipeline connects computations with `|`. Every interior connection is an operating-system byte pipe, and position alone decides the wiring: the left stage's standard output becomes the right stage's standard input. The pipeline's value is its final stage's, and may be any ral value. ral never inserts a codec and never turns a returned value into pipe traffic.

```ral
to-json $record | jq '.name' | from-line
```

Stages may be builtins, programs or ral code. An encoder takes its value as an ordinary argument, so the pipeline begins with bytes, and a decoder ends it.

A stage feeds the next by writing, so every stage but the last must be a command or otherwise return `()`. A decoder, which returns a value and writes nothing, can therefore only be last. Each stage must also be ready to run: a stage still waiting for an argument is a type error (T0011) that says what it needs, and for a builtin gives its usage. A redirect or a `|` needs a computation to act on, so one standing on a value is refused (§17.4).

```ral
echo !{length $xs} | cat      # runs: the count is written, then piped
from-json | cat               # refused (T0074): the stage writes nothing
!{ return [1, 2, 3] } | cat   # refused (T0011): a value writes nothing to the pipe
cat notes.txt | { from-line } # refused (E0009): the block is not run
cat notes.txt | !{ from-line } # runs
```

A `|` does not require either side to use the pipe. A stage that writes nothing gives the next an ordinary end of input. A stage that never reads leaves the offered bytes unread; once such a reader ends, ral ends the blocked producer itself (§9.2), so nothing hangs.

There is no second kind of pipe for values: use application or `let`, as in `map { |n| return $[$n * $n] } !{range 0 5}`.

**A stage is a subshell.** Its working directory, environment changes, handlers and bindings are private to it and do not reach the parent. Only the pipe's contents, the final result and recorded observations cross. A worker that a stage spawns belongs to the session, or to the enclosing `gather`, and outlasts the stage.

Rules: §19.10, §20.8.

### 9.2 Failures and the departed reader

ral starts all stages and waits for all of them. A failure in any stage fails the pipeline. When several stages end otherwise than in a value, the pipeline raises one of them:

- an `exit` or a stop outranks an ordinary failure, and a stop (§7.5) outranks an `exit`;
- two stops rank by cause;
- ties go to the earlier stage in launch order, so among plain failures the first failing stage is reported;
- a stage's own *reader-gone* stop, or an enclosing stage's, ranks under everything.

An `exit` in a stage, or a stop reaching a stage from outside the pipeline, ends the pipeline at once: the other stages are torn down, and the pipeline forgives what that teardown stops.

Before any stage starts, ral looks up the program of every stage that is a call to a program, as things then stand, and the grant judges it. If one is missing or refused, no stage runs and no argument is computed. The one exception is a `^` head with a `!{…}` in it: it is computed in its stage, and its program is looked up there.

A stage that fails to start for another reason ends the pipeline at once, as an `exit` in a stage does, and which other stages have run by then is not promised. Its failure ranks as if its stage came first, since a plain failure of another stage may only be that stage's answer to the teardown.

**The departed reader.** A reader often stops before its producer has finished:

```ral
large-producer | head
```

An *interior edge* is the pipe between two stages. It is *dead* once its reader stage has ended. A dead edge affects its writer at one point only: the write in progress on that edge, or else the next one. That write stops the stage with a reader-gone stop, and it is the only ending that the pipeline forgives on account of the edge. A non-final stage stopped in this way has not failed, since no stage reads the rest of its output.

- Everything that the stage does before its first dead write runs to completion: its standard error, its files, its children that never write the edge, and its own exit status if it never writes again. Nothing after that write is promised.
- For a stage written in ral the cut is exact, since its own write raises the stop. A program is stopped shortly after its first dead write: it is killed at once, so it runs no cleanup of its own.
- No dead edge ever delivers a broken-pipe signal or a write error to the writer.
- An exit status already recorded is never overwritten.

So `yes | head -1` succeeds, while `sh -c 'exit 3' | ^true` fails with status 3, never having written the dead edge. A producer that must not be cut is its own statement, or is spawned.

The final stage is different. Its output crosses the outer boundary, and a caller that stops reading it stops the run with status 141, a stop that no `try` catches (§7.5).

- On Unix, any failure of a program that holds that output, once the output has no reader, is that stop, whatever the program wrote and whatever status it chose. Windows cannot ask the stream whether it has a reader, so there it remains a failure.
- Where ral itself passes a program's output on, under `audit` or `watch`, the program meets a closed pipe of its own. Output that found no reader is then that stop once the program has ended, however it ended.

The `guard` release of a reader-gone stage runs, shielded (§7.6). If the release halts on anything but the stage's reader-gone stop, that ending is the pipeline's verdict; if it ends on that stop, it is forgiven. A release's own write to the dead edge is stopped, shield or no shield, and what a program run by the release writes there is discarded.

A teardown cuts no stage at an edge: what is written to an edge whose reader has gone is still read and discarded. An upstream release therefore runs within what remains of the shared grace.

**Terminal input.** A reading builtin never reads a terminal. Given no pipe and no redirect at a prompt, `from-line` fails with ``from-line: no byte input; standard input is a terminal``, and so does `!{ let l = from-line; echo $l } | cat`. How a pipeline owns the terminal differs by system (§29.4, §32).

### 9.3 Codecs

Codecs make every conversion between values and bytes visible in the source. A decoder reads the preceding pipe, or standard input when there is no preceding stage, and returns a value. Decoders take no arguments, except `from-json-at`.

| Decoder | Type | Rules |
| --- | --- | --- |
| `from-bytes` | `Returns Bytes` | every byte, unchanged |
| `from-string` | `Returns String` | valid UTF-8 |
| `from-line` | `Returns String` | valid UTF-8; one final `LF` or `CRLF` removed |
| `from-lines` | `Returns [String]` | split by the line rule (§9.5); valid UTF-8, the error naming the line |
| `from-json` | `∀α:nonunit. Returns α` | UTF-8 JSON, checked (§9.4) |
| `from-jsonl` | `∀α:nonunit. Returns [α]` | one value per line, checked |
| `from-json-at` | `∀α:nonunit. [String] → Returns α` | the value at a pointer, checked |
| `from-csv` | `∀α:nonunit. Returns [columns: [String], rows: [α]]` | the header's names in the file's order, and the rows, checked; the header names each row's keys. An empty file has neither |

**JSON keeps text and numbers apart, and so do the encoders:** `to-json [port: 80]` writes `{"port":"80"}`, and `to-json $[[port: 80]]` writes `{"port":80}`. `null` becomes `()`. A number's spelling decides its kind: without `.`, `e` or `E` it is an `Int`, otherwise a `Float`, so `1` is an `Int` and `1.0` and `1e0` are `Float`s. Nesting has no limit; an integer outside 64 bits, or a number beyond a 64-bit float's range, is an error naming it.

`from-jsonl` decodes each line as `from-json` does. A blank line (only spaces, tabs and carriage returns) holds no value; a line that is not JSON is an error naming it, and a value of the wrong type is named by its position in the list, as `/1`. `from-json-at tokens` parses the whole document and decodes only the value at the RFC 6901 reference tokens `tokens`: an object member by exact key, an array element by canonical decimal index. A token that does not resolve is an error naming the pointer prefix and the object's keys or the array's length.

**CSV.** Cells stay strings, so a numeric use of a cell fails at the decode, naming the column and the line of the use. A row read by labels is a record, and a row read by computed keys is a map. A duplicate header or a ragged row is an error naming it. A record ends at `LF`, `CRLF` or `CR`, and a blank line is passed over. A cell that holds a `"` is quoted whole, with each `"` in it doubled, and only a `,` or the end of the record follows its closing quote; a file that does otherwise is refused, naming the line.

A decoder is a legal pipeline tail:

```ral
let document = cat data.json | from-json
length $document
```

A decoder writes nothing, so `cat data.json | from-json | wc -l` is a type error: bind the value, or encode it again before the next pipe. To run a decoder on a value in memory, encode it into a pipe first: `to-string $json_text | from-json`. `bytes-to-string` (`Bytes → Returns String`) reads `Bytes` in memory strictly as UTF-8.

An encoder takes its value as an ordinary argument and writes bytes:

| Encoder | Type | Accepts, and writes |
| --- | --- | --- |
| `to-bytes` | `Bytes → Command` | those bytes |
| `ints-to-bytes` | `[Int] → Command` | integers 0 to 255, as the bytes they number: `$[[104, 105]]` |
| `to-string` | `∀α:data. α → Command` | any data (no block or handle at any depth), as its ral text |
| `to-line` | `∀α:data. α → Command` | the same, then a newline |
| `to-lines` | `∀α:data. [α] → Command` | each element's text, then a newline |
| `to-json` | `∀α:data. α → Command` | UTF-8 JSON, then a newline; `Bytes` become an array of integers, variants tagged objects |
| `to-jsonl` | `∀α:data. [α] → Command` | each element as compact JSON, then a newline |
| `to-csv` | `∀α:data. [String] → [α] → Command` | the column names, then records or maps, as UTF-8 CSV |

`to-json` and `to-jsonl` refuse, before the run, a value with no faithful JSON form, such as a block, builtin or handle.

`to-csv columns rows` writes the column names as the header, then one row per record or map, with the cells under those keys in that order.

- A key that the columns do not name is not written.
- A row that lacks a column is refused, naming the column and the row's zero-based number.
- A repeated column is refused.
- An empty cell in a table of one column is written `""`, since a blank line is passed over.
- No columns and no rows write nothing; rows with no columns are refused.
- A cell is a `String`, `Int`, `Float` or `Bool`, rendered as `str` renders it. A non-scalar cell is refused, naming its row and key:

```text
to-csv: the cell `k` of the row at index 2 is a list; a CSV cell is text, a number or a boolean
```

Every row is checked before any byte is written. Decoding the result gives text cells, including those written from numbers or booleans.

### 9.4 Checked boundaries

The shape of a JSON or CSV value is the file's, not the program's. A checked decoder's result is therefore a *boundary*: the checker gives it one type for the whole unit, which every use of the value fixes (§18.7), and the decoder admits the value against that type before the program sees it.

```ral
let doc = cat data.json | from-json   # {"size": "12kB"}
let n = $[$doc[size] + 1]             # fails at the decode
```

```text
from-json: the value at `/size` is the string "12kB", but this script uses it as an integer, line 2
```

A mismatch names an RFC 6901 pointer into the value, what was found, what the program uses it as and the line of that use. For a missing field, that is the line that reads it.

- An open record (the fields that the program reads) admits extra fields; a closed record literal refuses them.
- A decoder never converts a value to fit its type.
- A JSON number keeps its kind, so a position used as a `Float` refuses `3`. Applying `float` at the use accepts both kinds.
- Elements that the program uses only as numbers, and neither as `Int` nor as `Float`, may be of both kinds, as those of `[1, 1.5]` are. They compare exactly, and arithmetic on one of each takes the `Int` as the nearest `Float`.

The checked boundaries are `from-json`, `from-jsonl`, `from-json-at`, `from-csv` and `env`, and the hosts' `exarch-agents`, `exarch-board`, `exarch-pins`, `exarch-context` and `_ed-state`. Each call admits its own result. `from-csv` checks rows against their use, and `env` checks the environment as a record or a map; neither converts text to numbers. A boundary returns first-order data only, so using decoded data as a block or a handle is refused before the program runs (§18.7).

### 9.5 Lines

One rule says where a line ends:

- a terminator is `LF` or `CRLF`; the `CR` of a `CRLF` belongs to it, and only that one `CR`;
- a lone `CR` is text, whether in a line or at the end of input;
- the last line need not be terminated;
- each line strips its own terminator, so mixed endings are fine.

| Input, as a ral string | Lines |
| --- | --- |
| `""` | `[]` |
| `"a"`, `"a\n"` | `["a"]` |
| `"\n"` | `[""]` |
| `"a\n\n"` | `["a", ""]` |
| `"\n\na"` | `["", "", "a"]` |
| `"a\r\nb\nc\r\n"` | `["a", "b", "c"]` |
| `"a\r\n\r\nb"` | `["a", "", "b"]` |
| `"a\rb\n"` | `["a\rb"]` |
| `"a\r"`, `"a\r\r\n"` | `["a\r"]` |

`from-lines`, `from-jsonl` and the string function `lines` build lists by this rule; `fold-lines` passes one line at a time to its step, and the prelude's `map-lines`, `filter-lines`, `each-line` and `line-count` use it too (§15.6). Capture (§5.3), `from-line` and `ask` do not split: they remove at most one terminator from the end of what they read, so `"a\r\n\r\n"` becomes `"a\r\n"` and `"a\r"` stays.

ral writes `LF` alone: `to-line`, `to-lines`, `to-json`, `to-jsonl` and `echo` never write `CRLF`. `to-lines` terminates every element, so `to-lines []` writes nothing, `to-lines [""]` writes one `LF`, and `from-lines` inverts `to-lines` on every list of strings in which no element contains `LF` or ends with `CR`.

### 9.6 Redirects

A redirect attaches the input or output of a computation to a file, or to a string:

| Form | Meaning |
| --- | --- |
| `> path` | replace a file atomically when possible |
| `>~ path` | truncate the file and stream into it |
| `>> path` | append |
| `2> path` | stream standard error into a truncated file |
| `2>> path` | append standard error |
| `2>&1` | send standard error wherever standard output goes |
| `< path` | read standard input from a file |
| `<< value` | read standard input from a string (§9.7) |

Any stage takes trailing redirects, `if` and `case` included (`if $ok { a } else { b } > log`), and a call's redirects may stand between its arguments (`cmd a > f b`). No redirect stands on a value (§17.4).

A redirected stage must be ready to run, not waiting for arguments: `to-json > f` is refused (T0011) and `to-json $value > f` is ready.

A redirect's operand is any atom, so a path held in a record is read where it is used, `cmd > $paths[log]`. It names a path, or after `<<` the text fed in, and is rendered as an interpolation part is: a string, number or Bool. Bytes, a list, record, map, block or `()` is refused (T0074) before anything runs.

**Refused forms.** Only the forms in the table are accepted.

- `1>`, `02>`, `2>&01` and bash's `&> file`, `>& file` and `|&` are parse errors (P0001) that name the ral spelling.
- So are `3>`, `4<`, `>&5` and every other numbered descriptor: ral has no descriptors beyond the three streams, and no facility for managing a program's inherited handles. A number meant as an argument takes a space, as in `echo 1 > file`.
- `2>~` is refused: standard error always streams, and is written `2>`.
- `2>`, `2>>` and `2>&1` take a space before them after quoted text, `$(name)`, or a closing bracket: `echo "a"2>f` is refused (P0001). In `echo a2>f` the `2` is part of the word `a2`.
- `1>&2` and `>&2` are refused too. A diagnostic is what `warn` is for, and `2>&1` is the other direction.

**One destination a stream.** Each stream may be redirected once (`cmd > a > b` is refused). Where a stream goes does not depend on the order of the redirects: `cmd 2>&1 > f` and `cmd > f 2>&1` both send both streams to `f`.

A regular file takes one stream: `cmd > f 2> f` is refused before `f` is opened, whatever the modes and however the two operands spell the file, a link included; `cmd > f 2>&1` is how both streams reach it. A device or named pipe has no content for one stream to overwrite, and takes both.

**Order.** All operands are evaluated before any file is opened. By then a program has been found and the arguments of a command or a handler have been judged (§6.4), so a missing program or a refused argument leaves the files alone. Files are opened in the order stdin, stdout, stderr. Relative paths are read against the scoped working directory (§10.2).

**Redirects in pipelines.** A redirect on a stage overrides the pipe. In `cmd > file | next`, `cmd` writes to `file` and `next` sees end of input, unless a `!{…}` in `cmd` itself writes to the pipe.

A stage after a `|` may not take its standard input from elsewhere on the stage itself: `a | b < f` and `a | b << $v` are type errors (T0070), because the file or string would answer every read that `b` makes and leave `a` writing to nobody. Drop the pipe, run the producer on its own, or `spawn` it. A read redirected deeper in the stage, within a block or on one call among several, supplies that call alone and is legal.

**Atomic `>`.** For a regular file, `>` writes a temporary file beside the destination, named `.ral-write-…`, flushes it, then renames it over the destination. If the body fails, ral discards the temporary file and leaves the old content. An `exit` or a stop discards it too, even if the program ends with status 0 on the stop's signal. A commit that fails is an error. For a device or other non-regular destination `>` streams instead.

A `>` that is the last thing a pipeline's stage does is decided by the pipeline: the file is replaced when all stages have ended and none failed. So `^false | sort > f` keeps the old `f`, as `!{ ^false | sort } > f` does. A pipeline that is itself the last act of a stage leaves its files to the outer one.

A `>` is a stage's last act where no work is left around it. `within`, `grant` and a handler arm leave none, so ``^false | grant [deny: [net: [`any]]] { sort > f }`` keeps the old `f`. A `>` in the body of a `try`, in a `guard`, an `audit`, a `gather` or a capture, or under another redirect, has work around it and is decided when its own command ends: ``^false | !{ sort > inner } > outer`` leaves only `outer` to the pipeline. The handler of a `try` has none around it.

Several files of one pipeline are replaced in the order of the stages, up to the first that cannot be. To read the file in the same pipeline, use `>~`, or two statements.

Atomic `>` protects against failure; it is not a lock, and concurrent writers may still race. The rename comes when the command ends, or its pipeline. What a process that the command left behind writes later is added to the new file, or is lost if the command failed or another `>` has replaced that file since.

`>` follows a symbolic link and replaces its target. What it leaves is a new file, which takes from the old one only the following:

| | Kept | Where it cannot be kept |
| --- | --- | --- |
| owner, on Unix | yes | `>` is refused before the body runs, naming the owner and `>~`, which writes the file in place. So it is with a file of another user, even one that all may write. |
| mode, on Unix | all but the set-id bits that any write to a file clears: set-user-id, and set-group-id on a group-executable file. So a `>` over one's own file of mode 4755 leaves it 755. | — |
| group, on Unix | where the user may give it, but never group 65534, which a container shows for every group that it has no name for | `>` goes on without a word. The new file is in the group that any file made there gets, and its group and others each get only the permissions that both had before, without set-user-id or set-group-id: 640 becomes 600, and 664 becomes 644. |
| POSIX ACL, on Linux | the ACL, or its absence: a file without one gets none from its folder | the new file is its owner's alone, where the ACL or the group that it speaks of cannot be kept; where the old file's ACL cannot be read, `>` is refused |

Nothing else is kept. On macOS the new file takes the ACL that it inherits from its folder. On Windows neither owner nor access rules are kept: the new file belongs to its writer and has the access rules of its folder, as any file made there does. Another hard link keeps the old content, and extended attributes are lost. `>~` keeps the hard link, the extended attributes and the macOS ACL.

A file's own write permission guards it from `>` as from `>~` and `>>`: an existing file that the user may not write is refused before the body runs, although its directory would let the rename replace it. `>` also needs the directory, to make and rename the temporary file; a sticky directory refuses the rename over another user's file. For a writable file whose directory refuses either step, use `>~`.

Use `>~` when readers should see output as it is produced, or for a device or named pipe. Opening a named pipe waits for its other end, and writing to a full one for its reader; a stop ends either wait. `2>` streams, so that diagnostics are not delayed.

A redirect has the type of its body. A streaming redirect (`>>`, `>~`, `2>`) lands byte by byte, so what it wrote stays whatever the ending.

Rules: §17.4, §19.10, §20.5.

### 9.7 Here strings

`<<` feeds a string to standard input. It is not a heredoc delimiter.

```ral
from-json << '{"name":"Ada"}'
```

It writes exactly the string, adding and removing nothing: a multiline literal begins at its opening quote. To indent the text under the command, write `<< !{dedent #'…'#}`. `dedent` (§15.4) also takes off the line break that opens the literal and the one that closes it, so the final newline goes.

Whitespace after `<<` is required; there is no `<<<`, and `<<` feeds descriptor 0 only. A bare word after `<<`, a numeral included, is refused (P0001) as a mistaken heredoc: use a quoted, raw, interpolated or dereferenced string.

A large here string is written while the reader reads, so a full pipe cannot deadlock the launch.

## 10. Scopes and handlers

Values are lexically scoped (§5.5). Execution context is dynamically scoped: the directory, the environment overlay, the grants and the handlers in force at the call site remain active in the callee.

```ral
let place = 'definition'
let show = { echo $place }

within [env: [:, MODE: 'test']] {
    let place = 'call site'
    show                 # prints "definition"
    echo !{env}[MODE]    # prints "test"
}
```

A closure keeps its defining environment, while the calls it makes use the caller's dynamic context.

### 10.1 `within`

`within` runs a block in a changed dynamic context:

```ral
within [
    dir: 'project',
    env: [:, MODE: 'test', RETRIES: 3],
    handlers: [:, deploy: { |args| to-json [mock: true, args: $args] }],
    handler: { |name args| fail [status: 1, message: "unexpected: $name"] },
] {
    deploy staging
}
```

It takes four options:

- `dir`, the working directory;
- `env`, a map from variable name to string, overriding the environment;
- `handlers`, a map from name to handler;
- `handler`, one catch-all handler.

**The options rule.** The options of `within` and `grant`, and the tables `allow:` and `deny:`, are syntax, like the arms of `case`. Each name is written out, at most once; its value may be computed, as in `within [dir: $d]`. So the text of a grant says which subjects it speaks of. A profile ends in `grant`'s options (§21.5). The rule is the same in every one of these places:

| Written | Refused with |
| --- | --- |
| a bound bundle (`within $opts { … }`), a spread into the bracket, a repeated name, a computed name (`[$k: …]`) | P0001 |
| a name the form does not have (`within [cwd: …]`, `grant [nett: …]`) | T0076 |
| a bound, spread or map `allow:` or `deny:` table, or a list in its place | T0079 |
| a name written twice inside such a table | E0007 |

Since the names are syntax, a condition on whether an option is given is written around the whole form: `if $c { within [dir: $d] { … } } else { within [] { … } }`. `[]` names no options; `[:]`, an empty map, is refused.

The maps `env:` and `handlers:` are ordinary values whose keys are data, not names: `handlers: $table` and `handlers: [:, ...$table, ll: { |args| ls -lh ...$args }]` are both valid. A record such as `[ll: …]` or `[PATH: …]` is refused with the map spelling; the empty handler map is `[:]`, not `[]`.

All values are evaluated and checked before the body runs, against the incoming context. In particular, `dir` is resolved before a new `env` overlay takes effect, so a `HOME` override beside it does not change how `dir` is read. The environment is then installed outermost, then the directory, then the handlers.

The scopes cover the body, including functions defined elsewhere, nested blocks and tail calls. Handler dispatch may mask handlers (§10.6), but never the directory or the environment. A worker spawned in the body inherits the context in force at its birth.

When the body ends, `within` restores exactly what it scoped: the directory (under `dir`), the overlay and the handlers. Any other shell state persists, such as a `cd` in a body without `dir`.

`within` has the type of its block and ends as it does.

Rules: §19.8, §20.7.

### 10.2 The directory

`dir` is a `String`, resolved against the current directory, checked for read authority, and required to name an existing directory. An empty path, a missing one, a file, or a path the grant denies is an error before the body runs.

The working directory is one piece of shell state: `cd` sets it, and `cwd` and every relative path read it. `dir` makes `within` a local handler for that state: it saves the directory, sets it, runs the body, and restores it when the body ends, however it ends. A `cd` inside the body therefore moves only the scope's directory:

```ral
cd /usr
within [dir: /usr/share] {
    cd man
    echo !{cwd}      # prints "/usr/share/man"
}
echo !{cwd}          # prints "/usr"
```

The directory is used by ral's path operations, relative executable lookup, redirects and programs. It is not used by `use` (§14.2). ral never changes the process's own working directory, since workers would race on it; instead, each program is launched in the logical directory.

Setting the directory on entry to `within` is not a `cd`. So a `shell` list without `` `chdir `` does not refuse `dir`, although a `cd` in the body still needs `` `chdir ``.

`cd path` (`∀ν. String → Returns[ν] Unit`) changes the logical working directory. It resolves `path` as every path builtin does, so a quoted `~` is text (§3.6). Under a grant, the new directory must be readable. How far the change reaches depends on where the `cd` is:

- a top-level `cd` persists into later runs;
- a `cd` inside a function call or a forced block changes the caller's directory, up to the nearest `within [dir: …]`;
- a `cd` in a pipeline stage is private to the stage (§9.1).

**`PWD` and `OLDPWD`.** ral keeps the working directory itself, and these two variables are not in the environment that `env` reads. `within [env: …]` cannot set them: naming either is refused before the body runs; use `cd` or `within dir`. A program is given `PWD` and its real working directory from the logical directory. It is given no `OLDPWD`, since ral keeps no previous directory.

### 10.3 The environment

`env` is a `Map String`: write `[:, NAME: 'value']`, or `[$name: …]` for a computed name. Nothing is converted implicitly. A bare `8080` is text, but a number held in a variable must be converted with `str`; any other value is a type error. `[:]` overrides nothing.

```ral
within [env: [:, PATH: 'tools:/usr/bin', DEBUG: 'true']] { build }
```

What the overlay is laid over is the host environment as far as the active grants give it (§12.6a). An inner overlay shadows the same key in an outer one; other keys are inherited. An overlay sets variables and never removes one. The previous overlay is restored exactly when the scope ends. There is no general `setenv`.

The overlay is used by `env`, `user`, `home`, `~` and XDG resolution, `PATH` lookup, grant places (§12.2) and every program. `temp-dir`, `temp-file` and the `` `tempdir `` place follow its `TMPDIR`; on Windows, its `TMP` and then its `TEMP`. A program is started only with variables that it can be given. So `within [env: …]` refuses, before the body runs, a name that is empty or holds `=`, and a name or value that holds NUL.

### 10.4 Handlers

A named handler reinterprets one name:

```ral
within [handlers: [:, git: { |args| echo "git called with: !{intercalate ' ' $args}" }]] {
    git status
}
```

A handler takes one parameter, the call's argument list, and the singular `handler:` takes two, the name and the list:

```ral
within [handler: { |name args| echo "unknown: $name" ...$args }] {
    unknown-program 'arg'
}
```

**The type.** A named handler has type `{[String] → Command}` and the catch-all `{String → [String] → Command}`. The type does not depend on the name, on any other handler, or on what is handled.

- Every handler is a command. So `curl: { |args| echo '{"ok":1}' }` is a handler, while `curl: { |args| '{"ok":1}' }` is refused (T0011), since it returns a `String` where it should write one.
- An arm that returns `()`, and could be either a command or a value-returning computation, is a command, so a `let` binds what it writes. An arm that already returns a value does not stand as a command.
- The number of parameters is given by the arm's type, not by its spelling. With `let forward = { |tool args| echo $tool ...$args }`, `{ forward 'git' }` is an arm, while `{ echo hi }` and `{ |a b| … }` are not.

A `handlers:` value that is a record (`[git: …]`) or a list is a static type error, and there is no record-to-map conversion.

**Checking.** Every handler is checked statically, never at installation. `within`'s entries and catch-all, and the rc's `handlers:`, are checked where they are written (§24.2). A manifest's handlers are checked at the `plugins:` element that receives the manifest (§25.2).

A map written out in `within` is checked entry by entry, so a diagnostic names the handled name and points at its handler. Its names also inform diagnostics in the body. Any other map, one that is bound or has a spread or a computed key, is checked as a whole and contributes no names.

**The arguments** are rendered as text (§6.4), so that an arm can stand in for an external program. This holds even for an arm that handles `echo`: `$args[0]` is text even where the call wrote `$[1]`. Use `int` or `float` where the arm wants a number.

`detach` cannot be handled (§11.7). Handlers are not names: they are used only at a call head, and `$name` does not fetch one.

### 10.5 Which handler answers

For a bare head with no value binding (§6.3), ral searches the handler frames from innermost to outermost. At each frame it takes the named arm for the name, or else the catch-all. A base command is never taken by a catch-all: for `echo`, say, the search skips catch-alls but still tries named arms. For every other name, a nearer catch-all intercepts it even where an outer frame has a named arm for it.

An arm installed under a name held by a value binding, a builtin included, is accepted silently but never reached where that binding is in scope.

```ral
within [handlers: [:, a: { |args| echo 'outer named a' }]] {
    within [handler: { |name args| echo 'inner catch-all' }] { a }   # inner catch-all
}
```

The handlers that `within` installs are removed when it ends. The rc and plugins also install persistent handlers (§24.1, §25.1), which cannot be added, replaced or removed while a program is running.

For a helper of your own, bind a function, which takes its list by ordinary application: `let ll = { |args| ls -lh ...$args }`, then `ll ['--all']`.

### 10.6 Deep, self-masking handlers

Handlers are deep: an interception does not consume a frame, which stays available for later calls. They are also self-masking: while a matched arm runs, ral hides the arm's whole frame and every frame nearer the call site. Only frames older than the matched one, and frames the arm installs, are visible. So a call to the same name cannot re-enter the arm, and reaches what is behind it:

```ral
within [handlers: [:, git: { |args|
    echo 'before'
    git ...$args          # past this frame
    echo 'after'
}]] {
    git --version
}
```

The frames come back in their order when the arm returns, fails, exits or is stopped. A worker spawned in an arm inherits the visible frames, not the masked ones.

Only handler lookup is masked. The arm runs with the call site's directory, environment, grants, redirects, captures and audit trail. Its bytes, and those of the programs it forwards to, reach the live streams.

There is no `resume`: the arm's return is the result of the intercepted call, and execution continues once. An arm may instead fail, or forward.

Rules: §19.8, §20.4.

## 11. Workers

A *worker* is a block running concurrently. A *handle* is the value that lets a program wait for it, read it or cancel it.

### 11.1 Who owns a worker

Every concurrent block has exactly one owner, fixed at birth:

| Owner | Born of | Ends |
| --- | --- | --- |
| a *gather* | a `spawn` or `watch` inside a `gather { … }`, a worker's body, or a batch script (a file, `-c` or standard input) | joined or stopped when the gather exits (§11.4) |
| the *session* | a `spawn` or `watch` with no gather around it, at the prompt or in an agent's session | when it completes, is cancelled, or the session ends |
| *nobody* | `detach`, which gives an operating-system process away | never by ral (§11.7) |

The cancel scope of a gather's worker lies below the scope that was current when the gather was entered. An ordinary call is not concurrent: it belongs to the current run. `spawn` and `watch` return a `Handle` to their worker; `detach` returns only a receipt (§11.7).

Whether a failure counts depends on the owner:

| Work | Does its failure count? |
| --- | --- |
| a gather's worker, a worker's or a script's included | yes (§11.4) |
| a session worker | only when `await` or `race` raises it |
| a detached process | no |
| what a guest's program leaves running (§30.2) | no; the program's own status is its outcome |

A session worker is not part of the run that created it: interrupting or timing out that run does not cancel it, and its ending never fails a run or the session. A gather's worker is part of its run, so an interrupt or timeout on the run reaches it. A worker's standard input is empty, so it cannot steal interactive input.

A session worker's birth reaches the host as a worker observation (§13.2). Its ending is announced at most once, and only by a host that announces at all. It is announced only if the result is still unclaimed when the host reads it, at the prompt or at an agent's batch admission; a later claim does not retract the announcement.

A gather's workers, a batch script's included, are announced neither at birth nor at ending, since their results reach the session through their owner. They are still listed by `workers`, still count against a host's cap, and, unless watched, buffer their bytes until claimed.

### 11.2 `spawn`

`spawn [TITLE] BODY` starts a block concurrently and returns its handle at once.

```ral
let build = spawn 'build' {
    echo compiling
    return 'built'
}

echo 'the build is running'
let result = await $build      # writes compiling, binds 'built'
echo $result
```

`spawn` is a form, not a function (§3.7). `BODY` is a block. `TITLE`, written before it, is a `String` that names the work to people: in the audit trail (§13), in host notices and in `workers`. With the white space at its ends removed, it must be non-empty and on one line. It may be left out, and the worker is then named after its source location, `block at <script>, line N`. Whether a title is required is the host's policy, checked when the form runs and before any worker is born (§27.1).

A `spawn` with no operand or with three is a parse error (P0001), and so is a trailing `&`, which names `spawn`: a POSIX `&` makes a job that `fg`, `bg` and `disown` address, while `spawn` makes a worker addressed by its handle. A pipeline is spawned by naming it in the block, `spawn 'errors' { cat large.log | grep error }`.

The worker sees the values its block captured; they are immutable, so workers share no mutable bindings. Each worker has its own shell state, a snapshot of the context at its birth: its directory, bindings and later changes are private, and its result returns through the handle.

A `spawn` inside a pipeline stage belongs to the gather the stage runs in; one nested in a worker belongs to that worker's gather.

`spawn` returns a `Handle (Returns A)`, or `Handle Command` for a block that is a command. It carries the block's type, so what `await` gives is what the block would give run here.

The worker's error, `exit` or stop is met at `await` (§11.3), not at `spawn`.

**Buffered output.** Each worker has its own standard output and standard error buffers, and nothing it writes appears on the spawning run while it runs. `await` writes them to the awaiter's streams; `poll` returns them as `Bytes`. A claimed worker retains none.

**Cut streams.** Each buffer holds at most 16 MiB. Past that, ral keeps the exact prefix and continues to drain the writer, so a chatty program cannot deadlock on a full pipe. It counts and discards the rest, and writes no marker into the stream. A *replay* of a cut stream, by `await`, `race` or a gather's join, writes the prefix and then ends by how the block ended:

| The block | The replay |
| --- | --- |
| returned | fails, naming the worker, the stream and the bytes written and kept |
| failed, exited or was stopped | ends as the block did, with a note on standard error for each cut stream |

A replay fails wherever the bytes go: `await $h > out.bin` keeps the old `out.bin`, and `await $h | cmd` fails though `cmd` has read the prefix, unless `cmd` stopped reading before its end (§9.2).

A capture, or another worker's buffer, into which the prefix is replayed counts the lost bytes as written and keeps nothing after them. So a `try` around the `await` does not make the capture bind a prefix (§5.3).

Redirect high-volume output inside the block when the whole stream matters: `spawn 'server' { python -m http.server >~ server.log 2> server.err }`, with `>~` since a `>` keeps nothing of a command that is cancelled (§9.6). Explicit redirects bypass the buffer.

Rules: §19.8, §20.8.

### 11.3 Handles

A live handle is a capability for one worker, local to the shell that made it. `await`, `race` and `cancel` eliminate it; `poll`, `is-done` and `first-settled` observe it. A handle may be stored, passed to functions and returned through blocks.

No live handle crosses to a child (§27). When a host passes shell state to a child, every inherited handle becomes *withheld*, including handles held in collections, captures and handler arms. Its type and title remain, but all six operations refuse it, naming the title and advising that it be awaited where it was spawned.

**Lifecycle.** A worker moves one way through four states, which separate whether it still executes from who holds its result:

| State | Execution | Result | Counts against a cap | Listed |
| --- | --- | --- | --- | --- |
| `` `running `` | not ended | unclaimed | yes | yes |
| `` `stopping `` | not ended | claimed by `cancel` | yes | yes |
| `` `ready `` | ended | unclaimed | no | until claimed or reaped |
| `` `consumed `` | ended | claimed | no | no; an existing handle still observes it |

A worker's execution has ended when its computation, the join of its own workers (§11.4) and its final stream flushes are all done. `` `stopping `` means that the worker itself was claimed by `cancel`; a worker reached only by a parent's cancellation stays `` `running `` until it publishes its ending as `` `ready ``.

A result is *claimed* atomically and at most once, by `await`, `race`, `cancel` or the owning gather. Whether a handle has been claimed is checked at run time; its type does not record it.

#### `await`

`await h` (`∀α ν. Handle (Returns[ν] α) → Returns[ν] α`) gives the awaiter what the block did, which ran earlier and concurrently in the worker's own shell (§11.2):

1. it waits while the worker is running, then atomically claims the result;
2. it writes the worker's standard output, then its standard error, to the awaiter's current streams (inside a capture, `let out = await $h` captures them; under `2> f` the errors go to `f`);
3. it ends as the block ended: returns the value, raises the failure as it stands (cause, provenance and report decoration included), re-raises its `exit` or stop, or resumes its panic.

Step 3 has two exceptions. If the bytes cannot be written, that failure is the `await`'s, and the block's ending is lost. A cut stream is the other (§11.2): a returned value is lost.

So `await` of `spawn { echo hi }` is a command, and `let x = await $h` binds `"hi"`; `await` of `spawn { echo pre; return 5 }` writes `pre` and returns `5`. A failure that `await` raises belongs to the awaiting run, so `try` recovers it.

```ral
let result = try { await $build } { |error| return "build failed: $error[message]" }
```

`await` of a claimed handle writes nothing and fails with ``await: already claimed: a worker's result can be claimed once, by `await`, `race`, `cancel` or its `gather` ``. This is an ordinary failure; the block does not run again.

`await` waits in *sweeps*. Each sweep checks for the caller's cancellation first, and only then looks at the handle. So a pending cancellation unwinds the wait without claiming even a ready result. An `await` interrupted while it waits claims nothing: a session worker runs on and may be awaited later.

#### `poll` and `is-done`

`poll h` never waits, writes or claims. It samples state, time and result together and returns:

```text
[ `running:  [stdout: Bytes, stdout-total: Int, stderr: Bytes, stderr-total: Int,
              elapsed: Float]
| `stopping: [elapsed: Float]
| `ready:    [stdout: Bytes, stdout-total: Int, stderr: Bytes, stderr-total: Int,
              elapsed: Float, outcome: [`ok: A | `err: Error | `exited: Int | `stopped: Cause]]
| `consumed: [elapsed: Float] ]
```

The fields are these.

- `outcome` says how the block ended: it returned, failed, ran `exit` with a status, or was stopped with a cause. `Error` is the record of §7.1, which `try` and `audit` give too, with its provenance already completed. `Cause` is the variant of the tags of §7.5.
- `elapsed` is in seconds on a monotonic clock: the time so far while the worker executes, and frozen at completion afterwards.
- `stdout-total` and `stderr-total` count the bytes written to each stream, as in `audit`'s command records (§13.2). So a stream is complete exactly when its total is at most 16 MiB (§11.2). A `watch`ed worker keeps and counts nothing.

The `` `running `` bytes are a cumulative snapshot that polling does not consume, so a later `poll` or `await` still sees all of it. A ready poll leaves the handle unclaimed, so one may poll until ready and then `await`, and the bytes are written once. `poll` **never fails because a result was claimed**: such a handle reads `` `stopping `` or `` `consumed ``, without output or outcome.

`poll` raises no ending; only `await`, `race` and a gather's join do. A block stopped by a parent's cancellation or a timeout ends as a failure of its own, so it is `` `err `` here; `` `stopped `` is left for a stop from outside the session. A panic of ral itself is not data: `poll` resumes its unwind.

`is-done h` (`Returns Bool`) says only whether execution has ended (`` `ready `` or `` `consumed ``). It copies no output, builds no outcome and resumes no panic.

#### `first-settled` and `race`

`first-settled hs` waits until one of the handles is `` `ready `` and returns its 0-based index. It writes and claims nothing, so the handle remains ready for a later `await` or `poll`, though nothing reserves it against other callers.

Each sweep checks for the caller's cancellation, then scans in list order:

- the first ready handle wins;
- claimed handles are skipped;
- while some handle is running, it waits;
- if none can ever give a result, it fails with `first-settled: already claimed`, completed as `await`'s message is.

An empty list is an error.

`race hs` proceeds as follows:

1. it claims the first ready handle, by the same sweep;
2. it claims and cancels every remaining unclaimed handle;
3. it drains them all, including arguments already stopping, within one cleanup-grace deadline;
4. it writes the winner's bytes and ends as an `await` of the winner would.

The losers' bytes are never written, except lines that a `watch`ed one has already written. A worker stopped by an enclosing scope, and not claimed by `cancel`, publishes `cancelled` or `timed out`, and can win. An empty list is an error, and so is a list with nothing left to claim (`race: already claimed`, completed as above).

```ral
let a = spawn 'mirror a' { curl 'https://a.example/data' }
let b = spawn 'mirror b' { curl 'https://b.example/data' }
let first = race [$a, $b]
```

#### `cancel`

`cancel h` claims the result and ensures that the worker stops. What it does depends on the handle:

- A running worker is signalled and becomes `` `stopping ``. When it ends, its ending and the output kept for `await` are discarded, and it becomes `` `consumed ``. A `watch`ed worker's lines are written to the end.
- A ready worker is consumed at once, and its output is discarded.
- On a claimed handle, `cancel` does nothing.

`cancel` returns `()`. Afterwards `await` and `race` fail as already claimed, `poll` reads `` `stopping `` or `` `consumed ``, and `is-done` reads `true` once execution has ended. Cancellation is cooperative for ral code and is propagated to programs' process groups; a stopping worker is still live until its execution ends.

A worker stopped by a parent's cancellation or a timeout, and not by its own `cancel`, ends as a ready failure of its own. Cancelling a worker cancels every worker it started, and each of those ends with `cancelled`, status 143; a timeout on an enclosing scope ends them with `timed out`, status 124.

A cancelled worker claims its workers as it halts. So an `await` of one of them from outside meets that ending only if it claimed first.

### 11.4 `gather`

`gather BODY` runs a block that owns the workers spawned inside it: nothing it started outlives it. It has the block's type, since joining changes no type.

```ral
gather {
    let b = spawn 'build' { echo building; return 1 }
    let l = spawn 'lint'  { echo linting; return 2 }
    return [build: !{await $b}, lint: !{await $l}]
}
```

A `within` inside the body does not move the workers. A worker's body is a gather of its own, so a worker applies these rules to its own children. Each gather keeps its own set of workers, and does not lose it when an error, `exit`, stop or panic unwinds the stack.

- **Close.** As soon as the body ends, enrolment closes for good. A late `spawn` or `watch` (from a concurrent pipeline stage, say) is refused before its worker starts, with `the gather scope is closed`.
- **Return.** When the body returns, each worker still running or ready is claimed and awaited in birth order, and its output joins the gather's. A worker already claimed is skipped. The first failure, `exit`, stop or panic among them is the gather's. The rest are then claimed and cancelled and, unless that ending is a panic, drained. So a normal return joins, and cancels nothing unless a join meets one of these.
- **Halt.** When the body fails, exits or is stopped, every worker not yet claimed is claimed and cancelled, and all are drained before the halt propagates.
- **Drain.** On either exit, a panic apart, the gather waits, under one cleanup-grace deadline (§7.6), for every accepted worker to reach ready or consumed, including ones already stopping. Cancellation is cooperative, so a worker that ignores it past the grace stays `` `stopping `` after the gather returns: it stays listed and keeps its seat against the cap until it ends.

A gather is synchronous: it ends before the run that entered it. A handle may leave its gather as a value, but the gather has claimed the worker. So a later `await` fails as already claimed, while `poll` and `is-done` still observe it. A worker meant to outlive the expression is spawned outside any gather.

**A batch script is a gather's body** (§11.1) and ends like one. So a script whose forgotten worker failed fails with that worker's status. A panic resumes its unwind without waiting; a watched worker's lines were written as they came. Under `--audit` the workers' observations join the script's trail (§13.1).

A worker that never ends, a server say, keeps the script waiting: `cancel` it or `exit`. An interrupt or the run's timeout also ends the wait, and the worker too.

```ral
let server = spawn 'docs' { python3 -m http.server }
curl -fsS --retry 5 --retry-connrefused http://localhost:8000/
cancel $server
```

**The prelude** writes three forms of fan-out over `gather`:

```ral
let replies = par { |u| return !{curl $u} } $urls $[4]
let checks = both { return !{cargo build -q} } { return !{cargo clippy -q} }
let data = first-success [{ curl 'https://a.example' }, { curl 'https://b.example' }]
```

- `par f items jobs` is the parallel map. It runs at most `jobs` workers at once (`jobs <= 0`: one per item), and starts a new one as soon as one settles. The first failure observed is raised at once, and the others are cancelled and drained. On success the workers are awaited in input order, which replays their output and collects their values in that order. `f` must return a value; to replay output instead of collecting text, write `par { |u| curl $u; return () } $urls $[4]`.
- `both first second` runs two value-returning blocks and returns `[fst: …, snd: …]`. It awaits `fst`, then `snd`, so it does not fail fast; a failure in either is the call's.
- `first-success blocks` runs each block in a worker inside a gather, and ends as the first to succeed, the others being cancelled and drained. A block that fails while others remain is set aside and its output discarded; if all fail, the call ends as the last one seen to fail. Blocks are seen as `first-settled` scans them, so of several already finished the first in the list is taken. An `exit` or a stop in a block ends the call. A success whose output was cut fails it (§11.2). An empty list is an error. (`race`, by contrast, ends as the first to settle, failed or not.)

Their workers are titled `par #i`, `both.fst`, `both.snd` and `first-success`.

Rules: §19.8, §20.8.

### 11.5 The registry

Every worker is registered at birth in the owning shell. The entry holds an id, a title, an owner, birth times on a monotonic and a wall clock, and the handle, which holds the single completion stamp. Nested workers share the shell's registry. The id identifies a worker in `workers`, audit trails and notices; the title is for people. **A worker id is not a capability**: nothing turns an id or a title back into a `Handle`.

`workers` returns one record per running, stopping or unclaimed ready worker, in ascending id order:

```text
[id: Int, title: String, owner: [`session: Unit | `worker: Int | `gather: Unit],
 state: [`running: Unit | `stopping: Unit | `ready: Ending],
 started: Int, elapsed: Float, settled: [`some: Int | `none: Unit]]
Ending = [`ok: Unit | `err: Error | `exited: Int | `stopped: Cause | `panic: String]
```

- `owner` is `` `session `` for a worker born outside any gather, `` `worker n `` for one born in worker `n`'s body, and `` `gather `` for one that a `gather` form or a batch script owns.
- `started` and `settled` are Unix seconds. `settled` is `` `some `` only when the worker is ready.
- `elapsed` is as in `poll`.

Each row comes from one snapshot, so its fields agree. A listing claims nothing and holds no handle, so its result crosses every boundary a value does. `poll`'s `outcome` is this `Ending` with the value under `` `ok ``, and `audit`'s is its `` `ok ``/`` `err `` half. A panic is data only here.

An entry leaves the registry when its worker becomes `` `consumed ``, or when a host's retention policy expires an unclaimed ready one. Retention never applies to a gather's worker, to a child of a live worker, or to a running or stopping worker. Nothing stops a worker but `cancel`, its own completion, its owner's end or the session's end.

A host may cap live workers. A *seat* is one place counted against the cap. It is reserved before the worker's thread is created, so births cannot overshoot. The count is running plus stopping plus reserved, so `cancel` does not free a seat until execution ends. A refused birth says that workers are still running or stopping, and points at `workers`. The `ral` program sets neither a cap nor a retention bound (§27.1 has each host's).

**Session end.** When the REPL quits or an agent session ends, every remaining session worker is cancelled, waited for briefly, within a bound, and torn down. The interactive shell first warns once, naming ids and titles; a batch run says nothing. No worker survives the process: use `detach` for a program that must.

### 11.6 No suspension

ral does not suspend: there is no job table and no `fg`, `bg`, `jobs` or `disown`, and a stopped program is resumed at once (§29.4). Work meant for the background is `spawn`, with `await` to wait and `cancel` to end it.

### 11.7 `watch` and `detach`

`watch` and `detach` are first-class builtins that a host may install. Where one is not, its name is checked and resolved like any unknown name; which hosts have which is §27.

`watch label block` (`∀α ν. String → {Returns[ν] α} → Returns Handle (Returns α)`) makes an ordinary worker, owned as a `spawn` there would be, whose output is streamed, not buffered:

```ral
let build = watch 'build' { cargo build }
await $build
```

Each line of standard output is prefixed `[build] `, and each line of standard error `[build:err] `. `label` obeys the rules of a title (§11.2). The handle takes every operation of §11.3, but its buffers stay empty, so `await` writes nothing.

The lines are written as follows.

- Watchers write whole labelled lines, and these lines may interleave.
- A line is written when its newline comes, and a partial last line when the worker ends.
- Each of a watched worker's two streams has one line in progress, which whatever writes that stream continues.
- A line longer than 64 KiB is written in pieces, each under the label and none splitting a UTF-8 character.

In a batch run these lines are the run's own output. So a line that finds no reader ends the worker with the reader-gone stop (§7.5), which `await` raises.

`detach description program args` (`String → String → [String] → Returns [pid: Int, desc: String]`) starts an operating-system process that the session deliberately stops owning:

```ral
let receipt = detach 'local docs server' python3 ['-m', 'http.server', '8000']
echo $receipt[pid]
```

**The call.** `detach` takes one list of arguments, all `String` (`detach 'nap' sleep [...$xs]`, not `...$xs`), and supports `$detach` and partial application. The description must be a non-empty single line, and the program name non-empty. `program` is resolved as `^$program` resolves one, past every binding and handler, `echo` included. `^detach` names an external program, not this builtin. `detach` itself cannot be handled; to stub it, bind its name: `let detach = { |desc program args| return [pid: $[0], desc: $desc] }`.

**The receipt.** The record is a receipt, not a handle: no handle operation applies, and a pid may be recycled. A successful return says that the process was launched, not that it lives.

The process's standard streams are the null device, it has no result and its status is unrecoverable. So it must write its own logs, and the caller must probe what it was to provide. It keeps for its whole life the working directory, environment and sandbox in force at birth: the filesystem, network and executable restrictions, which later grants cannot widen, and on Linux its envelope's namespaces. So there the receipt's `pid` names the envelope and not the program, the program's own `getpid()` is local to its namespace, and later grants cannot see it; it is reached only through what it serves. It leads a session of its own, so the terminal's signals miss it.

A grant may refuse the birth by leaving `` `detach `` out of `shell` (§12.6); the verb decides only that, and is no part of the sandbox. `detach` is Unix-only, with no budget (§27.1, §30.2).

## 12. Grants

`grant` temporarily narrows what its body, and the work the body starts, may do.

```ral
grant [
    allow: [
        read:  [`cwd ., `absolute /usr/share],
        write: [`cwd build],
        run:   [`name git, `name rg, `dir `system],
        shell: [`chdir],
    ],
    deny: [
        read: [`cwd .secrets],
        run:  [`name sh],
        net:  [`any],
    ],
] {
    git status
}
```

**A grant is a pair**: what it allows and what it denies, two tables over the same keys. Its *subjects* are the files (`read` and `write` together), the programs (`run`), `net`, `gpu`, `editor`, `shell` and `env`, the variables that ral was started with.

- `allow` is complete about each subject that it names and silent about the others. A grant leaves a subject that its `allow` does not name as it was, as if it had written `` `any `` there.
- `deny` only takes away, and what it takes away no allowance gives back, however specific and in whichever layer.
- An operation needs what it cannot do without: writing and running need reading. Allowing an operation allows what it needs, and denying one denies what needs it. So `allow: [write: …]` allows reading there too, `deny: [read: …]` also stops writing and running there, and `deny: [write: …]` stops writing alone.

The table gives the effect of some grants, each under no other grant. Under each, a program runs only if it is also readable (§12.3).

| Grant | Files | Programs | Network |
| --- | --- | --- | --- |
| ``[allow: [write: [`cwd .]], deny: [write: [`cwd tests]]]`` | the project is read and written, its tests only read; no other file, the floor apart (§12.4) | as before | as before |
| ``[allow: [read: [`cwd .]]]`` | the project is read, nothing written | as before | as before |
| ``[deny: [write: [`xdg-state .]]]`` | nothing is written there | as before | as before |
| ``[deny: [run: [`name rm]]]`` | as before | all but `rm` | as before |
| ``[allow: [run: [`name git]], deny: [net: [`any]]]`` | as before | `git` alone | none |

A side left out says nothing, and `grant []` changes nothing.

`` `any `` stands for every subject that its list can name: every file, program or verb, or the network or the GPU. It names no place. `env` alone does not write it (§12.6a).

- Under `read` or `write` it absorbs any places listed beside it. For files it allows what `` `absolute / `` does.
- Under `run`, a program named beside it is still named, and so is read (§12.3).
- `deny` takes `` `any `` for `net`, `gpu`, `editor` and `shell`. For `read`, `write` and `run` it refuses `` `any `` when the grant runs. To allow no file or no program, write `allow: [read: []]` or `allow: [run: []]`.

**Composition.** A nested grant only narrows: nothing restores what an outer grant or a session profile withheld.

```ral
grant [allow: [run: [`name git, `name rg]]] {
    grant [allow: [run: [`name git]]] {
        git status   # allowed
        rg foo       # denied
    }
}
```

Authority is a ceiling, extended once and then only restricted. A host that composes profiles may extend a base once (§27); within ral there is no extension.

An extension joins side by side: each list of the result is the union of the base's and the extension's. It differs from a grant in one way: a subject that its `allow` does not name gains nothing, so it never removes an allowance of a place. What it denies is removed, from a subject that the base leaves to `` `any `` too. So ``[allow: [read: [`cwd .]], deny: [net: [`any]]]`` extended by ``[allow: [write: [`cwd build]], deny: [read: [`cwd .env]]]`` reads the project and writes `build`, but neither reads nor writes `.env`, and still runs every program that it may read, offline. A program allowed by name, however, is looked for under the extended grant, and is passed over where the extension lets programs write it (§12.3).

Underneath, nesting is a meet and extension a union, each taken subject by subject, and both are commutative, associative and idempotent. Extending is not symmetric between two written grants only because the base reads its silence as `` `any `` and the extension as nothing. The order of nesting counts in three rules: what a nested grant reads includes what the grants around it let run (§12.3); whether a Unix socket is reached is settled from the outside in (§12.4); and a `` `gitdir `` that is found through a file is looked up only as far as the grants around it let ral read, so it may come to less than the meet, never to more (§12.2).

A `deny` refuses only what it names. A copy of a program, a program newly written to a folder that is both writable and runnable, or a script fed to an admitted interpreter is a different request, which that denial does not see. Neither a carrier (the interpreter that a script's `#!` names), the dynamic linker nor ral's own binary is excepted from a denial.

Every list in a grant denotes a set: an entry written twice, in one list or through spreads of two computed lists, adds nothing.

A grant has the type of its body and ends as it does, with the former authority back. Its fields are checked when the grant runs, after the static checks.

A refused program is an error of status 125, as in ``command "rg" denied by active grant: some layer's `allow: [run: …]` does not let it run``. A refused file operation says which access was refused, and names the list where a denial refused it.

Rules: §19.8, §20.7. How the grant is held, by ral and by each system, is §28.

### 12.1 Fields

A grant takes `allow` and `deny`, each optional, and each of these takes `read`, `write`, `run`, `net`, `gpu`, `editor`, `shell` and `env`, each optional, under the rule for written options (§10.1). `[]` is the empty grant.

| Key | What its list holds |
| --- | --- |
| `read`, `write` | places (§12.2) |
| `run` | targets (§12.3) |
| `net` | `` `any ``, and in `allow` MCP servers (§12.5) |
| `gpu` | `` `any `` alone |
| `editor`, `shell` | verbs (§12.6) |
| `env` | names of variables, plain strings (§12.6a) |

Every list in `allow` but `env` takes `` `any `` too.

The tags are types, not strings; only `env` lists strings. A bare string where a place or target belongs, a misspelled tag, a tag with the wrong payload and `net: true` are refused statically (T0010, T0020), with the tags on offer and the nearest one named if within two edits. A computed value whose shape the checker cannot see is checked when the grant runs, and so are the keys of a grant received as data.

### 12.2 Places

A *place* names one path. It is resolved when the grant is frozen, against the anchor its tag names:

| Place | Denotes |
| --- | --- |
| `` `absolute P `` | the absolute path `P` |
| `` `cwd S `` | `S` against the working directory |
| `` `home S `` | `S` against the effective home |
| `` `tempdir S `` | `S` against the environment's temporary directory (§10.3), or the platform's |
| `` `scratch S `` | `S` against the session's scratch directory, made by its host; an error where the host made none |
| `` `gitdir S `` | `S` against the current repository's real Git directory, which its linked worktrees share, or the working directory outside one |
| `` `xdg-config S ``, `` `xdg-data S ``, `` `xdg-cache S ``, `` `xdg-state S ``, `` `xdg-bin S `` | `S` against that XDG base |

```ral
grant [allow: [read: [`cwd src, `absolute /usr/share/doc]]] { ls src }
```

`S` is a relative subpath of components separated by `/` (and `\` on Windows). `.` is the anchor itself. `..` folds when the grant is read and may leave the anchor, as in `` `cwd ../sibling `` (the XDG escape check still judges the result). An empty `S`, a leading `/` or `\`, and a drive prefix `X:` are refused on every platform, so a profile fails alike everywhere.

A payload headed by `~` or `xdg:NAME` is refused under every tag, since a grant's payload is a string. The error names the place meant, `` `home x `` or `` `xdg-config x ``.

`` `absolute `` classifies `P` on the raw string, before any folding: live if absolute under the host's rules, dead if absolute only under the other platform's, refused if under neither. The exception is `/`, the filesystem root, which is live on every host: as an allowance it names everywhere, and as an exclusion it is refused.

| Raw `P` | POSIX | Windows |
| --- | --- | --- |
| `/x` | absolute | dead |
| `//server/share/x` (well-formed UNC) | absolute | absolute |
| `C:\x`, `C:/x`, `\\server\share\x` | dead | absolute |
| `\\?\C:\x`, `//?/C:/x`, `//?/UNC/server/share/x` (verbatim) | dead | absolute |
| `\x` (root-relative) | refused | refused: it names no drive |
| `\??\C:\x` (NT object-manager path) | refused | refused |
| `C:x` (drive-relative), anything relative | refused | refused |
| `\\` or `//` that opens no UNC or verbatim path: no server and share, or `.`, `..` or `?` for either | refused | refused |
| `\\.\pipe\x` (device namespace) | refused | refused |
| `/\x`, `/\srv\share`, `\/srv/share` (two mixed separators, outside a verbatim head) | refused | refused |

A *dead grant* names no path on this host, so one profile can hold entries for several hosts; it matches nothing, and in a deny list denies nothing.

**Freezing.** Places, anchors, `..`, environment-derived bases and symlink identities are frozen when the inline grant or profile is read. A later `cd`, or a later change to `HOME`, `TMPDIR`, XDG or the repository, does not retarget them.

ral refuses:

- an anchored place that freezes relative (a relative `HOME` or `TMPDIR`), an ordinary relative path and a bare string: write `` `cwd relative/path ``;
- an unset home that `` `home `` or an `xdg-*` tag needs;
- an XDG place that does not resolve beneath the effective home, and an XDG override that would escape the home;
- a `.git` pointer file or link that no Git directory claims, that a linked worktree's claims without lying in a repository's, or that claims the tree by a path through a link;
- a grant whose real path is not valid Unicode;
- in `deny`, a path that leads through a folder closed to the user (`chmod 000`): a link in it could not be seen, nor what it leads to denied. Deny the whole folder instead.

Where `.git` is a file or link naming the Git directory, `` `gitdir `` follows it only if that directory names the working tree back, since that entry lies inside the tree the grant confines. It must do so by a path that no link is on, as `git worktree` writes it: a link there could have been put by a program that may write a folder on the way. A relative path in the file or in such a record starts from where the directory holding it really lies. In a linked worktree the directory named is `X/worktrees/NAME`, and `` `gitdir `` is `X`, the repository's own Git directory, which holds the objects, refs, configuration and hooks: usually the main checkout's `.git`. `X` is found by where that directory lies, with no link beneath `X`, not by its `commondir` file, and must be a Git directory itself, holding `HEAD`, `objects` and `refs` and no `.git`. Inside another grant ral reads `.git` and what it names only as that grant allows, and where it may not, a `` `gitdir `` in `allow` allows nothing and one in `deny` is refused. From within the session's scratch directory, only a Git directory that itself lies there counts.

**What an allowance keeps.** A read, write or run allowance by path names the real path it was frozen to and is never re-resolved. A symlink put in its place afterwards redirects nothing, and grants nothing there. Later changes on disk fare as follows:

- creating a granted directory later, or `rm -rf dir && mkdir dir`, keeps working, since these are path grants, not inode pins;
- a symlink spelling retargeted later keeps showing its old target;
- replacing a granted directory, or an ancestor of it, with a symlink refuses every launch that shows it on Linux and Windows, naming it, and reaches nothing on macOS;
- macOS firmlinks keep working as twins of the real path.

**What an exclusion holds.** An exclusion holds two things:

- the object that its spelling reached when the grant was read (the link and its target, where it was a link), under every name it has or gets;
- the position that its spelling names, whatever is put there, and that name under any folder on the way that is renamed.

That is ral's own reading; the OS sandbox knows only positions (§28.2).

A second hard link is not necessarily held, a copy is a new object, and a stack received over a socket reacquires holds only at its recorded positions. An exclusion follows the object, not what is moved out of it: a file that a process allowed to write it renames or hard-links out of a denied folder is a new name, judged on its own. A link retargeted after the grant is still the denied link, and its new target is judged on its own.

**Led paths.** A path in a list, or a folder of a selector (§12.3), is *led* if reading it passed through a link that lies strictly inside a *rewritable* place, one that a program may rewrite. Names are compared as a denial compares them, and a folder left by `..` counts as passed. A grant with a led path is refused, since a confined program could change the link. Here the working folder holds `notes`, a link to `../outside`:

```ral
grant [allow: [write: [`cwd .], read: [`cwd notes]]] { ls }
```

```text
grant: field "allow": the grant reaches '/tmp/t/outside' through '/tmp/t/work/notes', which a confined program could change. Name the place itself: add `` allow: [read: [`absolute '/tmp/t/outside']] ``
```

The refusal names what the path passed, where it leads and the entry that would say so. With that entry added to the `read` list the grant runs, by the first exception below.

The rewritable places are those that the grant's `allow: [write: …]` reaches, its extension's included. A grant that leaves writing unrestricted, by `` `any `` or by writing `/`, adds none. They decide nothing that the grant allows or denies. More places are rewritable:

- in a grant inside others, which the grant of a spawned agent is too, those that the grants around it let be written, or let be written before one between them took that away;
- where a host knows that an earlier run may have written the folder that a session starts in, as exarch does, that folder, in every grant of the session and of the agents that it spawns, wherever the shell stands; and for a spawned agent's profile also the folder that the agent starts in.

A host counts more:

- each `--restrict` file of exarch counts what the grants that it restricts let be written;
- of grants that a host holds side by side (`--capabilities`, `--restrict`), one whose `allow` names neither `read` nor `write`, or writes `` `any ``, counts what the others let be written; one that writes `/` does not.

Two more rules decide what is led. The first file that the `PATH` finds for a denied name counts as a path in a list; a later one that is led is denied and refuses nothing. A denied `` `gitdir `` place is also led if, in some folder from the working one up to the repository's that does not hold the place, the name `.git`, whatever is there and even if nothing is, or what a link at that name passed, lies strictly inside a rewritable place.

A led path does not refuse the grant in two cases:

1. Something not led says the same: what is left of the grant once every led path is taken out still says the same of the same place in the same list. A place under `read` or `write`, or a folder under `run`, speaks for what lies beneath it; an entry for one program speaks only for that program; `` `any `` under `run` speaks for no folder, since what is said to run is read too. A denied name is not a path, so it is left, and still vetoes the program of that name.
2. The path is listed under `allow: [read: …]` or under either `run` list, and leads to where the grant's own programs may write, the grants around it allowing: they could put a copy there anyway. Where nothing bounds their writing, that is every rewritable place.

The working folder is where the shell stands, not a path that is read again: a link by which `cd` or `within [dir: …]` came there leads nothing, and `` `cwd . `` grants the folder that `cwd` prints.

So moving a link in a rewritable place allows nothing outside those places; it may only add to what a denied name denies. An allowance by `` `gitdir `` names the repository that is found when the grant is read. To keep the outer of two nested repositories safe, deny it by its path.

### 12.3 `run`

`allow: [run: …]` and `deny: [run: …]` list *targets*. A target is:

- `` `name N ``: the program of the bare name `N`, as below;
- `` `bundled ``: every tool that the running ral bundles (§6.5), and nothing else: no file of a tool's name, and not ral's own binary;
- a place (§12.2): the one executable there, frozen to its real path. A place that is a directory is refused, with a hint to use `dir`;
- `` `dir D ``: every executable beneath each directory that `D` names, recursively, frozen to its real path. Directory scope is written, never inferred: `` `cwd tools/build `` names one file, `` `dir `cwd tools `` everything beneath `tools`.

`D` is a place or a *selector*, a set of directories that the environment chooses, not a path the author wrote. A selector is valid only as the payload of `dir`:

- `` `path ``: every absolute directory in the `PATH` in force when the grant is read, a `within [env: …]` around it included; there must be one;
- `` `system ``: every folder into which a distribution installs, `/bin`, `/sbin` and `/usr/{bin,sbin,lib,lib32,lib64,libx32,libexec,share,games}`, never `/usr/local` and without Homebrew; on macOS also the Command Line Tools and Xcode; on Windows `System32`, PowerShell's folder in it and the `usr\bin` of Git. Denied, it takes the dynamic loader with it on Linux, so no dynamically linked program runs;
- a package manager, such as `` `rustup ``, `` `cargo ``, `` `go ``, `` `pyenv ``, `` `homebrew `` or `` `scoop `` (below); the checker's refusal of an unknown selector lists every name.

```ral
grant [allow: [run: [`dir `system, `dir `cwd tools]], deny: [run: [`name curl]]] {
    git --version
    curl --version   # denied
}
```

Bare strings are not targets. Authority does not depend on arguments: an allowed program is admitted with any arguments, and a denied one is refused with any. There is no policy on a first argument or subcommand.

Every rule judges the file that will run, symlinks followed. A tool that ral bundles (§6.5) is the exception, being no file in a directory: a grant admits or refuses it by `` `name ``, `` `bundled `` or `` `any ``, never by a place.

A link inside a granted directory to a file outside it admits nothing: the grant covers the files beneath the directory, not the names in it. Where a distribution links `/usr/bin` entries to another folder, as Ubuntu's `coreutils-from-uutils` links into `/usr/lib/cargo/bin`, grant the folder that the links reach.

**Names.** `` `name N `` means the bundled tool of that name and files that the `PATH` in force where the grant is read finds for `N`, searching only its absolute entries. An allowed name means the first file found that neither lies in a rewritable place, those of the grants around it included, nor was reached by way of there (§12.2). A denied name means every file found, wherever it lies and whatever link led to it. `N` must be bare: a path-shaped one is refused with a hint to use a place. Shape is judged by Windows rules on every host, so `a\b` and `C:x` are refused alike everywhere.

A `` `name `` in a grant is resolved once, so a `PATH` scoped inside the body does not change what it means, and `` `name git `` admits `/usr/bin/git` called by path, being the same file. A bare name that is called is looked up in the `PATH` in force where it runs.

The program launched is the program judged, with one exception: it is started by its real path, and a file put at that path between the judgment and the start runs unjudged.

A deny of a name also vetoes it wherever it lies. ral's own check refuses a program whose file bears the name, and a program called by a link that bears it. So `` deny: [run: [`name bash]] `` refuses `/opt/bin/bash`, a link to it of any name, and a link `bash` to another program. A folder of that name on the way, or a link in the middle of a chain, says nothing. How far the kernel holds the veto against what a child starts itself is §29.3.

A denial holds every spelling that some filesystem takes for its name, in any case or Unicode form, or with dots or blanks at its end, so it refuses `BASH` too; an allowance holds its name only as stored. An excluded program is the object that its spelling reached when the grant was read: a hard link to it is the same program, and a copy is another.

A deny of `` `bundled `` is no veto on names: `` deny: [run: [`bundled]] `` refuses the `ls` that ral bundles, but not `/bin/ls`, nor the `ls` that an admitted `sh` starts, where the grant allows that file.

**Calls.** There is no specificity: a target is permitted when some allowance covers it and no exclusion does, and the refusal names an exclusion that applies. For a call:

- The call is judged before anything about its program is looked at. So a path that names nothing, a directory or a link loop fails with status 127 or 126 only where the grant admits running that path, and is refused elsewhere as a program there would be.
- A bundled tool that is refused is refused: no file on `PATH` stands in for it, and `/bin/ls` is asked for by its path.
- Any other bare name runs the first `PATH` candidate that is a program and that the grant admits, passing over refused ones. If every candidate fails, the first that was refused, lacked execute permission or could not be searched says why; otherwise the status is 127.

**Running reads.** What a grant lets run by a place, `dir` or `name` may be read. So a layer reads its own `read` and `write` places, and what its `allow: [run: …]` and those of the grants around it together admit by such an entry. A grant that names files alone therefore does not hide the tools that an enclosing grant runs; to hide them, deny reading them. A nested grant never makes anything readable by naming it in `run`, and a layer held side by side with another (§21.5) reads nothing by the other's `run`: where one profile restricts programs alone and another files alone, a program runs only if the second reads it.

A `deny: [run: …]` takes away running there, not reading.

A program that runs only because `run` is `` `any `` must still be readable: `'/opt/x/foo' may run, but it is not readable under the active grant`.

On Linux and macOS, the interpreter that a script's `#!` names must itself be readable and, where `run` is restricted, admitted to run. A script of the system's is excepted, i.e. one where the user who runs ral can change neither the script, nor its interpreter, nor any folder or link on the way to either. Such a script starts though neither a list nor the floor (§12.4) admits its interpreter, but a denial of the interpreter still holds (§12). On Linux a file or folder counts as changeable if it belongs to the user, or if its group or others may write it, unless it is mounted read-only. A link counts as changeable if it belongs to the user.

**ral's own binary** is an ordinary file: ral runs exactly where a grant admits it, by path, directory or name, in ral's own check and, on Linux and macOS, in the kernel's.

- Under an allow-list that omits it, `ral -c` and a ral script with `#!` are refused, and on Linux and macOS so is `sh -c 'ral …'`.
- A grant that admits the folder holding ral admits ral (exarch's `reasonable` profile admits `~/.cargo/bin/`). A nested ral there is bound by the kernel alone, so bundled-tool rules and verbs do not bind it.
- A bundled tool runs inside the confined child and reads ral's image. So a `deny: [read: …]` over ral's binary refuses every bundled tool, on every platform, while a `deny: [run: …]` of ral leaves bundled tools alone.

**Package managers.** A package manager's selector is a set of *locations*, the directories it installs programs into and those its shims dispatch into. Each location has an ordered list of *overrides*, each a host environment variable with an optional subpath (`$CARGO_HOME/bin`), and *defaults* anchored at an absolute path, the home or an XDG base. A location expands in two steps:

1. *Choose.* The first override with a usable value (non-empty and absolute under the host's rules) chooses, and is all the location has. An empty or relative value is skipped, as `path` skips a relative entry. Where no override is usable, every default is chosen. For a variable holding a path list (`GOPATH`) the override is its first non-empty entry.
2. *Keep what exists.* An allowance keeps only the directories that exist when the grant is frozen; an exclusion holds also one that may yet be made. An override that chose a missing directory yields nothing and does not fall back: the environment said where the manager is, so a default it disowned is not granted.

A selector is the union of its locations, and an absent manager allows nothing, never an error. Overrides come from the environment in force when the grant is read, as `path` reads `PATH`, never from a tool's configuration files; a user who relies on such a file names the directory with `` `dir `absolute ``. A home default with no home is absent, and a default rooted on the other platform is skipped. A location is read by running, so ral's table names the narrowest subtree that holds what runs, away from the manager's credentials. The exception is `` `dotnet ``: under `~/.dotnet`, `corefx` holds private keys, so deny reading it. ral does not look inside a location, and takes the value of an override as it stands.

Every kept directory, default or override, and every `` `path `` entry, is judged on the position that its links lead to, before it becomes an allowance or exclusion. The following are freeze errors:

- a filesystem root (a drive or share root on Windows), the home or an ancestor of the home, since running reads would make the selector a read of everything;
- a directory that `` `absolute `` would refuse, or one that is not valid Unicode.

An override error names the variable and asks whether it is set correctly. A default error names the selector, the default spelling and, if that differs, where it leads, and points at the default directory or link and its HOME or XDG base. The test follows links and judges the directory, not its base, so `GOPATH=~`, which chooses `~/bin`, is accepted, and an ordinary tool directory outside `HOME` is valid. This is not the XDG home rule of §12.2.

### 12.4 `read` and `write`

`allow: [read: …]` permits reads beneath the listed places. `allow: [write: …]` permits writes beneath them, and reads as well. `deny` takes away as §12 says. `name`, `bundled`, `dir` and selectors are refused here (T0020).

```ral
grant [
    allow: [read: [`cwd ., `xdg-data .], write: [`cwd build, `tempdir .]],
    deny:  [read: [`cwd .secrets], write: [`cwd build/keep]],
] {
    echo made > build/out
}
```

The two keys are one subject: where `allow` names either, the files are what the two list. So `allow: [read: […]]` writes nothing, `allow: [write: []]` says no more than `allow: [read: []]`, and ``allow: [read: [`any]]`` reads everything and writes nothing. `allow: [read: []]` keeps only the floor and what this grant and those around it let run.

The *floor* is the platform's fixed set of read-only system paths that any program needs to start (§29 to §32), and the system-wide package prefixes that the selectors `` `homebrew ``, `` `macports ``, `` `nix `` and `` `pkgsrc `` name, wherever they exist. Every restriction of the files admits it, whether or not the grant names it, and the in-process check and the sandbox agree on it. It admits reads alone, never writes and never execution. No nested grant narrows it; only a `deny: [read: …]` removes a floor path.

A floor path that holds the home, or lies inside it, is left out without error, for what is there may be the person's, readable only where a grant says; so is a package prefix that is a filesystem root. A home of `/`, which holds every path, leaves out only the package prefixes.

A floor directory may be chosen by the environment: a package prefix, or on Windows `%SystemRoot%`, `%ProgramFiles%`, `%ProgramFiles(x86)%` or `%ProgramData%`. If `` `absolute `` would refuse such a directory, or its walk fails, ral does not start; it names the variable and says what to change.

At each use ral resolves the accessed path anew, symlinks included, before it tests whether the path lies under a place. The discard device (`/dev/null`; `\\.\NUL`), named without `..`, is always permitted. Windows adds path rules (§32.1).

**A deny also pins.** Take a path that is denied, for reading or for writing alone. Every directory above it that lies within a written place, that place included, is pinned: no confined program can rename or remove it, since it could otherwise carry the denied object to a name that no later grant denies.

This holds on every platform but a guest, where no such grant holds a program (§28). A grant that writes a repository and denies writing `.git/config` refuses `mv .git .git.bak`, `rmdir .git` and moving the repository. ral's own `mv`, `rm` and `rmdir` run as confined programs and are held alike. Windows holds more (§32.2).

A `deny` may name a path that does not exist yet. What each system does with it is §29.2, where Linux leaves a gap, §31 and §32.2.

**Sockets.** A sandboxed program reaches a Unix socket bound outside its sandbox only where it may write. It reaches none at all where some grant, with those around it, leaves writing everywhere, whatever it denies there, and yet restricts the programs, the network or the GPU: such a grant names no place whose sockets it could mean. So:

- ``deny: [write: [`cwd tests]]`` alone keeps every socket but those in `tests`;
- ``deny: [gpu: [`any]]`` keeps none;
- ``allow: [write: [`cwd .]], deny: [net: [`any]]`` keeps those in the project.

Neither a nested grant nor a denial ever opens a socket. An extension that lets `/` be written, added to a base that restricts the programs, the network or the GPU, shuts them all. Which systems hold this is §29.3 and §31.

On Linux, under grants that restrict (§28.1), ral opens no process's memory, to read or to write: procfs's `mem` is refused by whatever path or link it is reached, because ral's own memory holds what confines a command. In a guest the kernel refuses it, whatever the grants say (§30.1).

### 12.5 `net` and `gpu`

`gpu` has no parts, so its one word is `` `any ``. `net` takes `` `any `` too, and in `allow` alone single MCP servers:

```ral
grant [deny: [net: [`any], gpu: [`any]]] { echo 'offline' }
```

``deny: [net: [`any]]`` removes network access from programs through the OS sandbox, and ``deny: [gpu: [`any]]`` likewise keeps the GPU from them. In either case the grant is said to *withhold* it.

`allow: [net: []]` withholds too, but an extension that allows the network lifts it, which no extension does to a `deny`. A nested grant lifts neither.

``allow: [net: [`mcp 'https://…']]`` allows one MCP server and withholds the rest of the network: programs see none, for the call is the host's to make, on the shell's verdict. The address is compared as text. `` `any `` holds every server, and ``deny: [net: [`any]]`` withholds them all. In `deny`, `` `mcp `` is an unknown tag, refused when the grant runs, since a program would reach the server all the same.

ral has no network primitive of its own, so there is no separate check, except that a guest's `apt install` is refused before it launches anything (§30.3), and that a host asks the shell before it calls an MCP server. If the host cannot withhold the network, ral refuses the confined launch rather than run it online. What withholding the GPU removes on each system, and where it cannot be enforced, is §29 to §32.

### 12.6 `editor` and `shell`

`editor` and `shell` list verbs, each a tag, such as ``editor: [`read, `write, `tui]`` and ``shell: [`chdir, `detach]``.

| Verb | Permits |
| --- | --- |
| `editor` `` `read `` | read the history and a plugin's state |
| `editor` `` `write `` | write a plugin's state and the clipboard |
| `editor` `` `tui `` | suspend the editor for an interactive program |
| `shell` `` `chdir `` | change the working directory with `cd`, whose target the files must also admit for reading; `within [dir: …]` is judged by the files alone |
| `shell` `` `detach `` | create a process the session stops owning (§11.7) |

A verb is permitted only where every layer allows it and none denies it. A list in `allow` that names every verb is neutral, as `` [`any] `` is. An empty one withholds every verb. An unknown verb is refused (T0020), listing those on offer. An extension can add to `allow` a verb that the base's list lacks, but it cannot restore one that the base denies.

So a layer whose `allow: [shell: …]` omits `` `detach `` denies the birth anywhere in the stack. This is the safe direction, since detach is the authority that outlives the session; what the survivor keeps is §11.7.

An `_ed-*` builtin needs the verb of every operation it performs, checked before its first effect; `_ed-state` needs both `` `read `` and `` `write ``, and `_ed-parse` and `_ed-hyperlink` need none. A plugin hook that is given the line (on a key, `buffer-change` or `complete`) is installed only in a session with both (§25.3).

### 12.6a `env`

`env` lists variables by name, as in `allow: [env: [GITHUB_TOKEN]]`. It judges the variables that ral was started with: one that the grants do not give is absent from `env`, from a program's environment and from what a host may ask of the shell. A grant that leaves `env` out of `allow` gives what was given before it. What a script sets with `within [env: …]` is passed on, so a grant does not take back a value that the script already holds. On Windows a name is the same whatever its case. Reading `!{env}[NAME]`, the name written out, for a variable that is set outside and not given says so, never the value. Nothing is asked and refused, so nothing goes to the trail.

Every grant gives the *common set*, whose variables say where something is, who works or how to show text. A `deny` of one is refused when the grant runs.

- `HOME`, `USER`, `LOGNAME`, `USERNAME`, `SHELL`, `PATH`, `PWD`, `OLDPWD`, `_`, `TERM`, `TERMINFO`, `TERMINFO_DIRS`, `COLORTERM`, `TERM_PROGRAM`, `TERM_PROGRAM_VERSION`, `TMUX`, `TMUX_PANE`, `STY`, `NO_COLOR`, `LANG`, `LANGUAGE`, `LOCALE_ARCHIVE`, `TZ`, `TMPDIR`, `TMP`, `TEMP`;
- `LC_ALL`, `LC_COLLATE`, `LC_CTYPE`, `LC_MESSAGES`, `LC_MONETARY`, `LC_NUMERIC`, `LC_TIME`, `LC_PAPER`, `LC_NAME`, `LC_ADDRESS`, `LC_TELEPHONE`, `LC_MEASUREMENT`, `LC_IDENTIFICATION`;
- `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`, `XDG_BIN_HOME`, `XDG_RUNTIME_DIR`, `XDG_CONFIG_DIRS`, `XDG_DATA_DIRS`;
- `SSL_CERT_FILE`, `SSL_CERT_DIR`, `NIX_SSL_CERT_FILE`, `CURL_CA_BUNDLE`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS`, `GIT_SSL_CAINFO`, `NO_PROXY`, `no_proxy`;
- `SSH_AUTH_SOCK`, `DISPLAY`, `XAUTHORITY`, `WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`, whose sockets are reached only as far as §12.4 says;
- `VIRTUAL_ENV`, `CONDA_PREFIX`, `PKG_CONFIG_PATH`, `PYTHONPATH`, `NODE_PATH`, `CLASSPATH`, `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME`, `GIT_COMMITTER_EMAIL`, `DEVELOPER_DIR`, `SDKROOT`, `EDITOR`, `VISUAL`;
- Windows' own: `SystemRoot`, `SystemDrive`, `windir`, `ComSpec`, `PATHEXT`, `USERPROFILE`, `HOMEDRIVE`, `HOMEPATH`, `APPDATA`, `LOCALAPPDATA`, `PROGRAMDATA`, `ALLUSERSPROFILE`, `PUBLIC`, `ProgramFiles`, `ProgramFiles(x86)`, `ProgramW6432`, `CommonProgramFiles`, `CommonProgramFiles(x86)`, `CommonProgramW6432`, `COMPUTERNAME`, `USERDOMAIN`, `NUMBER_OF_PROCESSORS`, `PROCESSOR_ARCHITECTURE`, `PROCESSOR_ARCHITEW6432`, `PROCESSOR_IDENTIFIER`, `PROCESSOR_LEVEL`, `PROCESSOR_REVISION`, `OS`, `PSModulePath`, and on Windows the names that begin with `=`;
- every variable by which a selector finds a folder (§12.3), such as `CARGO_HOME` or `JAVA_HOME`.

While a grant restricts, the loader variables are still removed (§28.1).

### 12.7 Inheritance

A spawned worker receives a snapshot of the whole dynamic context, the active grant stack included, and never observes a later widening in its creator. It may narrow its own, without effect on its creator. A pipeline stage runs under the same context. A launched program receives the OS-sandbox projection of the effective files, `net`, `gpu` and, where supported, `run` at the moment of launch (§28.1), and the variables that `env` gives (§12.6a).

## 13. The trail

`audit { body }` runs `body` with a fresh trail and returns a **report** of how it ended and what it did.

```ral
let report = audit {
    echo 'checking'
    return 3
}

case $report[outcome] [
    `ok:  { |n| echo "ok: $n" },
    `err: { |error| echo $error[message] },
]
```

The report has two fields:

```text
[outcome: [`ok: A | `err: Error], trail: [Observation]]
```

`` `ok `` carries the body's value and `` `err `` exactly the record that `try` hands its handler (§7.1). `poll` has two more arms, for the endings that `audit` lets pass. Hints and advice are for a person and never enter the data. An error of the body is thus data, and `audit` itself succeeds. An `exit` or a stop passes on with no report, and what was observed stays in the trail outside.

Auditing is observational. Captured output is teed into the trail while the same bytes go on to their usual destinations; `audit` neither moves bytes nor turns a value into pipe traffic. A command whose output its destination does not take, as on a full disk, fails, audited or not. Stages that run as processes are carried back and merged into the surrounding trail, so crossing a process boundary does not make a stage disappear.

A nested `audit` returns its own report and its observations also merge into the enclosing trail.

Two prelude functions read a report without a `case`: `commands $report` is the `` `command `` payloads of `$report[trail]`, in order, and `succeeded $report` is `true` exactly when `outcome` is `` `ok ``.

```ral
let r = audit { grep -c ERROR app.log }
if !{succeeded $r} {
    echo !{bytes-to-string !{commands $r}[0][stdout]}
} else {
    echo 'search failed'
}
```

Rules: §19.8, §20.7.

### 13.1 Order

`trail` is the flat list of every observation that the body's dynamic extent produced; no observation has children. One thread's observations appear in **settlement order**: each is appended when the fact it records becomes true, not when the construct that produced it began. So a program's observation lands after any made within its extent, and a redirect's `write` when the write settles.

The stages of a pipeline follow one another in written order when it ends, and a `gather`'s workers follow its own entries at its end, in birth order, each in its own order. `start` and `end` say what ran at the same time, and nesting is read from them by containment: one interval contains another exactly when the first's extent contained the second's.

The observations of a gather's workers join the trail that is open where the gather ends, by return or halt, whatever became of their results (a `first-success`'s losers are reported too). A worker's own workers hand theirs to it. Three things follow:

- an `audit` *inside* a gather sees only its own thread, and the workers' observations go to the trail outside: to audit workers, put the gather inside the `audit`;
- a session worker's work enters no trail, even if awaited inside an `audit`, since it may outlive every one of them; its birth is recorded where it was spawned;
- nor does any trail receive the observations of a worker that is still running when the gather's grace for a cancelled worker has passed.

### 13.2 Observations

Every observation has this shape:

| Field | Type | Meaning |
| --- | --- | --- |
| `site` | `[script: String, line: Int, col: Int]` | total one-based source position; a run's root starts at 1:1 |
| `start`, `end` | `Int` | microseconds since the Unix epoch |
| `dir` | `String` | the working directory when the effect began, against which a relative `argv` or `path` is read |
| `principal` | `` [`some: String \| `none: Unit] `` | the shell's principal then; `` `none `` where nothing named one |
| `what` | a variant | the kind of fact and its fields |

There is no `kind` field: the tag of `what` is the kind, so a reader uses `case` and the checker decides exhaustiveness (§8.3):

```text
[ `command: [argv: [String], status: Int, origin: [`external: Unit | `detached: Unit],
             stdout: Bytes, stdout-total: Int, stderr: Bytes, stderr-total: Int,
             error: [`some: String | `none: Unit]]
| `write:   [path: String, mode: [`write: Unit | `append: Unit | `stream: Unit],
             outcome: [`committed: Unit | `aborted: Unit | `failed: Unit],
             new-bytes: [`some: Bytes | `none: Unit], old-bytes: [`some: Bytes | `none: Unit]]
| `read:    [path: String]
| `grep:    [scope: String, pattern: String]
| `check:   [resource: [`exec: Unit | `fs: Unit | `shell: Unit | `editor: Unit | `net: Unit | `deputy: Unit],
             decision: [`denied: Unit | `flagged: Unit], fields: Map String]
| `worker:  [id: Int, title: String]
| `act:     [verb: String, subject: [`some: String | `none: Unit], payload: String, refused: Bool] ]
```

An optional field is a variant, never a missing key, so "there was no before-image" is stated by `` `none ``. `grep` and `act` are raised by host code (exarch's `grep-files` and its committed acts), not by ral itself.

**`command`** records one external or bundled program launched by ral, or a `detach` birth. It does not record every process image or system call: `^env /bin/echo hello` records `env`, not `/bin/echo`, and `rg --hostname-bin helper …` records `rg`, not its helper. The outer program's status and captured streams are observed, including the bytes of descendants that reach them. Descendants' names, configuration reads, private output and statuses need not appear.

| Field | Meaning |
| --- | --- |
| `argv` | the shown name, then its evaluated arguments as strings |
| `status` | 0 where it returned, otherwise the error's exit code (0 to 255) |
| `origin` | `` `external `` or `` `detached ``, how it was launched |
| `stdout`, `stderr` | the retained prefix of each stream, at most 1 MiB, with no marker inserted |
| `stdout-total`, `stderr-total` | bytes that left on that stream: a stream is complete exactly when its total is at most 1 MiB |
| `error` | why it failed or stopped, in ral's own words and not a copy of `stderr`; `` `none `` if it did neither |

A command's returned value is not recorded. A total is 0, and the byte fields are empty:

- where a redirect of the call's own takes the bytes;
- where bytes are not captured: a `detach` birth, a directly spawned pipeline stage, or a host that captures none (§27.1).

These are retention limits, not I/O limits: every byte still streams to its destination, and capture and worker buffers keep their own 16 MiB limit. When an atomic `>` fails to commit after the program itself exited cleanly, the observation reports the failed commit, unless it is left to a pipeline (§9.6): `status` is nonzero, and `error` names it.

**`write`** records a `>`, `>>` or `>~` redirect of either stream settling, or a host's file edit (exarch's `edit-hash`). One to the discard device, named without `..`, is not recorded. `path` is the evaluated target, unresolved.

`new-bytes` and `old-bytes` are the target's whole content after and before (empty for a new file). Each is `` `none `` when the content cannot be read whole, being past 64 KiB, not a regular file or unreadable under the live grant. A write that did not land has neither.

A write is observed when its body settles, or as `failed` where the target never opened. A streaming write (`>>`, `>~`, `2>`) is `committed` whatever the body did; only an atomic `>` can be `aborted`. One that is left to a pipeline (§9.6) is observed when the pipeline has ended, after the rows of its stages. Its `old-bytes` are what the file held when the `>` opened it. Its `site` and `principal` are those of its opening. If it then fails to land, the `write` says so, the error is placed at that site, and the command's `status` stays its own.

**`read`** is a `< file` redirect opening. **`worker`** is a session worker's birth; a gather's worker is not announced, and this includes a batch script's. **`act`** is an act that a host committed: its verb, what it acted on where it names one, the rendered argument, and whether the host refused it.

**What adds nothing.**

- A builtin application is not an observation: the language's own values, builtins, prelude functions and bindings have no effect of their own. A builtin that reaches the world does so through an operation that is already watched (a redirect, an atomic write, a worker's birth, a capability check), so a file edit appears once.
- Making a temporary file or directory is not recorded.
- User functions, the collection builtins and every form but `audit` are transparent: what happens inside them lands in the trail that is open around them, with no wrapper entry.
- An `audit` adds no entry of its own to the trail outside.
- `try` adds no observation and no byte retention; inside an enclosing `audit`, byte capture stays on.

### 13.3 Capability decisions

Whether a decision is recorded depends on the decision, not the grant. Whenever a trail is open (`audit` or `--audit`, §21.4), every **denial** by ral of `exec`, `fs`, `shell`, `editor` or `net` (a call to an MCP server) is recorded as a `` `check ``. No allowed check is ever recorded, since the command, read or write that it let through already attests it. There is nothing to ask for or switch off, so no grant can hide a denial from a trail that its caller opened.

A check is a leaf, with equal `start` and `end`, no arguments and no I/O. A denial is never encoded as a status and writes no `stderr` bytes. An `exec` check identifies the command by the name shown, never by the program it resolves to or by its arguments. A file check identifies the operation and the path as requested, so a refusal discloses no link's target. A denied `exec` also reaches the host's surface sink (§27), trail or no trail; other denials reach the trail alone, although a command that an `fs` denial refused still appears as a failed `` `command ``.

A grant also records an advisory **deputy** finding, `` resource: `deputy, decision: `flagged ``. The finding is made when a layer that joins the grant stack leaves a folder both writable and runnable, since the body could replace or create a program there. There is one finding for each such folder, and for each writable island under a runnable folder, which `fields[prefix]` names; a folder wholly excluded on either side yields none. A finding reports this confused-deputy shape and denies nothing. A stack whose writing is left at `` `any ``, or whose programs are unrestricted, yields none. Findings are recorded only into an open trail; a profile's are seen by pushing it as a session layer under one, for example `ral --audit --capabilities p.ral -c 'return ()'`, where `p.ral` is ``return [allow: [write: [`cwd .], run: [`dir `cwd .]]]``.

## 14. Programs and modules

A program comes from a file, command-line text, standard input or an interactive session (§21.1). A script and every module it names with `use` are read, parsed and typechecked before the script starts, as one *unit* each (§3.1).

### 14.1 Arguments and identity

`args` (`Returns [String]`) is the list of strings after a script path or a `-c` program:

```ral
let [environment, region] = args    # ral deploy.ral staging eu-west
```

It does not include the ral executable, the script path or the `-c` text, and is empty in the interactive shell and for a program read from standard input. Arguments are text: one that is not UTF-8 is refused (§21.1) rather than altered.

`$SCRIPT` names the file containing the reference. It is lexical: in a loaded module it names that module, not the file that loaded it, and ral fixes its value while compiling the file, so a later call from another file cannot change it. On Windows its path is `/`-separated. Using it in the interactive shell, `-c`, standard input, preloaded sources or other synthetic source is a compile-time error (E0002), and so is binding the name (E0003).

### 14.2 `use`

`use` takes one written path, a constant word or a quoted string without interpolation, and returns a record of the file's public bindings. The file is read and linked when the importer is checked, before any of its commands run. A computed path is refused (E0001).

```ral
# lib/math.ral
let _sum = { |xs| fold { |s x| return $[$s + $x] } $[0] $xs }
let mean = { |xs| return $[!{_sum $xs} / !{length $xs}] }
```

```ral
let math = use 'lib/math.ral'
echo !{$math[mean] $[[1, 2, 3]]}
```

A module is checked against the host's names and the prelude, and runs under them. It sees neither session bindings, rc helpers nor the importer's `let`s; shared helpers belong in another module. Its bindings do not leak into the caller, and names beginning with `_` are private and left out of the record. The module's final expression runs, but `use` returns the public bindings, not that value.

`use` is not a checked boundary (§9.4). Each export has its checked scheme, so a missing export and an incompatible use of one are static errors. The result is a closed record with one field per public binding (a computed field name has no type to give). `let m = use '…'` generalises as usual: an exported polymorphic function can be used at different types.

A module cannot export an undecided shape (§18.7). The refusal (T0082) names the definition and the boundary call that left the shape undecided, or says the shape was made at the module's top level. Use the decoded value at its intended type inside the module, or export text and decode where it is used. Private bindings need not have decided shapes.

**The path.** A bare `~` or `xdg:` head expands as in any word, and a quoted one is text. An absolute path is used as written; a relative one is read against the containing file's directory, or against the session's directory at check time where there is no file. There is no search list and no implicit extension: name a shared library in full, such as `use xdg:config/ral/lib/json.ral`.

Resolution uses the session's environment, directory and filesystem grant at check time. A surrounding `within` or `grant`, or an earlier `cd` in the same unit, cannot change which file is read or authorise the read.

The module's body still runs in the caller's dynamic context, with its environment, handlers, directory and grants: a `cd` in it moves the importer, and a lexical `grant` governs what it does when it runs.

An error in the module's body is a runtime error, which `try` around `use` catches. A refusal to load is a compile failure, which `try` cannot catch and which refuses before any phrase of the unit runs. These refuse the load:

- a file that is missing or unreadable, that is not regular (a pipe may never end) or is larger than 64 MiB, or whose read is denied (U0001);
- a module that does not parse or typecheck (U0002);
- a cycle (U0003);
- a chain that is too deep (U0004);
- a path that is not UTF-8;
- an undecided export.

Read authority is checked before the module is read, and a denied read names only the path. A module's compile errors are reported against its own text, with the importer's `use` marking the load. A check-time filesystem refusal stays in the dispatch's audit trail, stamped at that `use`, even when compilation fails (§21.4).

Rules: §19.10, §20.9.

### 14.3 Freshness and cycles

ral has no module cache: each check reads and compiles its modules afresh, so separate interactive submissions see intervening edits. Within one check a file is read once, however many `use`s name it, and all are linked before the script starts. A unit therefore cannot write a module and then load the new file with `use`.

Each evaluation of `use` runs the already checked module again. A `use` inside a function is linked when the function's unit is checked, not at each call, but the module body runs on every call; bind the returned record once if that is unwanted.

Nested relative imports use the innermost file's directory. The check carries the load chain and refuses a file already in it. A chain holds at most 23 files, a script among them but not a `-c` text.

### 14.4 What a session keeps

A batch run owns one fresh shell and ends with the process. The interactive shell and an embedding host submit many runs to one session, which keeps between them the bindings and their types, the working directory and any other state that the runs changed. Changes made before a later command fails persist too:

```ral
let ready = true
failing-command
```

A later run can still read `$ready`; the statements after the failure never ran.

An interactive session starts from its startup files (§23.1), and its rc's `let`s join it (§24.2).

## 15. Standard environment

A program starts with two layers of public names: **core builtins**, implemented by the runtime (values, shell state, structured queries, codecs, workers), and the **prelude**, an ordinary ral module built from them and loaded before user code. A host may add a third (§27). Types below are as `explain` prints them (§4.2). The interactive shell also binds `TERMINAL` (§23.2).

### 15.1 Finding out

The running shell is the authority on the names it provides:

```ral
help
explain map
explain from-json
```

`help` prints sorted `Language:`, `Builtins:` and `Prelude:` sections, and `Library:` where a host documents a sourced library. `Language:` covers every reserved form and Boolean literal. `help` catalogues documented standard and host entries. It does not list handlers, plugin bindings or programs on `PATH`, which are dynamic.

`explain name` prints the name, its source, its documentation and, where they exist, its `usage`, `type`, `path` and `shadows`. It knows forms and literals, builtins, prelude entries, host libraries, session bindings, handlers and external programs. A form is one line, but `grant` and `within` have a page.

The source is `language syntax`, `session`, `prelude`, `handler`, `builtin`, `bundled`, or the file a call would run. Where the active grant refuses that file, the source reads `denied by grant` and `path` names the refused candidate. Every other place that holds the name is under `shadows`.

With no exact entry, `explain` searches documented names, ignoring case, by regular expression, or by substring if the query is not a valid one. A query that finds nothing leaves status zero. `explain` alone is a type error.

Names beginning with `_` are interfaces for the prelude and plugins. `help` hides them; programs should not use them.

### 15.2 Reading the shell

| Name | Type | Value |
| --- | --- | --- |
| `env` | `∀α:nonunit. Returns α` | the environment, checked against its use as a record or a map; values are text |
| `cwd` | `Returns String` | the logical working directory, absolute, `/`-separated on Windows |
| `home` | `Returns String` | `HOME`, or `USERPROFILE` where appropriate, from the effective environment, `/`-separated on Windows; what `~` abbreviates |
| `user` | `Returns String` | `USER`, or `USERNAME` where appropriate, from the effective environment |
| `nproc` | `Returns Int` | available parallelism, at least 1 |
| `args` | `Returns [String]` | the program's arguments (§14.1) |

Each is a computation: a `let` binds what it returns and `!{…}` splices it. Each is an ordinary native: a binding of the same name shadows it and `^env` runs the program. `env` merges the host environment with active `within` overlays (the inner one wins), as far as the grants give it (§12.6a), and has no `PWD` or `OLDPWD` (§10.2). There is no status register: `try` hands over a failure's record (§7.1), and a run that returns exits 0 (§21.7).

### 15.3 Values and collections

`length`, `nth`, `range start end` (end exclusive), `keys`, `has`, `elem` and `sort-indices` are builtins. `sort-indices` returns the zero-based positions of a list of numbers in stable ascending order: `sort-indices $[[3, 1, 1]]` is `[1, 2, 0]`. `range` builds at most 10 000 000 integers; a longer span fails before any of the list is built, and `try` catches the failure. To count further, let a block call itself last (§5.6): it holds one number at a time.

The prelude's list combinators:

- `each f xs` runs `f` on each element in order, passes its output through, drops its value and returns `()`; `for xs f` reverses the arguments;
- `map f xs` collects what `f` returns; `filter f xs` keeps the elements for which it returns `true`;
- `take n xs` is the first `n` elements and `drop n xs` the rest; an `n` past the end means the whole list, and a negative `n` fails;
- `fold f init xs` reduces left to right, `f` taking the accumulator and an element; on `[]` it returns `init`. `reduce` needs a non-empty list;
- `sort-list` reads the elements with `nth` in `sort-indices` order; `sort-list-by f xs` sorts by the numbers `f` returns, keeping input order among equal keys;
- `sort-text` sorts strings in the order of a map's keys, keeping repeats; `sort-text-by f xs` sorts by the strings `f` returns, in that order, keeping input order among equal keys.

A failing callback stops the operation with its error. Lists are homogeneous, and a callback or accumulator of the wrong type is a static error. `each` and `for` accept either kind of block; `map`, `fold`, `reduce`, `cross` and `par` require a value-returning one, so `map { |f| echo $f } [1, 2]` is refused. Say what to do with the output:

```ral
each { |f| echo $f } [1, 2]             # writes 1 and 2
map { |f| return !{echo $f} } [1, 2]    # returns ["1", "2"]
map { |f| echo $f; return () } [1, 2]   # writes 1 and 2, returns [(), ()]
```

`lt`, `gt`, `max` and `min` compare two numbers of one type. `length` and `is-empty` take a list: measure text as `length !{chars $s}` and a map as `length !{keys $m}`. The predicates return `Bool`, and `false` is a successful result.

`union a b`, `intersection a b` and `difference a b` combine maps by key: `b` wins in a union, and the other two keep `a`'s values. `values m` and `entries m` give a map's values and `[key, value]` pairs in key order; `entries` needs a map of text, a pair being a list. `median` and `median-by` take the lower middle of an even length.

```text
concat       : ∀α. [[α]] → Returns [α]
contains     : ∀α:data. [α] → α → Returns Bool
cross        : ∀α β γ. [α] → [β] → {α → β → Returns γ} → Returns [γ]
difference   : ∀α β. Map α → Map β → Returns Map α
drop         : ∀α. Int → [α] → Returns [α]
drop-while   : ∀α. {α → Returns Bool} → [α] → Returns [α]
each         : ∀α β ν ξ. {α → Returns[ν] β} → [α] → Returns[ξ] Unit
elem         : ∀α:data. α → [α] → Returns Bool
entries      : Map String → Returns [[String]]
enumerate    : ∀α. [α] → Returns [[index: Int, item: α]]
filter       : ∀α. {α → Returns Bool} → [α] → Returns [α]
first-where  : ∀α ρ. {α → Returns Bool} → [α] → Returns [`none: Unit | `some: α | `...ρ]
flat-map     : ∀α β. {α → Returns [β]} → [α] → Returns [β]
fold         : ∀α β ν. {α → β → Returns α} → α → [β] → Returns[ν] α
for          : ∀α β ν ξ. [α] → {α → Returns[ν] β} → Returns[ξ] Unit
get          : ∀α ν. Map α → String → α → Returns[ν] α
group-by     : ∀α. {α → Returns String} → [α] → Returns Map [α]
gt           : ∀α:number. α → α → Returns Bool
has          : ∀α. Map α → String → Returns Bool
identity     : ∀α ν. α → Returns[ν] α
intersection : ∀α β. Map α → Map β → Returns Map α
is-empty     : ∀α. [α] → Returns Bool
keys         : ∀α. Map α → Returns [String]
last         : ∀α ν. [α] → Returns[ν] α
length       : ∀α. [α] → Returns Int
lt           : ∀α:number. α → α → Returns Bool
map          : ∀α β. {α → Returns β} → [α] → Returns [β]
max          : ∀α:number. α → α → Returns α
maximum      : ∀α:number. [α] → Returns α
median       : ∀α:number. [α] → Returns α
median-by    : ∀α β:number ν. {α → Returns β} → [α] → Returns[ν] α
min          : ∀α:number. α → α → Returns α
minimum      : ∀α:number. [α] → Returns α
nth          : ∀α ν. Int → [α] → Returns[ν] α
nub          : ∀α:data. [α] → Returns [α]
option-or    : ∀α β ν. α → [`none: β | `some: α] → Returns[ν] α
range        : Int → Int → Returns [Int]
reduce       : ∀α ν. {α → α → Returns α} → [α] → Returns[ν] α
reverse      : ∀α. [α] → Returns [α]
sort-indices : ∀α:number. [α] → Returns [Int]
sort-list    : ∀α:number. [α] → Returns [α]
sort-list-by : ∀α β:number. {α → Returns β} → [α] → Returns [α]
sort-text    : [String] → Returns [String]
sort-text-by : ∀α. {α → Returns String} → [α] → Returns [α]
sum          : [Int] → Returns Int
take         : ∀α. Int → [α] → Returns [α]
take-while   : ∀α. {α → Returns Bool} → [α] → Returns [α]
union        : ∀α. Map α → Map α → Returns Map α
values       : ∀α. Map α → Returns [α]
zip          : ∀α. [α] → [α] → Returns [[α]]
```

### 15.4 Strings, numbers and shell text

`upper`, `lower`, `dedent`, `slice` and `intercalate` work on text. `string-replace` performs one literal replacement and fails unless there is exactly one match.

Regular expressions use the `re-` prefix. `re-quote s` is the expression for the text `s` itself, to splice into a larger one, `(?x)` included; inside a `[…]` class it stands for the characters of `s`. In the replacement of `re-replace` and `re-replace-all`, `$1`, `${1}` or `$name` is a group and `$$` a dollar; a group the pattern does not have is an error.

`lines` splits by the line rule (§9.5) and `chars` into Unicode scalar values. The prelude adds `words`, `from-words`, `indent`, `repeat`, `pad-left` and `pad-right`. `indent n s` puts `n` spaces before every non-empty line, a lone `CR` counting as empty, and changes nothing else. `repeat` and `indent` fail on a negative count.

`dedent s` works in three steps.

1. It takes off the frame: a whitespace-only first line with the line break after it, then a line break with the whitespace-only last line after it (`LF` or `CRLF`), at most one of each.
2. It finds the margin: the longest run of whitespace that begins every non-blank line.
3. From every line, blank ones included, it removes as much of the margin as the line begins with.

Characters are compared, not counted, so a tab never matches a space. One line of text therefore loses its indentation, a text of whitespace alone has no margin, and further blank lines at either end stay.

`int` and `float` read a number or its text, ignoring surrounding whitespace. `int` takes a `Float` that is whole, but no text with a point: `int 3.0` fails. `str` writes any data as a `String`.

`round x places` returns a `Float`, halves away from zero, for 0 to 308 places, and has an answer for every `Float`. What it rounds is the `Float` that `x` times the power of ten gives, so a number a hair below a half may go up: `round $[0.44999999999999996] $[1]` is 0.5. `floor` takes a finite, in-range `Float` and returns an `Int`; an `Int` is refused statically.

`ral-quote` renders a string as one ral word that reads back as that string, quoted only where a bare word would read differently: `007` stays bare. It is a word for an argument, not for `$[…]`. `posix-quote` and `posix-split` are the same pair for POSIX shell words, for `sh` and for tools such as fzf. As in `sh`, a `#` that begins a word starts a comment: `posix-split 'cc -O2 # fast'` gives the words `cc` and `-O2`.

`styled style text` is the whole of ral's public ANSI styling. `style` is `reset`, `bold`, `dim` or one of `red green yellow blue magenta cyan` (no black, white, underline, reverse or bold colour), and the styling resets after the text.

`styled` returns `text` unchanged unless both of the following hold where it is called:

- standard output is ral's own: no redirect, pipe, capture or worker buffer (a prompt hook's output counts as ral's own, since its result is shown);
- standard output takes colour: not under `NO_COLOR` or the minimal interactive mode, nor off a colour terminal except in full mode.

`help` and `explain` colour by the same rule. A string keeps the codes it was made with, wherever it is later written.

```text
chars           : String → Returns [String]
dedent          : String → Returns String
float           : ∀α:numeric. α → Returns Float
floor           : Float → Returns Int
from-words      : Returns [String]
indent          : Int → String → Returns String
int             : ∀α:numeric. α → Returns Int
intercalate     : ∀α. String → [α] → Returns String
lines           : String → Returns [String]
lower           : String → Returns String
pad-left        : ∀α. Int → α → String → Returns String
pad-right       : ∀α. Int → α → String → Returns String
posix-quote     : String → Returns String
posix-split     : String → Returns [String]
ral-quote       : String → Returns String
re-find-match   : String → String → Returns String
re-find-matches : String → String → Returns [String]
re-match        : String → String → Returns Bool
re-quote        : String → Returns String
re-replace      : String → String → String → Returns String
re-replace-all  : String → String → String → Returns String
re-split        : String → String → Returns [String]
repeat          : ∀α. Int → α → Returns String
round           : Float → Int → Returns Float
slice           : String → Int → Int → Returns String
str             : ∀α:data. α → Returns String
string-replace  : String → String → String → Returns String
styled          : String → String → Returns String
upper           : String → Returns String
words           : String → Returns [String]
```

### 15.5 Paths and files

ral asks structured questions rather than parsing `ls` or `stat`.

- `absolute-path` is lexical: it resolves `.` and `..` against the working directory without requiring the result to exist.
- `resolve-path` canonicalises through the filesystem, follows links, requires existence, and reads `..` after the links before it. A path ending in a separator names a directory, so a file, or a link to one, under that name is refused. `/` is a directory every query may ask about.
- `abbreviate-home` folds a leading home to `~` for display.
- An empty path is an error to `list-dir`, `file-info`, `exists`, `is-file`, `is-dir`, `is-link`, `resolve-path` and `absolute-path`: it names no folder.
- `temp-dir` and `temp-file` return the path they create. They use the environment's temporary directory (§10.3), and refuse, before creating anything, one whose real path is not valid UTF-8.

Reads and creations are checked against the filesystem grant.

The prelude's `with-temp-dir { |path| … }` and `with-temp-file` are the default: `guard` acquires the path and releases it with `rm -rf` or `rm -f`, even when the body fails, exits or stops (§8.7). The path goes when the body's extent ends, so a worker spawned to use it belongs inside a `gather`. Bare `temp-dir` and `temp-file` leave the path yours, for a scratch directory across tool calls or a path handed to `detach`.

Before creating anything, all four require that the bare name `rm` would launch here: bundled where available, else found on `PATH`, and admitted by the grants. The check launches nothing, and records a refusal where an `rm` would be recorded. The error is the lookup's (127 if `rm` is not found) or the grant's, with a hint saying why; `` `name rm `` admits it.

The write check on the parent supplies filesystem authority. For `with-temp-*`, acquisition and release run under the same grants and `PATH`, and an enclosing `within` handler for `rm` receives the release. For bare `temp-*` the `rm` requirement is a check at creation only.

A relative path is read against the working directory, which is always absolute. Windows has further relative spellings, and prints every path `/`-separated (§32).

`xdg:NAME` is the absolute `XDG_NAME_HOME` of the effective environment, else the base's usual place under home. An unknown `NAME` is text. `~` and `xdg:` keep the subpath as written past one separator, so `xdg:config//etc` names `etc` under the base and `xdg:config/../x` names `x` beside it. For `use`, the environment is the session's at check time (§14.2). Where nothing is found at a name holding `~` or `xdg:`, the error says a quoted one is text.

`list-dir` returns records. It leaves out an entry that the grant withholds, and fails on one that it cannot examine or whose name is not UTF-8, naming it.

`file-info` uses link metadata: name, type (`` `file ``, `` `dir ``, `` `symlink ``, `` `other ``), size, times (`Float` seconds since 1970 with their fraction; negative before 1970, 0.0 where unavailable), readonly and, for a link, its `target`.

`exists`, `is-link` and `file-info` judge a link itself, so a dangling one is reported (`exists` and `is-link` answer `true`). `is-file` and `is-dir` follow it, and answer `false` for a dangling one.

A lookup that meets too many symbolic links discloses its diagnosis only where the grant admits the operation at the link where resolution stopped; otherwise it reports and records a denial. An admitted loop is an error, probes included, not absence.

`glob` matches `?`, `*`, `[…]`, `[!…]` and `{a,b}` within one name and `**` across names. Names are matched by characters: `?` and `[…]` take one each, and `[[:digit:]]` is a class by its POSIX name. An alternative may be empty: `b{,.txt}` is `b` or `b.txt`.

- A name that starts with `.` is matched only where the component writes that dot, as `.env`, `.e*` and `.*` do. A group that opens the component stands for its alternatives, so `{.env,x}` writes one.
- `*`, `?` and `[…]` never match a leading dot, `[.]env` included, and no wildcard matches `.` or `..`.
- `glob-all` is `glob` whose wildcards match hidden names as any other, `**` entering hidden folders: everything under a folder is `within [dir: $root] { glob-all '**/*' }`.

A glob fails where a directory the pattern reaches cannot be entered, an entry cannot be examined or a matching name is not UTF-8. An entry removed while the glob runs is absent, and one the grant withholds is not listed.

For links:

- A link that dangles or loops is an entry like any, and so is one whose target cannot be examined where the pattern needs only its name: a pattern that names it, literally or by wildcard, lists it.
- A dangling or looping link is passed over on the way further, since nothing lies behind it, and so is a link whose target the grant withholds.
- Where the pattern goes through a link, or asks that it be a directory, a target that cannot be examined fails the glob.
- A literal prefix that goes through a loop fails the glob.

A `~/*` pattern is expanded as any word, so a `*`, `[` or `{` in the home's path is read as a wildcard. A relative match beginning with `-` is returned as `./-…`.

`[`, `{`, `*` and `?` are legal in names, so a pattern may also spell a path. Where a wildcard does not match its own spelling, as `[1]` does not, and the pattern up to it is a path that exists, if only as a dangling link, the glob fails rather than pass over it. So, beside a folder `c[1]`, `c[1]/*` is refused; `within [dir: 'c[1]'] { … }` globs in the folder, and `{c[1]}/*` is the pattern alone. A path that the grant withholds counts as absent.

Only what exists can be caught, and `*` and `?` match their own spelling among others. So a path held in a variable belongs in `within [dir: $dir] { … }`: in `"$dir/*"` its characters are part of the pattern.

`file-empty`, `line-count` and `extension` come from the prelude. `file-empty` follows links. `extension` is the Option of what follows the last dot of a path's last component, when a non-dot precedes that dot: `a.tar.gz` has `gz`, `foo.` has the empty extension, and `Makefile`, `.bashrc`, `..hidden` and `..` have none. `line-count` counts lines by the line rule in bounded memory.

Changes to the filesystem use programs such as `cp`, `mv`, `rm`, `mkdir` and `ln`; there are no duplicate builtins.

```text
abbreviate-home : String → Returns String
absolute-path   : String → Returns String
exists          : String → Returns Bool
extension       : ∀ρ. String → Returns [`none: Unit | `some: String | `...ρ]
file-empty      : String → Returns Bool
file-info       : String → Returns [atime: Float, btime: Float, mtime: Float, name: String, readonly: Bool, size: Int, target: [`none: Unit | `some: String], type: [`dir: Unit | `file: Unit | `other: Unit | `symlink: Unit]]
glob            : String → Returns [String]
glob-all        : String → Returns [String]
is-dir          : String → Returns Bool
is-file         : String → Returns Bool
is-link         : String → Returns Bool
line-count      : ∀α:scalar. α → Returns Int
list-dir        : String → Returns [[mtime: Float, name: String, size: Int, type: [`dir: Unit | `file: Unit | `other: Unit | `symlink: Unit]]]
resolve-path    : String → Returns String
temp-dir        : Returns String
temp-file       : Returns String
with-temp-dir   : ∀α ν. {String → Returns[ν] α} → Returns[ν] α
with-temp-file  : ∀α ν. {String → Returns[ν] α} → Returns[ν] α
```

### 15.6 Bytes, text and lines

The codecs (§9.3) are the named boundary between values and bytes. `from-lines < $path` reads a file's lines as a list; to go one line at a time, redirect the file into `fold-lines`, `map-lines`, `filter-lines` or `each-line`.

`fold-lines f init` reads UTF-8 lines from standard input through one buffered reader, by the line rule. `f accumulator line` returns the next accumulator, any output passing through; the result is the final one, or `init` on empty input. No list of lines is built. It reads ahead, so if it stops early, what follows it on the same input does not get the lines already read.

The prelude builds three bounded-memory filters on it:

- `map-lines f` echoes each returned value as a line;
- `filter-lines p` echoes the line where `p` returns `true`;
- `each-line f` accepts either kind of block, drops the result and passes output through.

Use them with a pipe or redirect (`map-lines $clean < input.txt`). With terminal standard input and neither, it is an error, not a prompt.

`bytes-to-string` decodes strictly and fails on invalid UTF-8, where `str` replaces bad sequences with `U+FFFD`. The codecs' types are with their rules (§9.3).

```text
bytes-to-string : Bytes → Returns String
each-line       : ∀α ν ξ. {String → Returns[ν] α} → Returns[ξ] Unit
filter-lines    : ∀ν. {String → Returns Bool} → Returns[ν] Unit
fold-lines      : ∀α ν. {α → String → Returns α} → α → Returns[ν] α
map-lines       : ∀α ν. {String → Returns α} → Returns[ν] Unit
```

### 15.7 Failure, session and workers

`fail [status: 1, message: 'unavailable']` raises a recoverable failure, and `raise $e` raises the record that `try` supplied (§7.2). `exit` and `quit` leave the program. `attempt body` runs `body`, drops its value and any failure and returns `()`. `retry n body` runs `body` until it succeeds, at most `n` times but always once, and raises its last failure. `passes` and `tolerate` are in §8.6.

`echo` is a base command: it takes an argument list, writes each argument's text separated by single spaces and ends with one newline (§6.3). `warn message` writes one line to standard error and returns `()`; it puts nothing on the byte channel, so a `let` never captures it, and it is all of ral's diagnostic surface. `surface event` sends a tagged, first-order value to a host's surface sink, and does nothing visible without one. `clear` and `reset` clear and reset the terminal (`reset` leaves `stty` modes alone).

`ask prompt` writes `prompt` to the controlling terminal and returns the line typed there, without its terminator. It first discards what was typed and not yet read, so the answer follows its question. No redirect or capture touches it: the prompt never goes to standard error, and an answer is never taken from standard input, which is data.

`ask` works only in a run that may use the terminal while ral is in its foreground. It fails and writes nothing in a pipeline stage, a worker, an event hook or the rc, in a background ral, and under a host that keeps the terminal, as exarch does. It also fails at end of input.

The worker operations and the prelude's `par`, `both` and `first-success` are §11. `commands` and `succeeded` are §13.

```text
ask           : String → Returns String
attempt       : ∀α ν ξ. {Returns[ν] α} → Returns[ξ] Unit
await         : ∀α ν. Handle (Returns[ν] α) → Returns[ν] α
both          : ∀α β. {Returns α} → {Returns β} → Returns [fst: α, snd: β]
cancel        : ∀α ν ξ. Handle (Returns[ν] α) → Returns[ξ] Unit
cd            : ∀ν. String → Returns[ν] Unit
clear         : Command
commands      : ∀α ρ σ τ. [trail: [[what: [`command: α | `...ρ], ...σ]], ...τ] → Returns [α]
echo          : [String] → Command
exit          : ∀α:numeric β ν. α → Returns[ν] β
explain       : String → Command
fail          : ∀α:numeric β ν. [message: String, status: α] → Returns[ν] β
first-settled : ∀α ν. [Handle (Returns[ν] α)] → Returns Int
first-success : ∀α ν. [{Returns[ν] α}] → Returns[ν] α
help          : Command
is-done       : ∀α ν. Handle (Returns[ν] α) → Returns Bool
par           : ∀α β. {α → Returns β} → [α] → Int → Returns [β]
passes        : ∀ν. {Returns[ν] Unit} → Returns Bool
poll          : ∀α ν. Handle (Returns[ν] α) → Returns [`consumed: [elapsed: Float] | `ready: [elapsed: Float, outcome: [`err: [frame: String, message: String, site: [col: Int, line: Int, script: String], status: Int] | `exited: Int | `ok: α | `stopped: [`aborted: Unit | `cancelled: Unit | `interrupted: Unit | `reader-gone: Unit | `terminated: Unit | `timed-out: Unit]], stderr: Bytes, stderr-total: Int, stdout: Bytes, stdout-total: Int] | `running: [elapsed: Float, stderr: Bytes, stderr-total: Int, stdout: Bytes, stdout-total: Int] | `stopping: [elapsed: Float]]
quit          : ∀α:numeric β ν. α → Returns[ν] β
race          : ∀α ν. [Handle (Returns[ν] α)] → Returns[ν] α
raise         : ∀α:numeric β ν. [frame: String, message: String, site: [col: Int, line: Int, script: String], status: α] → Returns[ν] β
reset         : Command
retry         : ∀α ν. Int → {Returns[ν] α} → Returns[ν] α
succeeded     : ∀α β ρ. [outcome: [`err: α | `ok: β], ...ρ] → Returns Bool
surface       : ∀ν ρ. [`...ρ] → Returns[ν] Unit
tolerate      : ∀α:numeric ν. [α] → {Returns[ν] Unit} → Returns[ν] Unit
warn          : ∀ν. String → Returns[ν] Unit
watch         : ∀α ν. String → {Returns[ν] α} → Returns Handle (Returns α)
workers       : Returns [[elapsed: Float, id: Int, owner: [`gather: Unit | `session: Unit | `worker: Int], settled: [`none: Unit | `some: Int], started: Int, state: [`ready: [`err: [frame: String, message: String, site: [col: Int, line: Int, script: String], status: Int] | `exited: Int | `ok: Unit | `panic: String | `stopped: [`aborted: Unit | `cancelled: Unit | `interrupted: Unit | `reader-gone: Unit | `terminated: Unit | `timed-out: Unit]] | `running: Unit | `stopping: Unit], title: String]]
```

### 15.8 Host additions

A host may install more names before user code is typechecked, and they then appear in its `help` and `explain` (§27). `watch` is in the list above because the `ral` program installs it; `detach` is installed only by hosts that allow it (§11.7).

# Part II. The formal definition

This part governs the grammar, the types and the steps of each form (§1.2). It claims no soundness, completeness, progress or preservation.

The letters below mean the same throughout this part, with or without a prime or an index.

| Letters | Stand for |
| --- | --- |
| `x`, `y` | a variable |
| `c` | a bare name at the head of a call |
| `l`, `` `l `` | a record label, a tag |
| `z`, `d`, `s`, `b`, `bs` | an integer, a float, a string, a Boolean, a byte string |
| `i`, `j`, `m`, `n` | a count or an index |
| `V`, `W` | a value term |
| `M`, `N` | a computation term |
| `q` | a pattern |
| `h`, `a`, `R`, `O`, `P` | a command head, an operand, redirects, written options, the phrases of a unit |
| `A`, `B` | a value type |
| `C`, `D` | a computation type |
| `ρ` | a row |
| `ε` | a grade: `p`, `w` or a grade variable `ν` |
| `α`, `β`; `χ`; `r`; `ν` | a variable of value type; of computation type; of row; of grade |
| `K` | a kind |
| `σ` | a type scheme |
| `Γ` | the typing context: the session's bindings and the lexical ones |
| `Σ` | the signature: the builtins that the host installs, and the prelude |
| `γ` | an environment, from variables to runtime values |
| `u`, `v` | a runtime value |
| `e`, `k` | an error record, the cause of a stop |
| `X`, `o` | a break, an outcome |
| `κ`, `φ`, `•` | the stack, a frame, the empty stack |
| `ψ`, `S` | what a computation inherits; the shell state that it can leave changed |
| `sc`, `hs`, `tr`, `t` | a cancel scope, handler frames, a trail, a worker |
| `G` | a gather |
| `ts`, `snk` | the opened targets of redirects, the buffer of a capture |
| `op` | a primitive operation |
| `Δ`, `J`, `g` | the bindings of a pattern or phrase, the join of some arms, a gate |

`x⃗` is a sequence `x1, ..., xn`, and `γ, γ'` is `γ` extended by `γ'`, which wins.

## 16. Grammar

### 16.1 Tokens

The lexer supplies words, quoted strings, the segments of an interpolated string, tags, variables, expression blocks, redirect operators, separators and punctuation. In the grammar, a `word` is a bare word (§3.6), an `identifier` is a name as §3.7 spells it, a `quoted-string` is single-quoted and an `interpolated-string` double-quoted (§4.4). An interpolated string is a `constant-string` if it holds no splice and a `spliced-string` otherwise; a leading `~` or `xdg:NAME` counts as a splice. A run of newlines and `;` is one separator. What ends a word depends on the innermost open delimiter:

| Innermost delimiter | Newlines | `,` | Extra word ends |
| --- | --- | --- | --- |
| none, or `{` | separate statements | part of a word | none |
| `[` | blank | punctuation | none |
| `$[`, its parentheses included | blank | punctuation | the operator spellings, `&` and `=` |

Everywhere a word ends at blank space, a control character, or one of `|` `{` `}` `[` `]` `$` `^` `!` `<` `>` `"` `'` `` ` `` `(` `)` `;`. It also ends at a `:` that is followed by blank space, the end of input, or one of `]` `}` `)` `,`. Inside `$[…]` the operator spellings `==` `!=` `<=` `>=` `&&` `||` `<` `>` `+` `-` `*` `/` `%` are tokens of their own; a numeral is read whole; a lone `=` or `&` is refused.

A word is a *numeral* if it has the shape that §4.3 gives. `true` and `false` are literals, and so is a numeral in *number mode*. `$[` begins number mode; `{` leaves it until the matching `}`; `[`, `(` and a tag keep it. Every other plain word is text. A word with a path separator, or headed by `~` or `xdg:NAME`, is a path (§3.6).

### 16.2 Programs and stages

`NL` is a newline, `sep` a newline or `;`.

```text
program     ::= sep* (statement sep+)* statement? sep*
statement   ::= binding | chain

binding     ::= "let" pattern "=" NL* chain
chain       ::= pipeline (NL* "?" NL* pipeline)*
pipeline    ::= stage (NL* "|" NL* stage)*

stage       ::= (return | conditional | case | scope-form) redirect*
              | call

return      ::= "return" atom?
conditional ::= "if" NL* atom NL* atom
                (NL* "elsif" NL* atom NL* atom)*
                (NL* "else" NL* atom)?
case        ::= "case" NL* atom NL* "[" case-arm ("," case-arm)* ("," rest-arm)? ","? "]"
case-arm    ::= "`" identifier ":" atom
rest-arm    ::= "_" ":" atom

scope-form  ::= "try" atom atom
              | "exits" atom atom atom
              | "guard" atom atom atom
              | "within" options atom
              | "grant" options atom
              | "audit" atom
              | "spawn" atom? atom
              | "gather" atom
              | "use" atom
options     ::= "[" "]" | "[" option ("," option)* ","? "]"
option      ::= static-key ":" atom

call        ::= head (argument | redirect)*
head        ::= "^" atom | atom
argument    ::= atom | "..." atom

redirect    ::= "2"? ">" atom
              | "2"? ">>" atom
              | ">~" atom
              | "2>&1"
              | "<" atom
              | "<<" atom
```

A stage that begins with the word of a form (`return`, `if`, `case` or a scope form) is that form and never a `call`. Every stage ends at a separator, `|`, `?`, a closing delimiter or the end of input; two statements on one line need a `;` between them.

### 16.3 Atoms

```text
atom        ::= primary index*
primary     ::= word | quoted-string | interpolated-string | variable
              | expr-block | force | tag | block | collection | "(" ")"
variable    ::= "$" identifier | "$(" identifier ")"
force       ::= "!" variable index* | "!" primary
expr-block  ::= "$[" expression "]"
tag         ::= "`" identifier atom?
block       ::= "{" program "}" | "{" "|" pattern+ "|" program "}"
index       ::= "[" index-key "]"
index-key   ::= word | quoted-string | constant-string | computed-key
computed-key ::= (variable | spliced-string | expr-block | force) index*
static-key  ::= identifier | quoted-string | constant-string
```

- An `index` touches its target: no space stands before its `[`. No index follows `$(name)` or `!$(name)`.
- A `word` as an `index-key` is a *position* if it is a non-negative integer and a label otherwise. A quoted or constant string is a label. A negative or fractional numeral, one too large for a position, a path, a `~` or `xdg:` word and a tag are no key.
- A tag takes the atom after it as its payload, unless a separator or a `...` comes first; the atom doesn't touch the tag.
- As a `head`, a numeral is a value, never a name. After `^` every plain word is text, `true`, `false` and a numeral included.
- A `!` touches what it forces, and takes every index that follows its variable (the first form of `force`).
- The `{` of a block with parameters and the first `|` are on one line. A block with parameters has at least one; they are separated by blanks.

`{ |x y| M }` denotes one curried function, not `{ |x| { |y| M } }`, which returns a block after its first argument (§5.2).

### 16.4 Collections and patterns

```text
collection  ::= list | record | map
list        ::= "[" (list-item ("," list-item)* ","?)? "]"
list-item   ::= atom | "..." atom
record      ::= "[" ("..." atom ",")? field ("," field)* ","? "]"
field       ::= static-key ":" atom
map         ::= "[:]"
              | "[:," map-entry ("," map-entry)* ","? "]"
              | "[" map-entry ("," map-entry)* ","? "]"
map-entry   ::= (static-key | computed-key) ":" atom | "..." atom

pattern     ::= "_" | identifier | list-pattern | record-pattern
list-pattern ::= "[" "]"
              | "[" pattern ("," pattern)* ("," "..." identifier)? ","? "]"
              | "[" "..." identifier ","? "]"
record-pattern ::= "[" static-key ":" pattern ("," static-key ":" pattern)* ","? "]"
```

`[]` is the empty list and `[:]` the empty map. `[:, …]` is a map on written keys. Otherwise the entries decide:

- a computed key makes a map;
- written keys alone, with at most one leading spread, make a record;
- no keyed entry makes a list.

A form in the third alternative of `map` has at least one computed key.

No entry of a `[…]` may touch the `,` before it (§3.6). An entry is one value.

### 16.5 Expressions

```text
expression  ::= operand (infix-op operand)*
operand     ::= "(" expression ")" | "-" operand | "not" operand | atom
infix-op    ::= "||" | "&&" | "==" | "!=" | "<" | ">" | "<=" | ">=" | "+" | "-" | "*" | "/" | "%"
```

From low to high precedence, all binary operators associate left:

```text
||
&&
== != < > <= >=
+ -
* / %
unary - and not
```

`()` is the unit atom, not an empty group. `$[…]` adds no node to the tree.

A `+` or `-` that touches a numeral where a value is expected is the numeral's sign: `$[2*-3]` is -6. After a complete operand, `+` and `-` are binary however they are spaced: `$[5 -1]` is 4. A `-` inside a name is part of it: `$x-1` names `x-1`. A tag takes a following signed numeral as payload, `` $[`a -1] ``, and leaves a spaced `-` binary, `` $[`a - 1] ``. There is no unary `+`.

`&&` and `||` short-circuit. Under `-`, arithmetic or ordering, an operand that is a bare word other than a numeral, `true` or `false` is refused. A numeral too large for its type is refused. The words `and` and `or` and test(1)'s `-eq`, `-lt` and the like are refused.

### 16.6 Side conditions on the tree

The parser refuses:

- two redirects of one stream (§9.6);
- a bare word after `<<`;
- a pattern that binds one name twice, or names one key twice;
- a record literal with two spreads, or with a spread that isn't first;
- an option name written twice, computed, spread or bound, and a `within` or `grant` without its own bracket of options;
- a `case` with no tagged arm, two arms of one tag, a spread among its arms, or `_:` anywhere but last;
- `let`, `else` or `elsif` where a stage is expected, and `else if` for `elsif`;
- `return` followed by a word that begins a statement;
- a head `name=…` without `^` (§6.2);
- a `case` arm written as a block without exactly one parameter;
- an empty `$[…]`;
- a reserved word as a binding name (§3.7);
- nesting deeper than 64 (§3.5).

## 17. Core and elaboration

### 17.1 Core terms

```text
V, W ::= x | () | b | z | d | s | thunk M | [V⃗] | {l1 = V1, ..., ln = Vn} | [: s1 = V1, ..., sn = Vn] | `l V

M, N ::= return V | force V | lambda x. M | M V1 ... Vn
       | M to q. N | M ; N | letrec {x1 = M1, ..., xn = Mn} in xj
       | if V M N | case V [`l1: M1, ..., `ln: Mn, (_: N)?]
       | try V0? V W | guard V1 V2 V3
       | capture M | prim op a⃗
       | exec h a⃗ R | redirect M R | M1 | ... | Mn                           (n ≥ 2)
       | within O V | grant O V | spawn V0? V | gather V | audit V
       | abbrev root s | use P

h ::= c | ^V                   a bare head, or the text that names a program
a ::= V | ...V | V : W         a value, the elements of a list or entries of a map, or one entry
R ::= (< V | << V)? (out V)? (err V | 2>&1)?      out ::= > | >> | >~     err ::= 2>> | 2>
O ::= [l1: V1, ..., ln: Vn]    written options, no label twice
P ::= · | let q = M ; P | M ; P
```

`[: …]` is a map and `{…}` a record; both are string-keyed. In `abbrev root s`, `root` is `~` or `xdg:NAME` and `s` the rest of the word. Only `exec` and the primitives `list` and `map` take a `...V`, and only `map` an entry.

`thunk M` is a value that holds a computation, and `force V` runs it. `capture` and `prim decode` are written by the checker alone, and no program names them. `M1 ? M2` is not a term: it is `try`.

### 17.2 Elaboration

Elaboration turns the tree into core terms. A non-value operand is *hoisted*: bound by `to` to a fresh name before its parent, and the parent takes the name. A form's operands are hoisted in written order, all of them before anything of the form itself:

- those of a call are its head, if a value or after `^`, its arguments, spreads and redirect operands;
- those of `$x[…][…]` are `$x` and the computed keys;
- those of a string are its splices.

Core terms thus have values for operands, and the order is that of the `to`s.

Hoisted binds stay within their statement, stage or alternative of `?`. Those of the right operand of `&&` or `||` stay in that operand, and those of an `elsif` condition stay inside the `else` that reaches it. One bind leaves its stage: what a `^` head hoists, if it forces nothing, goes before the whole pipeline (§9.2).

| Written | Core |
| --- | --- |
| a numeral in number mode | the number |
| `true`, `false` | the Boolean |
| any other plain word, a quoted string | the text |
| `()`, `return` with no operand | `return ()` |
| `return V` | `return V` |
| `$x` | `return x`; `$SCRIPT` is the script's path, a string literal |
| a head `^a`; a path word as head, as if after `^` | `exec ^V`, `V` what `a` stands for |
| `~…`, `xdg:NAME…` in value position | `abbrev`, hoisted |
| `"a$x b"` | a `prim render` for each splice, hoisted, then `prim concat` of the parts |
| `!V` | `force V` |
| `{ M }` | `thunk M` |
| `{ \|x y\| M }` | `thunk (lambda x. lambda y. M)`; a pattern parameter, or a name that an earlier pattern parameter binds, is a `to` after the whole `lambda` chain |
| a block that ends in `let`, an empty block | `return ()` follows |
| `let q = M; N` in a block | `M to q. N` |
| `M; N` | `M ; N` |
| `[V, W]`; `[l: V]`; `[:, s: V]` | the value terms |
| `[...$xs, V]` | `prim list` |
| a map with a computed key or a spread | `prim map` |
| `[...$r, l: V]` | `prim update` |
| `` `l V ``, `` `l `` | `` `l V ``, `` `l () `` |
| `$x[…]`, `$x[…][…]` | a `prim proj`, `index` or `lookup` (§19.3) for each key, all but the last hoisted |
| `exits V0 V W` | `try V0 V W` |
| `M1 ? M2 ? M3` | `try (thunk M1) (thunk (lambda x. try (thunk M2) (thunk (lambda y. M3))))`, `x` and `y` fresh |
| `if` … `elsif` … `else` | nested `if` |
| `if` without `else` | each arm `M ; return ()`, the else arm `return ()` |
| `V && M`, `V \|\| M` | `if V M (return false)`, `if V (return true) M` |
| an arm `{ \|q\| M }`, `{ M }` | the function or the body itself, not a `thunk` |
| an arm `$f` | `force f` |
| a value `V` alone, as a statement, a stage or a right-hand side | `return V` |
| a call whose head is a bound name, or a value with arguments | `force` of it, applied; redirects are a `redirect` around it |
| any other call | `exec`, carrying its own spreads and redirects; bare `exit` and `quit` get the `Int` 0 |
| redirects on any other stage | `redirect M R`, `M` any computation |
| `M \| N` | `M \| N` |
| in `$[…]`, `V + W`, `not V` and the other operators | `prim op` |

A bound name is one that an enclosing pattern, an earlier `let`, the session or the prelude binds. `use` reads, checks and links its module here, and the term holds it (§14.2).

### 17.3 Recursion

A *stretch* is a run of adjacent `let`s of simple names whose right-hand sides are written blocks, with no name twice. Its names are in scope in all of its right-hand sides. Definitions of a stretch that refer to one another, directly or through others, form a group, each such set taken as large as possible. A definition that refers to itself and lies in no such set is a group of one. Each group elaborates as:

```text
let xi = return (thunk (letrec {x1 = M1, ..., xn = Mn} in xi))          (each i of the group)
```

where `thunk Mj` is the written right-hand side of `xj`. Every other definition is an ordinary bind. Each bind comes after those it refers to, and none leaves its stretch. A block that refers to a name which only a block defined further down, past the end of the stretch, would bind is refused (`E0004`; §5.6).

### 17.4 No redirect or pipe on a value

A redirect or a `|` acts on a computation. A *value* stage is a word shaped like a numeral, `true` or `false`, a quoted or interpolated string, `~`, `$x`, `$x[…]`, `$[…]`, a written block, a list, record, map or tag, `()`, or `return …`. A `$[…]` that is nothing but a force is that computation, not a value.

A redirect on a value is refused, whatever it forces: forces run before the value they make, so the redirect would cover nothing. A value stage of a pipeline is refused only if it forces nothing, since a stage's forces read and write its pipes.

```ral
{ echo a } > log                     # refused: the block is not run
!{ echo a } > log                    # runs
return !{from-line} < in             # refused: the `<` covers no read
return !{from-line < in}             # runs
cat f | { from-line }                # refused: the block is not run
cat f | return !{from-lines}         # runs: the force is the stage's
```

### 17.5 What elaboration refuses

| Code | Refusal |
| --- | --- |
| `E0001` | `use` of something that isn't a written path; a `$[…]` there is P0001 |
| `E0002` | `$SCRIPT` where there is no script |
| `E0003` | a binding of `SCRIPT` |
| `E0004` | a block that refers to a block defined past its stretch (§17.3) |
| `E0005` | an arm that would run something to be made |
| `E0006` | `...` in a call that is applied |
| `E0007` | a field written twice in a record literal |
| `E0008` | a key written twice in a map literal |
| `E0009` | a redirect or a `\|` on a value (§17.4); a quoted string before another statement (§5.1) |

## 18. Types

### 18.1 Types

```text
A, B ::= Unit | Bool | Int | Float | String | Bytes
       | List A | Map A | Record ρ | Variant ρ
       | U C | Handle_ε A | α
C, D ::= F_ε A | A -> C | χ
ρ    ::= · | l : A, ρ | r
ε    ::= p | w | ν
```

`Map A` is a string-keyed map of one value type. `Record ρ` is a row-typed record and `Variant ρ` a tagged sum over the same rows. `U C` classifies a suspended computation; `Handle_ε A` a running one (§11.3). `F_ε A`, a *returner*, is a computation that yields a value of type `A` at grade `ε`: `p` yields a value, `w` writes output and its value is `()`. A *command* is `F_w Unit`.

`F_ε A` and `Handle_ε A` are types only if the grade admits the value type:

```text
                                          ε ⊳ A            ε ⊳ A
-----     ---------     -----          -----------     -------------
p ⊳ A     w ⊳ Unit     ν ⊳ A           F_ε A type      Handle_ε A type
```

So `F_w Int` is no type. A grade variable admits any `A`, and a scheme's instances, `σ ⊑ A`, are the substitutions that respect each variable's kind and yield types.

### 18.2 Rows

A row is a list of labelled types, open (`r`) or closed (`·`). Two rows are equal up to the order of *different* labels; a label may occur more than once, and then its occurrences keep their order, the outermost read first. A record label and a tag belong to two alphabets and never unify. A nullary tag has payload `Unit`. A row variable carries a *deep* mark (§18.3).

### 18.3 Kinds

A value-type variable carries a kind, `α : K`. The kinds form a chain under inclusion of the heads they admit:

```text
number ⊂ numeric ⊂ scalar ⊂ nonunit ⊂ data ⊂ any
```

| Kind | Admits | Asked by |
| --- | --- | --- |
| `number` | `Int`, `Float` | `+ - * /`, unary `-`, `< > <= >=`, `sort-indices`, and so `sort-list` and its kin |
| `numeric` | and `String` | `int`, `float`, `exit`, the status of `fail` and `raise`, the list of `exits` |
| `scalar` | and `Bool` | interpolation parts, redirect operands |
| `nonunit` (deep) | and bytes, lists, maps, records, variants | the results of boundaries (§18.7) |
| `data` (deep) | and `Unit` | `== !=`, `str`, the encoders |
| `any` | every type | unconstrained; not printed |

Two variables unite at the smaller of their kinds. Every kind admits at least two heads, so no kind forces a type. Binding a kinded variable to a structure requires the structure's head to be admitted. A *deep* kind imposes `data` on every component: a list's or map's element, a record's fields, a variant's payloads, and, through the tail's deep mark, every field added later. A kinded variable still free at the end of a unit needs no default.

`nonunit` means two things. For a type that a use has decided, it means that the type isn't `()`, so no use reads a boundary at `()`. For a value whose type no use has decided, it means only what `data` means.

### 18.4 Grades

The grade says how a result is produced, not whether anything is written: `{ echo pre; return $[5] }` prints `pre` and returns an integer. The invariant of §18.1 is kept by unification. When two returners or two handles meet, and one grade is `w`, the other value type must be unit or a variable whose kind admits unit; otherwise unification fails, and neither grade is bound.

Only commands, boundaries and value demands fix a grade:

- Commands introduce `w`.
- A binding fixes an undecided grade to `p` as soon as its right-hand side is finished (§19.6). A value type that excludes unit, by its head or by its kind, fixes `p` at once: a block that returns what `from-json` read never joins a command.
- A boundary's result is `p`, and so is a parameter that demands a value, as the predicate of `filter` and the step of `fold-lines` do.
- `return`, the primitives, `abbrev`, `capture`, `spawn`, `audit`, ordinary builtin results and a redirected standard output have fresh grades.

A *free* producer of `()`, one whose grade is still undecided, can stand as a command; once a `let` has fixed it to `p`, it cannot.

### 18.5 Schemes and generalisation

```text
σ ::= ∀α⃗ : K⃗. ∀χ⃗ r⃗ ν⃗. A
```

A `let` binder is generalised over every variable of its type that was made while its right-hand side and pattern were checked and that nothing outside them shares: its value, computation, row and grade variables. There is no value restriction. Each use takes a fresh instance. A lambda's parameter is not generalised, and neither is a weak variable (§18.7).

A recursive group is checked once, each member at one type within it, and each member is generalised afterwards.

### 18.6 Recursive types

A type may be infinite if it is regular and each of its cycles passes through `List`, `Map`, `Record` or `Variant`. `U`, `->`, `F` and `Handle` guard no cycle: `{ |x| $x $x }` is refused. A row is not itself recursive. A cyclic type prints as `μβ. Map β`. A type that one step of unification would give a depth over 512 is refused (T0003).

### 18.7 What a unit may leave open

A session's later units (§3.1) see earlier ones only as stored schemes.

A *boundary* is a place where a value of a shape that the program didn't decide enters typed code: `from-json`, `from-json-at`, `from-jsonl`, `from-csv`, `env`, the answers of the host's builtins and `_ed-state`. A boundary's type is *weak*: no `let` generalises a weak variable, and whatever unifies with one is weak. So a boundary call has **one type per unit**, wherever it is used. A free grade over a weak type is quantified like any other.

```ral
let d = from-json < f ; let n = $[$d + 1] ; upper $d        # refused
```

When a unit checks cleanly, each boundary's type is sealed on its call, and the value is admitted against it when it arrives. Admission checks each position's head and each variable's kind.

A session binding that holds a weak variable is admitted once per unit, before the unit's first phrase, at the type that unit solved, and every use in the unit shares it. A refusal runs no phrase. A module or host file that is loaded is a unit too, and is checked against the environment given to it.

**A stored name is refused in a later unit if its scheme reaches a weak variable beneath a `U` or a `Handle`**, whatever that unit would decide. A function's argument and result, and a handle's payload, all count. Define and use a decoder helper in one unit, or return text and decode it where its shape is used. A record with a decided function beside undecided data is admitted.

Whether a file is refused for leaving a public definition (§19.10) open depends on what the file is:

- a script or a command line is never refused;
- a module is refused for any weak variable that the definition reaches;
- a file that a host loads (the rc, a plugin file, a profile, a library) is refused for a weak variable beneath a `U` or a `Handle`.

### 18.8 Two spellings

Parts I, III and IV print a type as `explain` prints it.

| Part II | As `explain` prints it |
| --- | --- |
| `F_w Unit` | `Command` |
| `F_p A`; `F_ν A` where `A` can't be `Unit` | `Returns A` |
| `F_ν A` otherwise | `Returns[ν] A` |
| `U C`; `A -> C` | `{C}`; `A → C` |
| `List A`; `Map A` | `[A]`; `Map A` |
| `Record(l : A, r)` | `[l: A, ...ρ]` |
| `` Variant(`l1 : A, `l2 : Unit, r) `` | `` [`l1: A \| `l2: Unit \| `...ρ] `` |
| `Handle_ε A` | `Handle Command`, `Handle (Returns A)`, `Handle (Returns[ν] A)` |

Kinds print as `∀α:number.`, a deep row variable as `∀ρ^d.`, a weak variable as `_α`. Quantifiers list value variables first, then computation, grade and row variables, and only the grades that the type shows. Grades print as `ν`, `ξ`, `ο`, `π`.

## 19. Typing

### 19.1 Judgements

```text
Γ ⊢v V : A                value
Γ ⊢c M : C                computation, also written Γ ⊢c M ⇝ M' : C with the term M' that runs
⊢p q : A ⇒ Δ              a pattern at a type binds Δ
Γ ⊢a a : g                an argument under the gate g
Γ ⊢o O : within           the options of within
Γ ⊢o O : grant            the options of grant
Γ ⊢ P ⇒ Δ                 the phrases of a unit define Δ
```

`A ≐ B` is unification, on one store for the whole unit. Rules are read in order, left to right, and what one premise decides the next sees. A computation is checked *against* an expected type, when there is one, and otherwise synthesised and then, if a type is expected, unified with it. The expected type passes to the rest of a `let` or `;`, to the body of a `lambda`, and to the arms of `if`, `case`, `try`, `guard`, `within`, `grant` and `gather`. A fresh variable is one that occurs nowhere else.

The checker also elaborates: it inserts `capture`, `prim decode`, `susp` (§19.6) and `force` (§19.5) as it goes. Its output is what runs; a rule that shows none builds it from those of its premises. A unit with an error is refused whole.

### 19.2 Values

```text
x : σ in Γ, or else in Σ     σ ⊑ A                          Γ ⊢c M : C
---------------------------------- Var       Const        ------------------ Thunk
Γ ⊢v x : A                                   (literals)   Γ ⊢v thunk M : U C

Γ ⊢v Vi : A                        Γ ⊢v Vi : Ai
---------------------------- List  ------------------------------------------------- Record
Γ ⊢v [V⃗] : List A                  Γ ⊢v {li = Vi} : Record(l1 : A1, ..., ln : An, ·)

Γ ⊢v Vi : A                        Γ ⊢v V : A
---------------------------- Map   ---------------------------------- Tag    r fresh
Γ ⊢v [: si = Vi] : Map A           Γ ⊢v `l V : Variant(`l : A, r)
```

`()`, `b`, `z`, `d`, `s` have types `Unit`, `Bool`, `Int`, `Float`, `String`. A written map gives its entries one type, written fields each their own.

A name in value position means what `Γ` binds, or else a builtin of `Σ` that is a value; `$true` and `$false` are the literals. A control operator, a base command, or a name that only a handler answers is no value. A builtin that is a boundary, read as `$name`, is the block that awaits its arguments and ends in the call with its sealed type.

### 19.3 Primitives

```text
op : ∀α⃗ : K⃗. ∀r⃗. A1 -> ... -> An -> B    (A⃗', B') an instance    Γ ⊢v Vi : Ai'
--------------------------------------------------------------------------- Prim     ν fresh
Γ ⊢c prim op V1 ... Vn : F_ν B'
```

| `op` | Type |
| --- | --- |
| `+` `-` `*` `/`; unary `-` | `∀α:number. α -> α -> α`; `α -> α` |
| `%` | `Int -> Int -> Int` |
| `<` `>` `<=` `>=` | `∀α:number. α -> α -> Bool` |
| `==` `!=` | `∀α:data. α -> α -> Bool` |
| `not` | `Bool -> Bool` |
| `render` | `∀α:scalar. α -> String` |
| `concat` | `String -> ... -> String` |
| `decode` | `Bytes -> String` |
| `proj l` | `∀α r. Record(l : α, r) -> α` |
| `index n` | `∀α. List α -> α` |
| `lookup` | `∀α. Map α -> String -> α` |
| `update l1 ... ln` | `∀α⃗ β⃗ r. Record(l1 : α1, ..., ln : αn, r) -> β1 -> ... -> βn -> Record(l1 : β1, ..., ln : βn, r)` |
| `list` | arguments `α` and `...List α` give `List α` |
| `map` | entries `String : α` and `...Map α` give `Map α` |

`Prim` types every operation but `list` and `map`. Those two take any number of operands, typed as their entries in the table say, and are `F_ν` of the result.

A written label reads a record, a written position a list, and a computed key a map: these are `proj`, `index` and `lookup`. No constraint on a read is deferred. A read of a literal scalar is refused. `update` changes only fields that its record already has.

### 19.4 Patterns

```text
-------------- Wild   ------------------ Name
⊢p _ : A ⇒ ·          ⊢p x : A ⇒ x : A

A ≐ List B     ⊢p qi : B ⇒ Δi
------------------------------------------------ List     B fresh
⊢p [q1, ..., qn (, ...x)?] : A ⇒ Δ1, ..., Δn (, x : List B)?

A ≐ Record(l1 : A1, ..., ln : An, r)     ⊢p qi : Ai ⇒ Δi
--------------------------------------------------------- Record     Ai, r fresh
⊢p [l1: q1, ..., ln: qn] : A ⇒ Δ1, ..., Δn
```

A record pattern needs a record, open in the rest, and not a map.

### 19.5 Functions, application and return

```text
Γ ⊢v V : A                          Γ ⊢v V : U C
---------------------------- Return --------------------- Force
Γ ⊢c return V : F_ν A    ν fresh    Γ ⊢c force V : C

Γ, x : α ⊢c M : C
------------------------------ Lambda    α fresh and monomorphic in M
Γ ⊢c lambda x. M : α -> C

Γ ⊢c M : A -> C    Γ ⊢v V : A                Γ ⊢c M : F_p (U C)    Γ, y : U C ⊢c (force y) V : D
--------------------------- App              -------------------------------------------------- App-U    y fresh
Γ ⊢c M V : C                                 Γ ⊢c M V ⇝ M to y. (force y) V : D
```

An `n`-argument call takes its arguments from left to right. What is known of the head's type when the next argument is reached picks the rule:

| `M : C` | Rule |
| --- | --- |
| `A -> D` | `App` |
| `F_ε B` | `App-U`, with `B ≐ U D`, `D` fresh; `ε` is then `p` |
| `χ` | `App`, with `χ ≐ α -> D`, `α` and `D` fresh |

A head whose scheme ends in `U (A1 -> ... -> An -> F_ε α)`, with `α` quantified and in no `Ai`, yields no block, and takes no argument past the `n`th. `App-U` inserts the counit `F (U C) -> C`; arguments are values, so it moves no effect. A redirect on the call encloses all of it.

Among the arguments that one function takes, those that are not written blocks are checked before those that are, so that the former can decide a block's parameters. The arguments taken so far are checked before later ones only where the next step depends on them: at a producer, or at a head of unknown type that occurs in their types.

A parameter applied to an argument is a function unless something before said that it returns a block:

```ral
{ |f| let b = f $[1]; return $b }               # f : U (Int -> F_p α)
{ |f| let h = !$f; let b = h $[1]; return $b }  # f : U (F_p (U (Int -> F_p α)))
{ |f| let h = !$f; let b = f $[1]; return $b }  # the same f: `!$f` told what it is
```

### 19.6 Binding, sequencing and recursion

`bind(C)` is read off the type of a right-hand side when its check is finished.

| Resolved head of `C` | Binder's type | Action |
| --- | --- | --- |
| `A -> D` | `U (A -> D)` | run `susp(M)` |
| `F_w Unit` | `String` | run `⌈M⌉`, which captures |
| `F_p A` | `A` | run `M` |
| `F_ν A`, `ν` free | `A` | `ν := p`; run `M` |
| `χ` | `α`, fresh | `χ ≐ F_p α`; run `M` |

```text
Γ ⊢c M ⇝ M' : C    bind(C) = (A, action)    ⊢p q : A ⇒ Δ    σx = Gen(Δ(x))    Γ, {x : σx} ⊢c N ⇝ N' : D
--------------------------------------------------------------------------------------------------------- Let
Γ ⊢c M to q. N ⇝ action(M') to q. N' : D

Γ ⊢c M : F_ε A    Γ ⊢c N : C
------------------------------ Seq
Γ ⊢c M ; N : C
```

`Gen` is the generalisation of §18.5. A `;` element's value is discarded and never captured; it must be a returner, and what it writes goes to the current standard output. A sequence whose last element is a function is that function.

The choice sees every constraint checked before the binding and none after it: a later use never turns a run into a capture, and a use that runs the same computation as a command disagrees with the binding, which the refusal then cites.

```ral
let g = { |f| if true { !$f } else { echo a }; let y = !$f; return $y }  # y captures
let g = { |f| let y = !$f; if true { !$f } else { echo a } }             # refused
map { |f| let x = !$f; return $x } [{ echo a }]                          # [a]: x captures
let h = { |f| let x = !$f; return $x }; map $h [{ echo a }]              # refused
```

A `!{…}` in a value position is a hoisted bind and captures by the same rule. `_` is a pattern like any other, not a discard: `let _ = cmd` captures and drops. A redirect takes the output away, so `let saved = to-json 1 > f` binds `()`.

```text
susp(M to q. N)        = M to q. susp(N)
susp(M ; N)            = M ; susp(N)
susp(force (thunk N))  = force (thunk susp(N))
susp(N)                = return (thunk N)                     (any other N)

Γ ⊢c M : F_w Unit
------------------------- Capture      ν fresh                ⌈M⌉ = capture M to y. prim decode y
Γ ⊢c capture M : F_ν Bytes
```

The *spine* of a computation is the path that `susp` follows: the rest of each `to` and `;`, and the inside of a block forced in place. The computation at its end is the *tail*. A function tail is thus suspended where the binding is, while the prefix of the spine, the hoisted forces among it, runs once, at the binding. A tail that is an `if`, `case`, application, forced variable or command is suspended whole, so its head is resolved and its effects run at each application.

```ral
let add = { |a b| return $[$a + $b] }
let f = !{ echo hi; add $[1] }               # prints hi here; f is { add $[1] }
let g = !{ fail [status: 1, message: boom]; add $[1] }   # fails here
```

```text
Γ, x1 : U C1, ..., xn : U Cn ⊢c Mi : Ci        (each i, the xi monomorphic)
--------------------------------------------- Rec
Γ ⊢c letrec {xi = Mi} in xj : Cj
```

A member's text shows arrows and producers through its parameters, `let`s, sequences, `if` and `case` arms and the blocks it returns; a form that is a returner by its rule, such as a `try` or a `within`, shows a producer whatever its parts. Every member is told them all before any member is checked, and the members of a group are checked in the order written. A call among members therefore splits between `App` and `App-U` where the callee's text does. Members are generalised together after all are checked.

### 19.7 Branching

A written arm is its body; a named arm is `force f`. `J` is the *join*: the expected type if there is one, otherwise a fresh `χ`. Arms are checked in source order, each against `J`, after its parameters, so a later arm sees what the context and the earlier ones decided.

```text
Γ ⊢v V : Bool    Γ ⊢c M : J    Γ ⊢c N : J
------------------------------------------ If
Γ ⊢c if V M N : J

Γ ⊢v V : Variant(`l1 : A1, ..., `ln : An, ρ)    Γ ⊢c Mi : Ai -> J
(Γ ⊢c N : Variant(`l1 : A1, ..., `ln : An, ρ) -> J)?
---------------------------------------------------------------- Case     ρ = · without N
Γ ⊢c case V [`li: Mi (, _: N)?] : J
```

`case` first equates the scrutinee with `Variant r`, then `r` with the row of the arms' tags at fresh payload types, closed unless there is a `_:`. So a tag the arms miss, and an arm for a tag that a closed scrutinee can't carry, are both refused. With `_:` the arms extend a fresh tail, and `N` takes the whole variant: a miss hands on the scrutinee itself. An open scrutinee row may gain a label it wasn't seen to construct.

A command and a value producer don't join, even where the value is text. A free producer of `()` joins either; one that a `let` has fixed to `p` can't join a command:

```ral
if $c { hostname } else { echo b }                        # Command
try { fetch } { |e| return 'none' }                       # refused if fetch is a command
let twice = { |f| let _ = !$f; !$f }
if $c { twice { return () } } else { echo a }             # refused
```

A binding inside an arm sees only what precedes it. In `` case $v [`d: { |_| let y = !$c; echo $y }, `b: { |_| !$c }] `` the `let` commits `c` to a value before the second arm says it is a command, and the `case` is refused. In `let x = if $c { echo hi } else { () }` the else arm unifies as a command, and where it is taken the binding captures `""`.

A join's refusal blames the later arm against the earlier ones, or, where the expected type had already fixed the value's constructor, the arm against that type.

### 19.8 Scopes, guard and workers

Every body and handler below is a returner. Three take arguments: a `try`'s handler what was caught, `guard`'s body what was acquired, and its release that and how the body ended.

```text
Γ ⊢o O : within    Γ ⊢v V : U (F_ε A)            Γ ⊢o O : grant    Γ ⊢v V : U (F_ε A)
------------------------------------- Within     ------------------------------------ Grant
Γ ⊢c within O V : F_ε A                          Γ ⊢c grant O V : F_ε A

Γ ⊢v V1 : U (F_p A1)    Γ ⊢v V2 : U (A1 -> F_ε A)    Γ ⊢v V3 : U (A1 -> ExitCase Unit -> F_ε' B)
------------------------------------------------------------------------------------------------ Guard
Γ ⊢c guard V1 V2 V3 : F_ε A

(Γ ⊢v V0 : List B)?    Γ ⊢v V : U (F_ε A)    Γ ⊢v W : U (A' -> F_ε A)
--------------------------------------------------------------------- Try      B : numeric; A' = Int with V0, else Error
Γ ⊢c try V0? V W : F_ε A

Γ ⊢v V : U (F_ε A)
--------------------------- Audit      ν fresh
Γ ⊢c audit V : F_ν (Report A)

(Γ ⊢v V0 : String)?    Γ ⊢v V : U (F_ε A)        Γ ⊢v V : U (F_ε A)
----------------------------------------- Spawn  ------------------- Gather
Γ ⊢c spawn V0? V : F_ν (Handle_ε A)   ν fresh    Γ ⊢c gather V : F_ε A

ExitCase A = Variant(`ok : A, `err : Error, `exited : Int, `stopped : Cause, ·)
Report A   = Record(outcome : Variant(`ok : A, `err : Error, ·), trail : List Observation, ·)
```

`Error` is the closed record of §7.1:

```text
Error = Record(frame : String, message : String, site : Record(script : String, line : Int, col : Int, ·), status : Int, ·)
```

The two parts of a `try` join as the arms of §19.7 do, at a returner.

`Cause` is the variant of the causes of a stop (§7.5), and `Observation` the record of §13.2.

`guard`'s acquisition goes through `bind` first: where it is a command, `thunk ⌈force V1⌉` takes its place and `A1` is `String`. The release's value is dropped; its type and grade join nothing.

`Γ ⊢o O : within` holds if each option has its type:

| Option | Type |
| --- | --- |
| `dir` | `String` |
| `env` | `Map String` |
| `handlers` | `Map (U (List String -> F_w Unit))`; a written map is checked entry by entry |
| `handler` | `U (String -> List String -> F_w Unit)` |

A handler's type depends neither on its name nor on what `Σ` says of it. It is never captured, and installing it trusts it (§10.4). The rc's `handlers:` is checked in the same way, and a manifest's `` `handlers `` entry as a whole map (§24.2, §25.2).

`audit` doesn't take on its body's grade: `audit { grep -c ERROR app.log }` has type `F_ν` of a report whose value type is `Unit`, not `F_w Unit`. What the body writes goes on to standard output and is noted in the trail.

The handle of `spawn` keeps the body's grade, and `await` and `race` give it back, so `let x = await $h` binds what a command wrote. `watch` returns a `Handle_p A`.

The prelude's `each` runs a body of either grade and drops its value; the callbacks of `map`, `fold`, `filter`, `sort-list-by`, `cross`, `par` and the step of `fold-lines` require `p`.

`Γ ⊢o O : grant` holds if each option has its type. `allow` and `deny` are written tables, each field optional: `read` and `write` are lists of places (§12.2), `run` of targets (§12.3), and `net`, `gpu`, `editor` and `shell` of tags (§12.5, §12.6). The elements of these lists are values of closed variants, each with `` `any `` among its tags. `env` is a list of `String` (§12.6a).

### 19.9 Calls

A call whose head is a bound name or a value (§17.2) is the application of `force`, by §19.5, and takes no spread. Every other head is carried by `exec`. A bare one has one *class*, decided by `Σ` alone; a handler doesn't change it (§6.3).

```text
class(c) = row(σ)        c is a builtin value of Σ, of scheme σ
         | base(g)       Σ declares c as a base command whose arguments pass the gate g
         | external      otherwise
```

The calls that `exec` carries are:

```text
class(c) = base(g)    Γ ⊢a a⃗ : g                   class(c) = external    Γ ⊢a a⃗ : word
------------------------------------ Base          -------------------------------------- Program
Γ ⊢c exec c a⃗ : F_w Unit                          Γ ⊢c exec c a⃗ : F_w Unit

Γ ⊢v V : String    Γ ⊢a a⃗ : word
------------------------------------ Caret
Γ ⊢c exec ^V a⃗ : F_w Unit

class(c) = row(σ)    σ ⊑ U (A1 -> ... -> An -> C)    Γ ⊢v Vi : Ai   (i ≤ m)
--------------------------------------------------------------------------- Row      m ≤ n
Γ ⊢c exec c V1 ... Vm : Am+1 -> ... -> An -> C
```

A row's arguments are positional and take no spread. A boundary row is saturated or η-expanded where it is checked, and carries its sealed type. Arguments past `n` are applied by `App-U` to what the row returns, and are refused where the row can't return a block. A base command and an external take any number of arguments.

```text
Γ ⊢v V : A    g admits A                        Γ ⊢v V : List A
------------------------ Arg                    ------------------- Args
Γ ⊢a V : g                                      Γ ⊢a ...V : g
```

The gate `word` admits the heads of the kind `scalar`, and `word?` every head but `Unit`. `echo` has the gate `word?`; a guest's `apt` and `apt-get` have `word`. A handler over a name changes neither.

The gate of a single argument is judged when the whole unit has been checked, on its final type. It constrains no variable: an argument whose type is still a variable, such as a function's parameter, is judged as the call runs. The elements of a spread are also judged as the call runs; an empty spread has none.

Rows end as their declared types say:

- the encoders, `help`, `explain`, `clear` and `reset` in `F_w Unit`, once applied to all their arguments;
- `await` and `race` at the grade of the handle;
- boundaries in `F_p`;
- `fail`, `raise` and `exit` at every grade;
- `warn` and the other rows in a returner with a fresh grade.

As a handler or a host sees it, every base command and every program is `List String -> F_w Unit`.

### 19.10 Redirects, pipelines, abbreviations and modules

```text
Γ ⊢v V : α (α : scalar) for each operand V of R    Γ ⊢c M : F_ε A    ε' = a fresh ν if R has a target for stdout, else ε
--------------------------------------------------------------------------------------------------------------------- Redirect
Γ ⊢c redirect M R : F_ε' A
```

The operands are checked before `M`. The same applies to `exec h a⃗ R`, on the type of `exec h a⃗`. A redirected computation is a returner: a function that still waits for arguments is refused. Stdin and stderr redirects and `2>&1` leave the grade alone, and no redirect changes `A`.

```text
Γ ⊢c Mi : F_εi Unit     (1 ≤ i < n)     Γ ⊢c Mn : F_εn A     no Mi (i > 1) binds stdin at its root
------------------------------------------------------------------------------------------------- Pipe
Γ ⊢c M1 | ... | Mn : F_εn A
```

A stage *binds stdin at its root* if, after its binds and sequences, its tail is an `exec` or a `redirect` with a `<` or `<<`. A read redirected deeper inside a stage is allowed. No rule reads two stages at once.

```text
---------------------------- Abbrev      ν fresh
Γ ⊢c abbrev root s : F_ν String

· ⊢ P ⇒ x1 : σ1, ..., xn : σn, the public names    σi ⊑ Ai
---------------------------------------------------------- Use      ν fresh
Γ ⊢c use P : F_ν (Record(x1 : A1, ..., xn : An, ·))
```

Both payloads exclude `Unit`, so `ν` is `p`. A module is checked in the empty context, so under `Σ` alone, and its public names are those that don't start with `_`, each with its last definition.

### 19.11 Units

```text
--------- End      Γ ⊢c M : F_ε A    Γ ⊢ P ⇒ Δ
Γ ⊢ · ⇒ ·          -------------------------- Run
                   Γ ⊢ M ; P ⇒ Δ

Γ ⊢c M : C    bind(C) = (A, action)    ⊢p q : A ⇒ Δ1    σx = Gen(Δ1(x))    Γ, {x : σx} ⊢ P ⇒ Δ2
------------------------------------------------------------------------------------------------ Define
Γ ⊢ let q = M ; P ⇒ {x : σx}, Δ2
```

`Define` binds as `Let` does, and so its phrase runs `action(M)`. The result of a `Run` phrase is never captured. A session's unit starts from the schemes that earlier units stored.

A unit is checked in one pass, and then finished:

1. The deferred gates of §19.9 are judged.
2. If there is no error, the three refusals of §18.7 judge public definitions.
3. If there is still none, each definition's scheme is stored, and each boundary's type is sealed on its call.

The last phrase of a file that a host loads is checked against the options table of its form (§21.5; §24.2; §25.2).

## 20. The machine

### 20.1 States

```text
u, v ::= () | Bool(b) | Int(z) | Float(d) | String(s) | Bytes(bs) | List(v⃗) | Map({si ↦ vi}) | Variant(`l, v)
       | Thunk(M, γ) | Builtin(c) | Handle(t)
X    ::= error e | exit z | stop k
o    ::= v | X

κ ::= • | (□ · v) :: κ | φ^ψ :: κ
φ ::= to q. N, γ | seq N, γ | try v? u | acquire u2 u3 | guard u3 v | cleanup o
    | cap snk | redir ts | dir s | audit tr | gather G
```

A configuration is `⟨M, γ, ψ | κ ; S⟩`, a computation closed by its environment, in a dynamic context `ψ`, over a stack, or `⟨κ ; S⟩ ⊳ o`, an outcome on its way down. A rule of the second kind is called a *return* if `o` is a value and a *break* if it is `X`. `ψ` is what a computation inherits from whoever runs it, and the shell state `S` is what a program can change and leave changed:

| Component | In | Holds |
| --- | --- | --- |
| `env` | `ψ` | the variables set over the host's |
| `handlers` | `ψ` | handler frames, the innermost first; each has named arms and perhaps a catch-all |
| `grants` | `ψ` | a list of layers |
| `in`, `out`, `err` | `ψ` | where the streams go |
| `scope` | `ψ` | where a stop is looked for |
| `group` | `ψ` | who owns a worker born here: a gather or the session |
| `dir` | `S` | the working directory |
| `trail` | `S` | a list of observations, or `off` |
| `held` | `S` | in a stage, the temporary files that its last act leaves to the pipeline, in order |

`ψ` also holds the innermost visible call, which places errors and observations (§7.1, §13.2). The rules, which carry no places, leave it out.

`ψ` is passed on as `γ` is, and a thunk carries `γ`, never `ψ`. A rule that changes `ψ` does so for the computation that it steps to, and pushes no frame for the change. A frame `φ^ψ` keeps the `ψ` in force where it was pushed, and its rule runs in that one; an argument `□ · v` keeps none. So a change of `ψ` ends where a value or a break reaches the frame beneath it.

Each thread has its own `ψ` and `S`. Files and processes are the world's, which all threads share, and stand in no rule. Only `Thunk` carries an environment, restricted to what its computation mentions; lists, maps and variants hold evaluated values. Records and maps are one carrier. `Builtin(c)` is a native entry and carries no arguments. `⟦V⟧γ` is the value of a term: a literal denotes itself, a variable is looked up in `γ` and then in `Σ`, `thunk M` is `Thunk(M, γ)`, and a collection evaluates its parts.

Evaluation starts from a checked unit. No frame checks a returned value against a type, and the checks that remain are for facts that are dynamic: a missing key, a bound, an option's value, a failure of the system, a stop, an exit status. A `case` needs no such check. A tail call still takes its caller's remaining arguments, and a host that applies a value supplies all of them. A builtin is, to a program, a block like any other.

A stop also names the scope it struck, or none if the run's own output lost its reader; the rules leave that out, and only `verdict` reads it (§20.8).

`⟨v, ψ | κ ; S⟩` abbreviates `⟨force x, {x ↦ v}, ψ | κ ; S⟩`: it runs the block `v`. `ψ[out ↦ …]` is `ψ` with that component replaced, likewise `S[…]`, and `⟦R⟧γ`, `⟦O⟧γ` have the values of the terms in `R` and `O`.

### 20.2 Rules for all computations

```text
⟨M, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ stop k         if M is no lambda, and k is the strongest cause that strikes ψ.scope   (Poll)
⟨(□ · v) :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S⟩ ⊳ X                                                              (Pass-arg)
⟨φ^ψ :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S⟩ ⊳ X            φ one of  to q. N, γ,  seq N, γ                       (Pass)
⟨• ; S⟩ ⊳ o                                  final
```

Every computation but a `lambda` polls once before its rule; a builtin polls again as it runs, and what waits or writes polls as it does. A run, a worker and a stage poll once more as they end. A stop found then takes the place of a value. It also takes the place of an error, or of a stop, that doesn't outrank it (§20.8). It never takes the place of an `exit`. External children are torn down and reaped before a stopped computation returns. An error that breaks through a `to` or `seq` whose remainder is written in the program is marked as having abandoned a tail (§7.7).

The stack is bounded, by 100 000 frames unless the run says otherwise (§21.2), and so are the lengths of `ψ.handlers` and `ψ.grants`, each by its length as the machine began plus that limit (§7.4). A rule that finds no room fails with an error before it has the effect that its frames, arguments or layer answer for. `guard` asks for three frames at once, and the arguments written at a builtin's own call take none. Machines nest, for `use` and for builtins that call a block back, at most 24 deep in one thread.

A panic runs no rule, and no `guard` releases. Each machine that it passes restores the `ψ` and the directory that it began with, unlinks its staged files and stops its gathers' workers. A trail is open or closed as the machine found it, under the same policy, and what an open one observed stays.

### 20.3 Binding, application, branching

```text
⟨return V, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ ⟦V⟧γ                                                          (Return)

⟨force V, γ, ψ | κ ; S⟩ ⟶ ⟨M, γ', ψ | κ ; S⟩            if ⟦V⟧γ = Thunk(M, γ')                    (Force)
⟨force V, γ, ψ | (□ · v1) :: ... :: (□ · vn) :: κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ o
                                                         if ⟦V⟧γ = Builtin(c), n = arity(c),
                                                            run(c, v⃗, ψ, S) = o ; S'                (Builtin)

⟨M V1 ... Vn, γ, ψ | κ ; S⟩ ⟶ ⟨M, γ, ψ | (□ · ⟦V1⟧γ) :: ... :: (□ · ⟦Vn⟧γ) :: κ ; S⟩           (App)
⟨lambda x. M, γ, ψ | (□ · v) :: κ ; S⟩ ⟶ ⟨M, γ, {x ↦ v}, ψ | κ ; S⟩                                (Beta)

⟨M to q. N, γ, ψ | κ ; S⟩ ⟶ ⟨M, γ, ψ | (to q. N, γ)^ψ :: κ ; S⟩                                   (To)
⟨(to q. N, γ)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨N, γ, γ', ψ | κ ; S⟩    if match(q, v) = γ'                      (Bound)
⟨(to q. N, γ)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S⟩ ⊳ error e        if match(q, v) fails                     (No-match)

⟨M ; N, γ, ψ | κ ; S⟩ ⟶ ⟨M, γ, ψ | (seq N, γ)^ψ :: κ ; S⟩                                        (Seq)
⟨(seq N, γ)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨N, γ, ψ | κ ; S⟩                                                   (Next)

⟨letrec {x⃗ = M⃗} in xj, γ, ψ | κ ; S⟩ ⟶ ⟨Mj, γ, γ', ψ | κ ; S⟩                                    (Rec)
                                                         where γ'(xi) = Thunk(letrec {x⃗ = M⃗} in xi, γ) for each i

⟨if V M N, γ, ψ | κ ; S⟩ ⟶ ⟨M, γ, ψ | κ ; S⟩            if ⟦V⟧γ = Bool(true)                      (If)
⟨if V M N, γ, ψ | κ ; S⟩ ⟶ ⟨N, γ, ψ | κ ; S⟩            if ⟦V⟧γ = Bool(false)

⟨case V [`li: Mi (, _: N)?], γ, ψ | κ ; S⟩ ⟶ ⟨Mj, γ, ψ | (□ · v') :: κ ; S⟩   if ⟦V⟧γ = Variant(`lj, v')   (Case)
⟨case V [`li: Mi, _: N], γ, ψ | κ ; S⟩ ⟶ ⟨N, γ, ψ | (□ · v) :: κ ; S⟩         if v = ⟦V⟧γ = Variant(`l, _),
                                                                                   `l no `li        (Case-rest)

⟨prim op a⃗, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ δ(op, ⟦a⃗⟧γ)                                              (Prim)
⟨abbrev root s, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ String(place(root, ψ.env)/s)   error e if there is no such place   (Abbrev)
```

A `lambda` with no argument on top of the stack, and a value that meets one, are unreachable on checked core and break with an error. No frame lies among a function's arguments, since the bodies that `try` and the other forms run are returners.

```text
match(_, v) = {}
match(x, v) = {x ↦ v}
match([q1, ..., qn], List(v1, ..., vn)) = match(q1, v1), ..., match(qn, vn)
match([q1, ..., qn, ...x], List(v1, ..., vm)) = match(q1, v1), ..., match(qn, vn), {x ↦ List(vn+1, ..., vm)}     m ≥ n
match([l1: q1, ..., ln: qn], Map({..., li ↦ vi, ...})) = match(q1, v1), ..., match(qn, vn)
```

`match` fails for a list of any other length, a missing field, or a failing part, and binds nothing if it fails.

`δ` gives the result of a primitive, or an error:

| `op` | Result | Error |
| --- | --- | --- |
| `+` `-` `*` `/`, unary `-` | the number; `/` on `Int` rounds towards 0 | an `Int` past 64 bits, a `Float` past its range, a divisor 0 |
| `%` | the remainder, with the sign of the left operand | as `/` |
| `<` `>` `<=` `>=`, `==` `!=`, `not` | a `Bool` (§4.10) | none |
| `render` | the text of one interpolated part | none |
| `concat` | the parts in order | none |
| `decode` | less one final LF or CRLF | not UTF-8 |
| `proj l`, `update` | the field; the record with those fields replaced | none |
| `index n` | the element, from 0 | past the end |
| `lookup` | the entry | no such key |
| `list` | the parts and spreads, in order | none |
| `map` | the entries in order; a later spread or entry replaces an earlier one | two *written* entries, computed keys equal |

`place(root, env)` is the directory that `~` or `xdg:NAME` names in `env` over the host's variables. `Abbrev` joins that directory and `s` by one `/`.

### 20.4 Calls

`resolve(h, ψ)` is the first of these that holds, for `h` a bare `c`:

1. `row c`: `c` is a builtin value of `Σ`.
2. `arm v u⃗ hs`: a frame of `ψ.handlers` handles `c`: the innermost with an arm named `c`, or, if `c` is no base command, with a catch-all. `v` is the arm, `hs` the frames outside that one, and `u⃗` what the arm takes besides the argument list: nothing, or `String(c)` for a catch-all.
3. `base c`: `c` is a base command of `Σ`.
4. `program c`.

`resolve(^V, ψ)` is `program s`, where `s` is the string `⟦V⟧γ`, and an error if `s` is empty; a `~` or `xdg:NAME` path is an `abbrev` already hoisted (§17.2). In the rules `v⃗ = ⟦a⃗⟧γ`, with the elements of a spread list in its place, and `text(v⃗)` is their texts. A *word* is a value that the gate `word` admits (§19.9), whose text has no NUL. A base command *admits* `v⃗` if every `vi` is a word, where its gate is `word`, and if no `vi` is `()`, where it is `word?`. The redirect operands are evaluated to text before the head is resolved.

```text
⟨exec h a⃗ R, γ, ψ | κ ; S⟩ ⟶ ⟨Builtin(c), ψ' | (□ · v1) :: ... :: (□ · vn) :: κ' ; S'⟩             (Call-row)
     if resolve = row c, c no boundary, open(⟦R⟧γ, ψ, κ, S) = ψ' ; κ' ; S'

⟨exec h a⃗ R, γ, ψ | κ ; S⟩ ⟶ ⟨κ' ; S''⟩ ⊳ o                                                       (Call-boundary)
     if resolve = row c, c a boundary, open(⟦R⟧γ, ψ, κ, S) = ψ' ; κ' ; S', run(c, v⃗, ψ', S') = o ; S'',
        where a value is admitted at the type sealed on this call (§18.7), and o is an error if it doesn't fit

⟨exec h a⃗ R, γ, ψ | κ ; S⟩ ⟶ ⟨v, ψ'[handlers ↦ hs] | (□ · u⃗) :: (□ · List(text(v⃗))) :: κ' ; S'⟩      (Arm)
     if resolve = arm v u⃗ hs, c is a base command that admits v⃗, or no base command and every vi is a word,
        open(⟦R⟧γ, ψ, κ, S) = ψ' ; κ' ; S'

⟨exec h a⃗ R, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ error e                                                      (Arg-refuse)
     if resolve = arm v u⃗ hs or base c, and the condition on v⃗ of (Arm) or (Base) fails

⟨exec h a⃗ R, γ, ψ | κ ; S⟩ ⟶ ⟨κ' ; S''⟩ ⊳ o                                                       (Base)
     if resolve = base c, c admits v⃗, open(⟦R⟧γ, ψ, κ, S) = ψ' ; κ' ; S', run(c, v⃗, ψ', S') = o ; S''
```

A program call is one step: no frame of it lies on the stack.

```text
⟨exec h a⃗ R, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ o                  if resolve = program s                    (Program)
```

where `o` is the first of these that applies, and `S'` is what the world and the trail have become:

1. an error if the grant refuses `s`; the refusal is noted;
2. an error with status 127 or 126 if there is no such program or it is no executable file;
3. an error if some `vi` is no word;
4. an error from a target of `R` that can't be opened;
5. the ending of the process, which starts with `R` opened: `()` if it exits 0, else an error, which a failure to start it is too, or a stop (§7.4). `R` is then committed, or held as (Hold) says (§20.5), if the ending is a value, and aborted otherwise; a failed commit is the outcome.

With a trail open, a program that the grant didn't refuse is recorded with its ending and the copies of its output, but not with what went to a redirect (§13.2).

`run(c, v⃗, ψ, S)` is what a builtin does in `ψ`, with `S` its state (§15). It polls first. `fail [status: z, message: s]`, with `z` from 1 to 255, ends in an error with that status and message, at the innermost visible frame; `raise e` raises the closed error record `e` as it stands; `exit z` ends in `exit z` (§7.3).

### 20.5 Redirects and capture

`open(R, ψ, κ, S)` first refuses two targets for stdout and stderr that are one regular file. It then opens stdin, stdout and stderr in that order, and gives `ψ'`, which is `ψ` with the new streams, `(redir ts)^ψ :: κ` and `S`, where `ts` are the opened targets; an empty `R` gives `ψ`, `κ` and `S`. If a target can't be opened, those opened before are aborted, and the rule that asked goes to `⟨κ ; S'⟩ ⊳ error e` instead, where `S'` is `S` with these noted. A `>` over a regular file, or over none, writes a temporary file; every other target streams (§9.6).

```text
⟨redirect M R, γ, ψ | κ ; S⟩ ⟶ ⟨M, γ, ψ' | κ' ; S'⟩        if open(⟦R⟧γ, ψ, κ, S) = ψ' ; κ' ; S'      (Redirect)

⟨(redir ts)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S'⟩ ⊳ v            κ a stage's, of seq (return V) and dir s alone   (Hold)
⟨(redir ts)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S'⟩ ⊳ v            commit(ts, S) = S', without failure             (Commit)
⟨(redir ts)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S'⟩ ⊳ error e      commit(ts, S) = S', first failure e             (Commit-fail)
⟨(redir ts)^ψ :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S'⟩ ⊳ X            abort(ts, S) = S'                               (Abort)

⟨capture M, γ, ψ | κ ; S⟩ ⟶ ⟨M, γ, ψ[out ↦ snk] | (cap snk)^ψ :: κ ; S⟩     snk a new buffer          (Cap)
⟨(cap snk)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S⟩ ⊳ Bytes(snk)      error e if it lost any bytes                   (Cap-return)
⟨(cap snk)^ψ :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S⟩ ⊳ X                                                              (Cap-break)
```

(Hold) applies in the stack of a stage, where `κ` holds nothing but `seq (return V)` and `dir s` frames. `S'` is `S` with the temporary files of `ts` added to `S.held`, each with the site and principal of its opening, and the rest of `ts` committed. (Commit) and (Commit-fail) apply where (Hold) does not.

`commit` renames each temporary file over its destination in order, up to the first failure, and drops those after it; streamed targets it leaves as they are. `abort` drops the temporaries. Each notes a write per target, except the null device. `Cap-return` ignores `v`. `Cap-break` drops the buffer, so a capture that does not become its value commits nothing; an error halting through it records how many bytes were dropped. A buffer keeps 16 MiB and counts the rest, and the body runs on. Everything that the body writes goes to the buffer: a command's output, every statement of an arm that stands in for a command, a pipeline's final stage.

### 20.6 Failure and release

```text
⟨try V0? V W, γ, ψ | κ ; S⟩ ⟶ ⟨⟦V⟧γ, ψ | (try v? ⟦W⟧γ)^ψ :: κ ; S⟩                                (Try)
     where v = ints(⟦V0⟧γ) if there is a V0, each from 1 to 255
⟨try V0 V W, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ error e           ints(⟦V0⟧γ) is no such list            (Try-refuse)
⟨(try v? u)^ψ :: κ ; S⟩ ⊳ error e ⟶ ⟨u, ψ | (□ · u') :: κ ; S⟩                                      (Catch)
     where u' = e with no v, and u' = Int(status(e)) if v holds it
⟨(try v? u)^ψ :: κ ; S⟩ ⊳ o ⟶ ⟨κ ; S⟩ ⊳ o                (Catch) does not apply                    (Try-pass)
```

`ints(v)` is the list of integers that the elements of `v` are or, being text, spell (§7.2); it is undefined if one spells none.

The handler runs over `κ`, so its own failure isn't caught by its `try`. Standard output and error stay live in a `try`, which captures neither. A handler is applied to `u'` by the same rules as any block; with no `v`, `u'` is the error record, and with an empty `v` nothing is caught.

`shield(sc)` is the scope `sc`, shielded (§7.6): a stop strikes it only when the cleanup grace has passed since the stop landed, but an abort of the root strikes it at once.

```text
⟨guard V1 V2 V3, γ, ψ | κ ; S⟩ ⟶ ⟨⟦V1⟧γ, ψ[scope ↦ shield(ψ.scope)] | (acquire ⟦V2⟧γ ⟦V3⟧γ)^ψ :: κ ; S⟩    (Guard)
⟨(acquire u2 u3)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨u2, ψ | (□ · v) :: (guard u3 v)^ψ :: κ ; S⟩                     (Acquired)
⟨(acquire u2 u3)^ψ :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S⟩ ⊳ X                                                    (Not-acquired)
⟨(guard u3 v)^ψ :: κ ; S⟩ ⊳ o ⟶ ⟨u3, ψ[scope ↦ shield(ψ.scope)] | (□ · v) :: (□ · end(o)) :: (cleanup o)^ψ :: κ ; S⟩
                                                                                                    (Release)
⟨(cleanup o)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S⟩ ⊳ o                                                        (Released)
⟨(cleanup o)^ψ :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S⟩ ⊳ X                                                        (Not-released)

end(v) = Variant(`ok, ())           end(error e) = Variant(`err, e)
end(exit z) = Variant(`exited, Int(z))   end(stop k) = Variant(`stopped, k)        k as its tag (§7.5)
```

No poll comes between an acquisition and the installation of its release. A stop that landed in the acquisition is met at the body's first poll, so the release runs and the body does not. Both shields share the same grace.

### 20.7 Scopes

```text
⟨within O V, γ, ψ | κ ; S⟩ ⟶ ⟨⟦V⟧γ, ψ' | κ ; S⟩                          O names no dir            (Within)
⟨within O V, γ, ψ | κ ; S⟩ ⟶ ⟨⟦V⟧γ, ψ' | (dir S.dir)^ψ :: κ ; S[dir ↦ s]⟩  O's dir names s          (Within-dir)
     where ψ' is ψ with env overlaid by ⟦O⟧γ's and its handlers as a new innermost frame, and s is the directory
     that O's dir names under ψ and S
⟨within O V, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ error e       O's dir is empty, no directory, or refused, which S' notes;
                                                      or O's env is one that §10.3 refuses
⟨(dir s)^ψ :: κ ; S⟩ ⊳ o ⟶ ⟨κ ; S[dir ↦ s]⟩ ⊳ o                                                  (Restore)

⟨grant O V, γ, ψ | κ ; S⟩ ⟶ ⟨⟦V⟧γ, ψ[grants ↦ layer(⟦O⟧γ, ψ, S) :: ψ.grants] | κ ; S⟩            (Grant)
⟨grant O V, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ error e          O names what §12 refuses

⟨audit V, γ, ψ | κ ; S⟩ ⟶ ⟨⟦V⟧γ, ψ | (audit S.trail)^ψ :: κ ; S[trail ↦ []]⟩                      (Audit)
⟨(audit tr)^ψ :: κ ; S⟩ ⊳ o ⟶ ⟨κ ; S'⟩ ⊳ Map({outcome ↦ u, trail ↦ S.trail})                     (Report)
⟨(audit tr)^ψ :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S'⟩ ⊳ X                          X an exit or a stop
     where S' = S[trail ↦ tr ++ S.trail], and off ++ tr' = off; in (Report), o = v and u = Variant(`ok, v),
     or o = error e and u = Variant(`err, e)
```

`layer(⟦O⟧γ, ψ, S)` reads the places of the options under `ψ` and `S`. An exit or a stop through `audit` builds no report; the observations stay in the outer trail.

### 20.8 Threads

A gather `G` keeps its children in the order of their birth; each has a scope of its own, below the gather's.

```text
⟨gather V, γ, ψ | κ ; S⟩ ⟶ ⟨⟦V⟧γ, ψ[group ↦ G] | (gather G)^ψ :: κ ; S⟩      G new and empty     (Gather)
⟨(gather G)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S'⟩ ⊳ v          every child not yet claimed ends in a value   (Join)
⟨(gather G)^ψ :: κ ; S⟩ ⊳ v ⟶ ⟨κ ; S'⟩ ⊳ X          the first that doesn't ends in X; the rest are stopped   (Join-break)
⟨(gather G)^ψ :: κ ; S⟩ ⊳ X ⟶ ⟨κ ; S'⟩ ⊳ X          every child not yet claimed is stopped        (Halt)
```

In (Join), (Join-break) and (Halt), `G` closes first, so no later birth joins it; last, ral waits up to one grace for the stopped children to end. `S'` is `S` with the children's trails added. To join a child is to wait for it, polling, to claim it, and to replay what it wrote to the current streams; so the one that broke is replayed, and one that is stopped is not, even if it had ended well. A replay that can't be written is a break as well, and so is the replay of a stream from which the child's buffer dropped bytes.

```text
⟨spawn V0? V, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ Handle(t)                                              (Spawn)
     beside a new thread, worker t, whose configuration is ⟨⟦V⟧γ, ψt[group ↦ G'] | (gather G')^ψt :: • ; St⟩, G' new and empty
     ψt is ψ with in empty, out and err buffers of t's, a new scope below ψ.group's and group ↦ session;
     St is S with trail ↦ [] if ψ.group isn't the session and S has a trail, else off
     S' has t among the children of ψ.group; if that is the session, S' notes the birth
⟨spawn V0? V, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S⟩ ⊳ error e      a bad title, none where the host wants one, no seat for a worker, or ψ.group closed
```

A worker stopped by a cancel or a deadline from inside the session ends in an *error*, with status 143 or 124 (§7.5); every other stop is its end as it stands. Claiming a worker is done by builtins (§11.3).

```text
⟨M1 | ... | Mn, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ o                                                   (Pipe)
     where threads run ⟨Mi, γ, ψi | • ; Si⟩ to their ends oi,
     ψi is ψ with in the pipe from i-1 and out the pipe to i+1, and a new scope below ψ.scope; ψ1 has ψ's in, ψn has ψ's out;
     Si is S with trail ↦ [] unless off, held ↦ [];  S' is S with their trails added, in the order of the stages,
     and then hi = Si.held settled: h1 ... hn in order, by commit while verdict(o1, ..., on) and every commit before
     are values, else by abort;  o is the verdict, or the first failed commit in its place;
     but if κ is as in (Hold) and the verdict a value, h1 ... hn are added to S.held instead
⟨M1 | ... | Mn, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ error e
     if some Mi, past the binds of its arguments, is a call of a program that is missing or refused, which S' notes
        (a ^ head that those binds make is none);
     no stage starts, and none of its arguments is computed
⟨M1 | ... | Mn, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ verdict(X, o1, ..., oi)
     if stage i+1 can't be started, for X: those that were started are torn down, to their ends o1 … oi,
     and those after it never start
```

Stages are launched in order, with a poll before each. A stage that exits, or ends in a stop that the pipeline did not deal it, or panics, tears the others down.

`verdict(o⃗)` is the break that ranks highest, the earliest among equals:

```text
reader gone, dealt by a pipeline  <  error  <  exit  <  stop: reader gone < interrupted < cancelled < timed out < terminated < aborted
```

The second `reader gone` is that of the run's own output (§7.5). A stop that this pipeline itself dealt is not counted. The pipeline deals one to a stage that writes after its reader has ended, and in tearing down for another stage's exit or stop. If nothing counts, the verdict is the stop for which the pipeline was torn down, or else the value `on`. Of `Si` only the output and the trail come back: a stage's `cd` is its own.

### 20.9 Units and modules

A session's configuration is `⟨P, γ ; S ; v⟩`, `v` the last phrase's value. A run gives each of its phrases one `ψ`.

```text
⟨let q = M ; P, γ ; S ; u⟩ ⟶ ⟨P, γ, match(q, v) ; S' ; ()⟩     if ⟨M, γ, ψ | • ; S⟩ ends as ⟨• ; S'⟩ ⊳ v
⟨M ; P, γ ; S ; u⟩ ⟶ ⟨P, γ ; S' ; v⟩                           if ⟨M, γ, ψ | • ; S⟩ ends as ⟨• ; S'⟩ ⊳ v
⟨P, γ ; S ; u⟩ ends in X, with γ and S as they are then           if its first phrase does, or if X is the error of a pattern that doesn't match
⟨·, γ ; S ; u⟩ ends in u

⟨use P, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ Map({x ↦ γ'(x) | x public in P})   if ⟨P, {} ; S ; ()⟩, run in ψ, ends with γ' and S'   (Use)
⟨use P, γ, ψ | κ ; S⟩ ⟶ ⟨κ ; S'⟩ ⊳ X                                  if it ends in X, with S'
```

A unit starts with `u = ()`. Before its first phrase it admits the undecided session data it uses (§18.7), or refuses with no phrase run; admitting forces no thunk and claims no handle. A batch run is a gather: `ψ.group` is a new `G`, and the unit's last value or its break then meets the frame `(gather G)^ψ0`, where `ψ0` is `ψ` with the group `session` (§20.8). The bindings that the phrases before a break made stay in the session; a module's are its own. A module's `cd` moves its importer, since `S` goes on.

# Part III. The `ral` program

The `ral` program decides where source comes from, prepares a session, reports what went wrong, and turns the result into a process exit status. Another host may do these differently (§27).

## 21. Invocation

Every invocation reads ral syntax, `-c` included: a caller that expects POSIX needs `ral-sh` (§26). On Unix, `ral` refuses a setuid invocation (effective and real user ids differ) before it does anything else, argument parsing included, with status 125.

### 21.1 Which source runs

| Given | Runs |
|---|---|
| a script path | the script |
| `-c CODE` | `CODE` |
| `-s` | standard input, as a batch |
| `-i` | the interactive shell |
| none of these | the interactive shell if standard input is a terminal, else standard input as a batch |

A script path or `-c` takes precedence over `-s` and `-i` (but see `-i --check`, §21.3); `-s` takes precedence over `-i`.

A program read from standard input has consumed that stream to its end before it starts, so a later read of standard input finds nothing. A script and `-c` leave standard input to the program.

How the command line divides:

- After `SCRIPT`, every token is an argument of the script, even one that begins with `-`.
- `--` before the script path ends the options.
- A lone `-` names a file of that name; it does not mean standard input.
- In `-c CODE [ARG …]`, `CODE` is the whole source and every later token is an argument, `--` included.
- Options come before `-c`. In a cluster of short options put `c` last (`-ec`, `-lc`): text written after `c` is the source, so `-ce` runs `e`.

The arguments are what `args` returns (§14.1). An argument that is not UTF-8 is refused with status 125. So is a path of a script, module, startup file or plugin that is not UTF-8, and the refusal names it.

### 21.2 Flags

| Flag | Meaning |
|---|---|
| `-l`, `--login` | a login session (§23.1) |
| `-i`, `-s` | as above |
| `--norc`, `--noprofile` | skip every startup file (§23.1) |
| `--editor minimal\|readline` | the line editor (§23.3) |
| `--recursion-limit N` | the recursion limit (§7.4) |
| `--capabilities FILE[,FILE…]` | restrict the session by capability profiles (§21.5); may be repeated |
| `--check` | check the program and do not run it; with `-i`, against the interactive shell (§21.3) |
| `--audit` | print the run's report as JSON (§21.4) |
| `--pretty` | indent that JSON; only with `--audit` |
| `-e`, `-u` | accepted with no effect, for tools that pass shell flags blindly |
| `-h`, `--help`, `-V`, `--version` | print and exit with status 0 |

`-i`, `-s`, `-l`, `-e`, `-u`, `--norc` and `--noprofile` may repeat. `--audit` and `--check` need a script or `-c`: a bare interactive or standard-input invocation refuses them. `--recursion-limit` and `--capabilities` apply to every kind of invocation. A wrong command line prints a usage message and exits 125.

### 21.3 Batch runs and `--check`

A batch run parses, elaborates and type-checks the whole program, and only then runs it; there is no way to run without the check.

`--check` starts the engine as a run does: it applies the capability profiles and `--recursion-limit`, links modules under the same read authority, and offers the same builtins. It does not run the program or the bodies of its modules. It is therefore not an effect-free look at the source: the profiles are evaluated.

The builtins offered are a batch run's. `-i --check` offers the interactive shell's instead, which adds the `_ed-*` editor builtins that plugins use; it reads no startup file. Without `-i`, such a name is an external command.

A batch run's standard output and standard error are ordinary byte streams. Its final value is not printed, and is no pipe protocol (§9.1).

### 21.4 `--audit`

```text
ral --audit script.ral
ral --audit --pretty -c 'echo hello'
```

The run records everything, as `audit` does (§13), and prints one JSON object on fd 2 when it has ended. The object has two fields. `outcome` is how the whole command-line dispatch ended, and `trail` is its flat list of observations, in settlement order.

`outcome` is one of:

- `` `ok value `` or `` `err record ``, for an evaluated program;
- `` `exited n ``, `` `stopped cause `` or `` `panic text ``;
- `` `static [rendered: String, status: Int] ``, for a refusal before evaluation;
- `` `checked ``, with no payload, for a successful `--check`.

This is not the report of the `audit` form, whose outcome is only `` `ok `` or `` `err ``. It adds no status field; the process's status is the one the run would have had without `--audit`.

The JSON favours legibility over round-trip fidelity:

- `Bytes` become strings, by lossy UTF-8 conversion;
- `()` becomes `null`, and a variant becomes an object with `tag` and, where it has one, `payload`. A `()` payload is left out, so a successful run that returns `()` reads `{"tag": "ok"}`;
- a block or handle in the final result reads as its placeholder variant (§7.8).

For example:

```text
$ ral --audit -c 'echo a; exit 7'
a
{"outcome":{"tag":"exited","payload":7},"trail":[]}
```

Compact mode writes one document and a newline; `--pretty` writes the same data indented. The program's output is not suppressed: fd 1 stays its standard output and its own writes to fd 2 stay its standard error. So the JSON shares fd 2 with the program's bytes and with any `RAL_TIMING` lines, and fd 2 is not promised to be a stream of JSON alone.

`--audit` prints only the report, never a separate diagnostic. The exception is a script or profile that cannot be read, or a profile that is refused: that gets its diagnostic and no report. Otherwise the report carries the explanation:

- a runtime error's is in `` `err ``;
- a parse, elaboration or type refusal carries the rendered diagnostic and status in `` `static ``, and the trail keeps what checking observed (a module read denial is stamped at its `use`).

Because `--audit` reads output through pipes, a program that asks what its standard output is may act otherwise.

### 21.5 Capability profiles

A capability profile is an ordinary `.ral` file that ends in `grant`'s options, written out:

```ral
# read-only.ral
return [
    allow: [
        read:  [`cwd .],
        run:   [`name git, `name rg],
        shell: [`chdir],
    ],
    deny: [net: [`any]],
]
```

```text
ral --capabilities read-only.ral script.ral
ral --capabilities base.ral,offline.ral script.ral
```

Each profile is a regular file, which is parsed, checked, run and decoded. It is checked against the builtins and the prelude, and runs under them: it sees no rc or session bindings. Its value is its last phrase. It may `use` modules. Its `let`s stay its own, a `cd` in it or a worker it spawns ends with it, and it reads none of the program's input.

The options are those of `grant`, each optional, under the rule for written options (§10.1). The last phrase, reached through any `let`s and `;`, must be one of:

- a record literal whose keys are all written (its values may be computed), with or without `return`;
- `()`, which sets nothing; a bare `return` reads as `()`.

A file with no phrase, empty or only comments, is refused (T0077), since it would restrict nothing. So is any other last phrase, such as a bound record, a spread, a map, a block or a `let`, since it hides which keys the profile states.

A value that only running can judge, a path or a name (§12.1), is refused when it is decoded. A refusal, by the checker or at decoding, refuses the whole profile: the session does not start, and the program does not run.

Every profile is resolved against the home and working directory in force when profiles load. A relative profile path names a file in the directory `ral` was started in, even when a startup file has moved since.

Each profile is its own permanent layer on the session's grant stack. The layers stand side by side: the session may do what every one of them admits. So their order says nothing, listing one twice changes nothing, and none narrows another. A later `grant` nests inside every profile and can narrow what they admit, never widen it.

Profiles still bear on each other here:

- A profile that leaves writing at `` `any `` is still held, as it loads, against what the others let be written (§12.2).
- Each reads by its own `run` alone (§12.3).

### 21.6 The environment

ral seeds the environment at boot. Inherited values win. For a variable the host does not bind:

- `PATH`, `TERM` and `LANG` take a default;
- `HOME`, `USER` and `SHELL` come from the host alone, and where the host has none the variable stays unbound, so `~` is then an error naming `HOME`, never a directory;
- an unbound `LOGNAME` takes `USER`'s value;
- on Windows, `USERPROFILE` stands in for an unbound `HOME`.

ral also increments `SHLVL`, sets `OS_NAME`, `OS_ARCH` and `OS_FAMILY`, and keeps the terminal and multiplexer variables it recognises.

ral reads the environment as text. A variable whose value is not UTF-8 is absent from `env` and from ral's own lookups, and reaches child programs with its bytes untouched. At startup ral warns when `PATH` or `HOME` is set but not UTF-8, since command search or `~` cannot use it. `PWD` and `OLDPWD` are ral's (§10.2).

Two variables change how `ral` itself behaves.

- `RAL_INTERACTIVE_MODE` is read at startup and is `auto` (the default), `minimal` (also `dumb` and `plain`) or `full`; §23.3 says what each does. An unknown value is read as `auto`. The interactive shell warns of it, and a batch run does not.
- `RAL_TIMING`, when present, prints the phases of a batch run and their times on standard error.

### 21.7 Exit status

A run exits with the status of its ending (§7.4). An unhandled error prints its diagnostic first (§22). A program refused by syntax or type, and an unreadable script or `--capabilities` file, exit 125 with the reason (for a wrong command line see §21.2). A panic of ral prints its message. A script's workers count too (§11.4).

## 22. Diagnostics

`ral` reports parse, type and runtime failures on standard error. A diagnostic is never a payload and never pipeline traffic.

A source-aware diagnostic has a stable code, the source name with the range underlined, a message and a label, and, where they help, a second range and a help text. The codes say which stage spoke:

| Code | Stage |
|---|---|
| `L…` | lexer |
| `P…` | parser |
| `E…` | elaboration |
| `T…` | type checking |
| `R…` | runtime |
| `U…` | a module that cannot be linked |

Parsing stops at its first error. Elaboration reports every error of a source at once, in source order, before any type is checked, and type checking after it does the same. A type error is reported before any of the program runs. A runtime failure keeps the innermost source position it has while it unwinds, and code from another file is diagnosed against that file. Positions are given in characters. Where a range cannot be placed in the file it came from, ral prints the code, message and help without a caret.

A type error is placed as near its cause as the source allows. In a table or list written out, as the options of `grant` are, it stands at the entry that is wrong. The report follows these rules too:

- A refused argument is told by the name of its parameter, with the place that made the parameter's type what it is.
- An error on a name that was bound to a call returning `()` says so.
- What a refused definition binds may have any type, so one mistake is not reported again at each use.

```text
$ cat d.ral
echo a
fail [status: 3, message: boom]
$ ral d.ral
a
[R0001] Error: boom
   ╭─[ /home/you/d.ral:2:1 ]
   │
 2 │ fail [status: 3, message: boom]
   │ ───────────────┬───────────────
   │                ╰───────────────── here
───╯
```

When the whole program is one command and the failure stays in its text, the diagnostic is compact, since pointing back at the only line says nothing:

```text
error: boom
hint: REPAIR
```

The `hint:` lines appear only where the error carries hints or advice (§7.7). A stop, and a worker's `timed-out` or `cancelled` error, add the status: `error: interrupted (exit status 130)`.

Programs of more than one command, startup files, handlers and other stored sources use the source-aware form.

Colour is presentation. It is off where the terminal cannot show it or the usual no-colour conditions apply.

A confined command that fails can get a hint from the platform:

- On macOS the hint is drawn from the sandbox's own denial records, read from a bounded log window that begins just before the spawn; a descendant's records are not included. It lists at most three distinct records, each giving the operation and what it names:
  - a path, fully resolved, so that a symlink in a granted directory does not make the link's own directory enough;
  - a program;
  - or a service, with the base profile's reason for withholding it where one is recorded.

  One sentence then says which part of a grant withholds a path, a program, the network, the GPU or a service.
- On Linux x86-64 and aarch64, a command killed by `SIGSYS` or exiting 159 gets the list of calls the seccomp filter kills and why, the foreign system-call ABIs among them. The hint rests on the ending alone: it names no particular call, and an ordinary program can exit 159.
- On Windows a command that ends with an access-denied code gets a hint that a filesystem access was refused. Windows keeps no log that names the path.

Where a script's `#!` interpreter is what a grant withholds, the hint says so and names the clause that would admit it.

## 23. The interactive shell

Editing, history, completion and plugins are the `ral` program's alone (§27.2). It installs the `_ed-*` builtins before it checks a startup file or a line, so the checker sees exactly what the session can run.

The shell reads lines until the parser has a complete program, joining them with newlines, and runs the result as one top-level run of the ordinary evaluator. Abandoning a continuation discards the whole partial input. A parse, type or runtime error is reported and the next prompt is shown. `exit` ends the session with its status.

### 23.1 Startup

`-l`, `--login`, or on Unix an `argv[0]` whose basename starts with `-`, asks for a login session. It affects only an interactive one: `ral -l -c CODE` and `ral -l SCRIPT` are ordinary batch runs and read no startup file.

On Unix a login session first runs `/bin/sh -l`, which reads `/etc/profile` and `~/.profile`, and adopts the environment it reports:

- new and changed variables are set, and removed ones unset;
- `SHLVL`, `PWD`, `OLDPWD` and `_` are ignored as that shell's bookkeeping, and so is an entry without a name, such as `=x=y`;
- a variable whose name is no identifier, such as `a.b`, is never taken as removed, since `/bin/sh` may not pass it on;
- a profile's umask and resource limits are not adopted; the rc's `umask:` and `limits:` set them.

On any failure ral warns and keeps the environment it started with, so a broken profile still leaves a shell. What installers write only to `~/.zprofile` or `~/.bashrc` is not seen. Windows adopts nothing.

Then every interactive session:

1. reads the rc (§24);
2. reads `plugins.ral` (§25.2);
3. applies the command line's `--recursion-limit`, then `--capabilities` profiles (§21.5);
4. runs the rc's `startup` block, if it sets one.

Startup files are trusted setup, so they run before the profiles, which then cap the rest of the session, the `startup` block included. The command line's `--editor` and `--recursion-limit` win over the rc's settings. `--norc`, also `--noprofile`, skips the login environment, the rc and `plugins.ral`.

A read, parse, type or runtime failure in a startup file, a refused setting or a refused manifest is reported and does not stop the shell from starting. A refused rc sets nothing, and the shell starts with defaults. Ctrl-C ends the startup file that is running and no more, as a failure of it; in a `--capabilities` profile it ends the session, which must not run without one. `exit` in a startup file ends the session with its status; in the `startup` block it does not, since there it is a fault of a hook.

### 23.2 Display

After a line that returns, what is printed depends on the result:

- `()` prints nothing.
- `Bytes` are written as they are.
- Any other value is printed after the value prefix, `=> ` by default, in yellow where colour is supported. A `String` alone prints as its text, and a number alone as its digits. Every other value prints in ral's own syntax.

A value in ral's syntax is laid out to the available width, with long lists and deeply nested collections cut short and marked. Inside another value a string is quoted as source (§4.3), as are `Bytes`, read as lossy UTF-8, and each number stands in its own `$[…]`: `` [name: 'web', ports: [$[80], $[443]], state: `up $[3]] ``.

So where nothing is cut, a list, record, map or tag made of numbers, `Bool`s, `()`, strings and more of the same prints as one word of ral that evaluates to that value, every `Float` bit for bit. A non-empty map prints, and so pastes back, as a record. Consequently two values do not paste back: a list of maps with different keys, and decoded data that mixes types in one list or map.

Only a result itself is printed whole. A `String` or `Bytes` inside a list, map or tag loses its middle past 72 characters, to a mark that counts what was left out, unless the mark would be longer.

A list of two or more records with one field sequence prints one record a line, each field padded to its column, unless a field holds a newline. So a `workers` result reads as a table and still pastes back.

The session also binds `TERMINAL`, a record of `Bool`s that say what the terminal can do (`stdin-tty`, `ui-ansi-ok`, `ui-hyperlinks-ok`, `ui-clipboard-write-ok`, and so on). A script has no such binding.

### 23.3 The two line editors

| Editor | What it does |
|---|---|
| `minimal` | the terminal's own line input, with a `> ` continuation prompt; no raw mode, completion, editor keys, suggestions or highlighting |
| `readline` | the default: history, completion, vi or emacs editing, plugin keys, suggestions and highlighting |

`--editor` chooses, then the rc's `editor:`, then `readline`. The terminal is stronger than the choice. Each of these forces `minimal`: a standard input or output that is not a terminal, `RAL_INTERACTIVE_MODE=minimal`, or `TERM=dumb` (unless the mode is `full`).

A dumb terminal is sent no title unless the mode is `full`. A terminal title `ral: <directory>` is set before each prompt where the terminal takes one.

### 23.4 Completion

The full editor completes variables, names in command position, and paths.

- It reaches inside an open `$[…]` and inside the splice that an open `"…"` ends with.
- A quoted word completes as a path; a `"…"` that holds a splice is offered nothing.
- Variables come from live non-private bindings.
- Command candidates also include installed builtins, handlers, executables on `PATH`, and the working directory's subdirectories, offered with a trailing `/`.
- At the head, a path that needs quoting is written after `^`, as `^'./my tools/'`. After `^`, the only names offered are those of programs, on `PATH` or bundled, beside the subdirectories.
- Relative paths are read against ral's working directory.

A candidate matches by prefix, ignoring case unless the typed text has a capital. Candidates that extend the typed text are listed alphabetically. Only when no candidate in the whole request does so is matching fuzzy, best first. Names in scope are read at each Tab; the executables found on `PATH` are remembered for a minute, for that `PATH` and directory.

Tab inserts the only candidate, or the longest common start of all when that is longer than what was typed. Otherwise it lists the candidates above the prompt, in columns, one screenful at most, and says how many it left out. It asks no question and does not page, so signals and workers' output are not held up while a line is edited.

### 23.5 History

History is kept in ral's state directory, `$XDG_STATE_HOME/ral/history`, normally `~/.local/state/ral/history`; a host with no state directory keeps none. An input, without the spaces at its ends, is appended as it is entered, before it runs, and the file is never rewritten. So a killed session loses nothing and concurrent sessions do not erase one another.

A session starts from the last megabyte of the file and sees no other session's later entries. An input that repeats the last one it knows is omitted. If the file cannot be read, ral says so and the session keeps its history to itself; if it cannot be written, ral says so once and still tries each input. The file holds one entry a line, with `\` written `\\` and a newline `\n`; ral creates it readable by its user alone.

### 23.6 Keys at the prompt

Ctrl-C abandons the whole current input, continuation lines included, and shows a fresh prompt without waiting for Enter, in both editors on Unix. In the full editor Ctrl-D on an empty prompt ends the session, and on a non-empty line deletes. Ctrl-C while a command runs interrupts it (§29.4). On Unix, Ctrl-Z has no visible effect (§29.4).

## 24. The rc

The host files are the rc, the plugins file (§25.2) and a capability profile (§21.5). Each ends in a value of a declared table. The rc, its `limits:` and `theme:`, the plugins file and a plugin manifest are *total*: every key is present, so a table is a closed record type and its value may be computed. `grant`'s options, `within`'s, and `grant`'s `allow:` and `deny:` are *partial*: a key left out means something, so the table is written, never computed (§10.1).

The rc is the first of these that exists:

1. `$XDG_CONFIG_HOME/ral/rc`, normally `~/.config/ral/rc`;
2. `~/.ralrc`.

One that exists but cannot be read is reported, and no other is tried. If neither exists, ral writes a documented skeleton at the first path, if nothing stands there, and says so.

```ral
let work = '/srv/work'
return [
    umask: `inherit,
    limits: [open-files: `inherit, core-bytes: `inherit, stack-bytes: `inherit],
    env: [:, EDITOR: 'vim', PAGER: 'less'],
    prompt: `set { return "!{abbreviate-home !{cwd}} ❯ " },
    handlers: [:, ll: { |args| ls -lh ...$args }],
    edit-mode: vi,
    bell: false,
    editor: readline,
    recursion-limit: `set $[1024],
    startup: `set { echo 'ready' },
    theme: [value-prefix: `set '⇒ ', value-color: `set cyan],
]
```

### 24.1 The keys

The rc's type is the closed record of the eleven keys below, and there are no hidden defaults: the skeleton writes each at its empty value. A *setting* is `` [`inherit: Unit | `set: A] ``: `` `inherit `` keeps what ral or the system already has, and `` `set v `` overrides it.

| Key | Type | Empty value | Meaning |
|---|---|---|---|
| `umask` | setting of `String` | `` `inherit `` | the process umask, 1 to 4 octal digits at most `0777`, e.g. `` `set 0022 ``; applies to ral's own creations and to every child |
| `limits` | table of settings of `Int` | each `` `inherit `` | `open-files`, `core-bytes`, `stack-bytes`: a soft limit for children, non-negative and no greater than ral's hard limit; ral's own limits do not change, and a grant's limits win |
| `env` | `Map String` | `[:]` | variables to export; nothing is converted, so a number held in a variable goes through `str`; `PWD`, `OLDPWD` and the names and values that §10.3 refuses refuse the rc |
| `prompt` | setting of `{Returns String}` | `` `inherit `` | a block that returns the prompt; `` `inherit `` keeps ral's |
| `handlers` | `Map {[String] → Command}` | `[:]` | command handlers (§10.4); `let`s above the `return` hold their lexical values |
| `edit-mode` | `String` | `emacs` | `emacs` or `vi` |
| `bell` | `Bool` | `false` | the line editor's bell |
| `editor` | `String` | `readline` | `minimal` or `readline` |
| `recursion-limit` | setting of `Int` | `` `inherit `` | `` `inherit `` keeps `--recursion-limit`, else the default; the limit is §7.4's |
| `startup` | setting of a block `{Returns[ν] A}` | `` `inherit `` | a block run once after the configuration is applied (§23.1) |
| `theme` | table of settings of `String` | each `` `inherit `` | `value-prefix` (default `"=> "`) and `value-color` (`black`, `red`, `green`, `yellow` (default), `blue`, `magenta`, `cyan`, `white` or `none`) |

Windows accepts `` umask: `inherit `` and a `limits:` of all `` `inherit ``, and refuses any actual setting.

### 24.2 How the rc is checked

The rc's last phrase may be any expression of the rc's type. It is checked through binds, `;`, every arm of `if`, `case`, `try` and `exits`, and the bodies of `guard`, `within`, `grant` and `gather`, each against the rc's type. A record literal at a tail, or `()`, is checked key by key. This changes where an error is reported and never what is accepted:

| Fault | Reported as |
|---|---|
| an unknown key | T0076, naming the nearest key |
| a key written twice | E0007 |
| missing keys, `()` or an empty file | one T0081 naming them all, with a hint that supplies their empty values |
| a last phrase that is a top-level `let` | T0077 |

A tail that is not written, such as `return $cfg` or `return [...$base, bell: true]`, is met with the rc's type as a whole. A nested total table may be computed, as in `limits: $limits`. A written one, or `()`, is checked key by key: `limits: ()` is one T0081 naming its three keys. A clash is worded by the innermost key whose value clashed: a nested table by its own keys, a setting by its tags.

A value is also refused in these cases:

- A value of another type than §24.1's table states, such as a `prompt:` block that takes a parameter, is refused before the rc runs.
- A record at `handlers:`, where a map belongs, is refused with the map spelling, as in `within` (§10.1).
- Domains a type cannot state (octal masks, positive limits, colour names and reserved variable names) are refused when the rc's value is read.

The rc is judged whole before anything is committed: it is run and its settings decoded, and only then are they installed. An rc that fails or is refused sets nothing and publishes no `let`. An accepted rc publishes its top-level `let`s, with their types, as session bindings. Effects before a runtime failure, an `exit` or a refusal are not undone.

The prompt block's writes are captured, so they never reach the terminal. A prompt that fails is reported and replaced by `❯ `. Plugin `prompt` hooks then transform the prompt (§25.4).

## 25. Plugins and the editor

A plugin is a module (§14.2). By convention it exports `plugin`, which is a function from its options to its manifest, or the manifest itself where it takes none. By the same convention every other top-level name, its imports' included, begins with `_`. Nothing enforces the convention: ral knows a plugin only through the manifest's type, the hook events and the plugins file.

```ral
# hello.ral
let _change = { |[line: [left: l]]|
    if $[$l == ''] { [] } else { [`ghost ' …'] }
}

let plugin = { |options|
    let key = fold { |_ o| case $o [`key: { |k| $k }] } ctrl-t $options
    [
        name: hello,
        adds: [
            `handlers [:, hi: { |args| echo 'hello' ...$args }],
            `buffer-change $_change,
            `key [
                key: $key,
                guard: `always,
                handler: { |[line: l]| [`edit [...$l, left: "$l[left]hello"]] },
            ],
        ],
    ]
}
```

### 25.1 The manifest

A manifest is a total table (§24):

```text
[name: String, adds: [Add]]

Add = [ `handlers: Map {[String] → Command}
      | `key: [key: String, guard: [`always: Unit | `when: String],
               handler: {[line: Line, key: String, mode: Mode, keymap: Keymap] → Returns[ν] [Next]}]
      | `buffer-change: H | `complete: H | `pre-exec: H
      | `post-exec: H | `chpwd: H | `prompt: H ]

H = {P → Returns[ν] R}        the event fixes the payload P and the result R (§25.4)
```

`adds:` lists what the plugin adds: command handlers, a keybinding, or a hook on one of six events. A tag may be listed any number of times. A plugin that adds nothing writes `adds: []`.

Only the grades are free in this type. One instance of the manifest's type serves every element of `plugins:`. So two handlers of one event whose grades are fixed, one to a command and one to a value, clash (§19.8); ending the command handler in `return ()` lets them share a list. Nothing else is free: were a hook's result free, two plugins that are each valid could clash when listed together.

A type error inside a plugin's code is the module's, reported at its `use`. A manifest written inside a plugin's function is not checked against the manifest's type in the plugin's file. The function's type is met with it where the plugins file applies the function, and a wrong manifest is reported at its `plugins:` element.

**Options are a list of tags**, as `adds:` is. The function folds over the list from its defaults with a `case` of one arm per option, so an option left out keeps its default and `[]` keeps all. The `case` is closed, so a misspelled or unknown option is refused statically where the function is applied. An option may hold a block.

### 25.2 The plugins file

`<config>/ral/plugins.ral`, beside the rc's XDG path, is a host file of one key, `plugins`, a list of manifests. It links each plugin with `use` and configures it by applying its function:

```ral
let p = use plugins/shipped.ral
let [plugin: _hello] = use 'plugins/hello.ral'
return [plugins: [
    !{$p[zoxide] [`key alt-z]},
    $p[autosuggestion],
    !{_hello []},
]]
```

`shipped.ral` is an ordinary module that exports each plugin ral ships under its name; ral knows nothing of it.

The file is read after the rc is applied, so it sees the rc's `let`s and `env:`. Its own `let`s stay its own. Absent, it means no plugins, and ral neither creates it nor says anything. `--norc` skips it; a refused rc does not.

A relative path in it is read against its own directory. Resolution, check-time grants, cycles, depth and module errors are `use`'s (§14.3). A `_` name stays out of `help`. A computed or conditional list is ordinary ral.

A written list without a spread is checked element by element against one instance of the manifest's type, so a wrong manifest is reported at its element. A literal manifest is checked key by key, and a written `adds:` entry by entry. A clash is worded by what clashed:

| What clashed | Worded by |
|---|---|
| an event's payload or result | the events |
| a `` `key `` entry | the binding's form |
| a `` `handlers `` entry | the handler map |
| a missing key | the key, with its empty value where it has one |
| an unknown key or tag | the nearest within two edits |
| a value or element that is no manifest | what it is |

### 25.3 Installing

A plugin's top level runs at its `use`, and its function runs when the file's last phrase is evaluated. Then every manifest is judged in list order, reading the session only:

- no session handler (the rc's `handlers:` entries included) and no earlier `` `handlers `` entry defines one of its command handlers;
- its key notations, sequences and guards are valid (§25.5);
- each command handler is a block, and each event's or binding's handler a block or a builtin of one parameter. The file's check stands for their types.

A failure refuses the whole file, naming its plugin: nothing is installed, ral says so, and the rc stands. `exit` ends the session. Otherwise the hooks and command handlers are committed together.

Where the session, after its capability profiles, lacks `editor` `` `read `` or `` `write `` (§12.6), the keybindings and the `buffer-change` and `complete` hooks are left out, and ral says so.

One plugin may be listed twice, say at two keys, unless its command handlers then clash. Plugins stay for the session; a new plugin needs a new session.

A plugin's command handlers are handlers (§10.4, §10.5). `explain name` still reports one that a binding hides, under `shadows:`.

### 25.4 Hooks

Every hook takes one argument, its event's payload, and returns its event's result: `pre-exec`, `post-exec` and `chpwd` receive one record each, not separate arguments. `adds:` tags the handler with the event, as in `` [`chpwd $h, `prompt $p] ``. The manifest's type fixes every payload and result, so an unknown event, a wrong arity, a read of a field the payload lacks and a result of another type are all refused before anything runs.

`Line` is `[left: String, right: String]`, the line split at the cursor. `Keymap` is `` `emacs `` or `` `vi ``.

| Event | Payload | Result | Runs |
|---|---|---|---|
| `buffer-change` | `[line: Line, old: Line, keymap: Keymap]` | `[Mark]`, what to draw on the line | after the text or cursor changes |
| `complete` | `[line: Line, at: Parsed, keymap: Keymap]`, `Parsed` as `_ed-parse` returns (§25.6) | `[Candidate]`: a non-empty list claims the word | when completion is asked, before the editor's own |
| `pre-exec` | `[src: String]` | `String`, the line to run | before a complete input is evaluated |
| `post-exec` | `[src: String, status: Int]` | `()` | after evaluation settles |
| `chpwd` | `[old: String, new: String]` | `()` | after an input line that leaves the working directory changed |
| `prompt` | the current prompt, a `String` | `String`, the next prompt | before each prompt |

`chpwd` hooks do not run where either directory's name is not UTF-8, and ral says so. A `cd` undone by a `within [dir: …]`, or `cd .`, fires nothing.

A `Mark` is one of:

- `` `ghost String ``: suggestion text shown after the line;
- `` `paint [start: Int, end: Int, style: Style] ``: covers the characters `start` to `end` of the whole line, counted as Unicode characters and clamped to the line.

`Style` is one of `` `command ``, `` `builtin ``, `` `prelude ``, `` `argument ``, `` `option ``, `` `path-exists ``, `` `path-missing ``, `` `string ``, `` `number ``, `` `comment ``, `` `error ``, `` `match ``, `` `bracket-1 ``, `` `bracket-2 `` and `` `bracket-3 ``. The marks of all hooks are taken together, in order: the last non-empty ghost shows, and a later paint covers an earlier.

An event may have any number of hooks, from one plugin or several. They run in plugin list order, and within a plugin in `adds:` order. A fault, a timeout, a stop or an `exit` (which ends no session from a hook) is attributed to `plugin 'name' hook 'event'`, and a key handler's to `plugin 'name' hook 'key ctrl-t'`. A failed hook is reported, and does not stop the later hooks or replace the command's status. A person's stop, as by Ctrl-C, ends the line: no later `pre-exec` hook runs, nor the line, nor `post-exec`.

- `prompt` hooks compose: each success feeds the next, and a failure leaves the prompt as it was. Their writes are captured. The faults of one render print together, once while they repeat.
- `pre-exec` hooks fold over the line: each receives what the previous one returned, and the last result is what runs. A hook that only observes returns its line, `{ |e| …; return $e[src] }`. A failed hook leaves the line as it was, so no hook can stop every line. A line is refused by rewriting it to a failing one, such as `"fail [status: 1, message: 'refused']"`, whose status reaches `post-exec` in the ordinary way.
- `post-exec`'s `src` is the line that ran.
- `complete` hooks do not run where the whole line fails to lex by the editor's rules. A `Candidate` is `[replacement: String, display: String]`: the source to insert and the text shown in the menu. The first hook in order that returns a non-empty list claims the word; its candidates are offered unfiltered and no later hook runs. A chosen candidate replaces the word from its start to the cursor, leaving what is to the right.

`buffer-change` and `complete` run on the editing path, so ral brakes each:

- A run over its budget (100 ms for `buffer-change`, 500 ms for `complete`) is a failure, as is a stop.
- Three failures in a row turn that hook off for the session, with a notice.
- A success starts the count again.

Both run aside, so nothing they do flows back into the session. What they or a `prompt` hook print is dropped.

### 25.5 Keybindings

A key handler receives `[line: Line, key: String, mode: Mode, keymap: Keymap]`: the line at the press, the binding's key notation, the editor's mode (`` `insert ``, `` `command `` or `` `replace ``; always `` `insert `` in emacs) and the keymap. It returns what the session does next, in order:

```text
Next = [`run: String | `edit: Line | `say: String]
```

- `` `run src `` runs `src` as an input line: shown after the prompt, recorded in history and passed through `pre-exec` and `post-exec`.
- `` `edit line `` opens the editor on `line`.
- `` `say text `` prints `text` above the prompt. Those directly behind an `` `edit `` print above the line it opens.

A list with no `` `run `` and no `` `edit ``, `[]` among them, gives the line back as it was. The session holds one queue of these, and a new list goes in front of it.

- A failed `` `run `` does not stop what follows.
- A Ctrl-C, in a line, in a hook the line fires or at the editor, drops every queued `` `run `` and keeps the rest.
- A handler that fails or is stopped drops every queued `` `run `` and keeps the rest too. It leaves the line as it was and prints its fault; its other effects stay.

What a worker prints while a key's handler runs lands above the next prompt.

A key notation is one or more chords separated by white space:

```text
notation := chord (white-space+ chord)*
chord    := (modifier '-')* key        each modifier at most once, any order
modifier := ctrl | alt | shift
key      := one character | f1…f12 | space | tab | enter | escape | up
          | down | left | right | home | end | delete | backspace
```

A modifier counts only while something follows its dash, so `ctrl--` is ctrl with `-`. `shift` applies to keys that are not characters; for a character the shifted character is itself the key, so `A` and not `shift-a`.

Some spellings are refused, each with a message naming the spelling to use:

- `ctrl` with an uppercase letter, which a terminal cannot tell from the lowercase one;
- `ctrl-h`, `ctrl-i`, `ctrl-m`, `ctrl-[` and `ctrl-space`, which a terminal sends as backspace, tab, enter, escape and `ctrl-@`;
- a control character written as the key.

A sequence of several chords begins with `ctrl-x`, the prefix the editor leaves free.

Reserved, alone or in a sequence:

- Ctrl-C and Ctrl-D with no other modifier;
- the editor's own keys: `ctrl-j`, `shift-enter` and `alt-enter`, which insert a newline, and `ctrl-g` and `ctrl-x ctrl-e`, which open the external editor.

A sequence that one of these begins, or that begins one of them, such as `ctrl-x` alone, is refused too, since the shorter would shadow the longer.

Bindings form one ordered table: plugin list order, then `adds:` order, then the editor's own action. Every binding states its `guard`; a missing one is refused statically. `` `always `` claims the keys unconditionally, and `` `when 'REGEX' `` only where the expression matches the text left of the cursor.

Every unmodified key but F1 to F12 has an editor action already and so needs `` `when ``. Modified chords and function keys may be `` `always ``. A binding that can never fire loads with a warning that names the binding claiming its keys first: an earlier `` `always `` binding on the same keys, or an `` `always `` binding on a proper prefix of its sequence.

The minimal editor runs no `buffer-change` or `complete` hook and no keybinding, and shows no suggestion or highlight. Command handlers and the `pre-exec`, `post-exec`, `chpwd` and `prompt` hooks work in both.

### 25.6 `_ed-*`

The `_ed-*` builtins are what a plugin asks of its session beyond what it is passed. They exist only in the interactive shell, and `help` hides them. Each needs the `editor` verbs of §12.6 that the table names, checked before its first effect. Where each works:

| Builtin | Where |
|---|---|
| `_ed-state` | in a plugin's hook and nowhere else; not in a worker or a pipeline stage |
| `_ed-tui` | where the run holds the terminal |
| `_ed-history`, `_ed-clipboard` | anywhere in the shell, but not in a worker or a pipeline stage |
| `_ed-parse`, `_ed-hyperlink` | anywhere in the shell |

| Builtin | Type | Does | Verbs |
|---|---|---|---|
| `_ed-history prefix limit` | `String → Int → Returns [String]` | history entries starting with `prefix`, latest first, once each; `0` is no limit | `` `read `` |
| `_ed-parse line` | `Line → Returns Parsed` | the simple command around the cursor | none |
| `_ed-state default updater` | `∀α:data. α → {α → Returns α} → Returns α` | read, transform, store and return the plugin's one cell | `` `read ``, `` `write `` |
| `_ed-tui block` | `∀α ν. {Returns[ν] α} → Returns String` | suspend the editor, run the block, return what it wrote on standard output | `` `tui `` |
| `_ed-clipboard text` | `String → Returns Bool` | copy to the system clipboard, natively when local and else by OSC 52; whether all of it landed | `` `write `` |
| `_ed-hyperlink uri text` | `String → String → Returns String` | an OSC 8 hyperlink where the terminal reads them, else `text` | none |

`Parsed` is `[before: String, current: Int, prefix: String, word: Line, words: [String]]`.

**State.** Each entry of `plugins:` has one state cell, shared by all its hooks, so two entries have two, even of one plugin. `default` is what the first call starts from. The cell holds first-order data, and every call checks what it holds against the type it is used at before `updater` runs (§9.4).

**Parsing.** `_ed-parse` uses the lexer, taking open strings and groups without adding closing characters. The simple command is bounded by `|`, `?`, `;`, newlines and braces. `Parsed` describes that command:

- `words`: its word texts;
- `current`: the index, from zero, of the first word the cursor lies in or touches;
- `before`: the source up to that word;
- `word`: that word as written, delimiters included, split at the cursor;
- `prefix`: on a word, the text of the last word lexed from the text left of the cursor, if that word starts where this one does, and else empty. At the line's end it is the whole word's text.

Where the cursor touches no word, `words` gains an empty word at `current`, `before` runs to the cursor, and `word` and `prefix` are empty.

Word texts and prefixes drop quote delimiters: single and hash quotes give their contents, and double quotes keep the written escapes and splices, unevaluated.

A fault only in the text left of the cursor leaves `prefix` empty. A fault in the whole line (a bad escape, an unfinished `$(…)`) leaves `words`, `prefix`, `before` and `word` empty and `current` zero.

**Terminal programs.** `_ed-tui` runs the block with its standard output captured, while a program in it uses the terminal. The block's value is ignored. The captured bytes are decoded as text, lossily, after one trailing LF or CRLF is removed; a lone CR stays. A failure of the block passes on, and output past 16 MiB is one. A cancelled picker says so by its status, which `exits` reads (§8.6): `exits [1, 130] { … } { |_| return [] }` around `fzf`.

`_ed-tui` works only in a run that may use the terminal, a key handler or an input line with its command handlers; elsewhere it fails: there is no terminal to lend.

Terminals differ: the clipboard may return `false`, a hyperlink may be plain text, and colour, suggestions and paints may be dropped. None of this changes what the language does.

## 26. `ral-sh`

ral is not POSIX-compatible. Registering `ral` as `$SHELL` can break `ssh host command`, `scp`, `rsync`, Git over SSH, editors, multiplexers and other programs that expect `$SHELL -c` to read POSIX syntax. On Unix, install `ral-sh` as the login shell instead. `ral-sh` is `ral` invoked by that name, a symlink beside it: `argv[0]` is the one thing a login shell's caller preserves.

Under that name `ral` reads no source before it chooses where to go. The first rule that matches the arguments after `argv[0]` applies:

| Arguments | Goes to |
|---|---|
| a cluster of short options with `c`, or anything that is neither such a cluster nor `--login` (a positional, `--`, `-`, a `--long` option) | `/bin/sh`, so `-lc …` and `-l script.sh` do |
| a cluster with `l` or `i`, or `--login` | `ral` |
| none, with standard input and output both terminals | `ral` |
| anything else | `/bin/sh` |

```text
/usr/local/bin/ral-sh -lc 'printf "%s\n" ok'   # /bin/sh
/usr/local/bin/ral-sh -l                       # ral
```

The `/bin/sh` branch passes the arguments on without requiring UTF-8 and replaces the process with `/bin/sh` itself, never searching `PATH`; if the invoked name began with `-`, `sh` is called as `-sh`. If it cannot, the status is 127 where there is no `/bin/sh` and 126 otherwise.

The `ral` branch does not exec: the same process goes on as `ral`, which sees the leading `-` itself, so a login through it adopts the POSIX environment as in §23.1. The setuid refusal applies first, under either name.

## 27. Other hosts

The language is the core builtins and the prelude; a host may install more names (§15.8). A portable program uses no such name without finding it.

### 27.1 What each host adds, bounds or refuses

| | `ral`, interactive | `ral`, script or `-c` | exarch | synod's guest (exarch's engine) | `exarch place engine` |
|---|---|---|---|---|---|
| `watch`, `surface` | yes | yes | no | no | no |
| `detach` (§11.7) | no | no | Unix | yes, in one shared cgroup (§30.2) | no |
| `_ed-*` | yes | no | no | no | no |
| `apt`, `apt-get` (§30.3) | no | no | no | yes | no |
| exarch's builtins and library | no | no | yes | yes | yes |
| `ask` | at the terminal | at the terminal | fails | fails | fails |
| live workers | unbounded | unbounded | 64 | 64 | 64 |
| an unclaimed result is kept | for the session | for the run | 256 calls | 256 calls | 256 calls |
| an unused top-level binding without a live handle is kept | for the session | for the run | 256 calls | 256 calls | 256 calls |
| `spawn` without a title | accepted | accepted | refused | refused | refused |
| grace for cleanup after a stop | 5 s | 5 s | 2 s | 2 s | 2 s |

Exarch's builtins are `exarch-surface`, `exarch-agents`, `exarch-board`, `exarch-schedules`, `exarch-pins`, `exarch-context`, `exarch-config`, `mcp-list`, `mcp-call`, `view-text`, `view-hash`, `edit-hash`, `edit-replace`, `grep-files`, `grep-hidden`, `find-files`, `explore-dir`, `exarch-look`, `exarch-give`, `skill` and `skill-list`, with a documented library written in ral. A portable script assumes none of them.

In exarch:

- a binding of 1 MiB or more draws a notice;
- each call has a wall-clock limit, after which it is a `timed out` stop;
- each call runs with `NO_COLOR`, and its observations keep no captured bytes;
- Ctrl-C or Escape is an interrupt while a request is active; while exarch is idle a key may close its interface instead.

The `watch` builtin is missing where a host captures each run's output and discards the sink with the run, since a worker cannot safely write to it (§11.7).

### 27.2 What `ral` alone promises

History, completion, terminal titles and the two editors; login environment and rc discovery; plugins and `_ed-*`; terminal signal handling and restoring the terminal after a crash are promises of the `ral` program, not of the language. A batch run or an embedding host may omit them all.

Builds may bundle utilities that act as external programs. The `coreutils` feature gives `ls`, `cat`, `wc`, `head`, `tail`, `cp`, `mv`, `rm`, `mkdir`, `sort` and related tools; Unix builds may add `id`, `kill`, `stat`, `tac`, `test` and `timeout`; separate features add `cmp`, `diff` and `rg`. They run as §6.5 says. The standalone `ral` build promises none of them; exarch enables them so that it stands alone. A tool a platform cannot run is absent rather than registered.

# Part IV. The platforms

A grant restricts what ral does itself and what the programs it starts do. §12 says what the fields mean; this part says who enforces them, and on what.

## 28. Who holds a grant

There are two enforcers. ral's own check judges what ral does itself, redirects, builtins, `cd` and globbing included, and runs on every host. The operating system's sandbox confines what a started program does for itself. ral cannot see inside a program, and a sandbox cannot confine what ral does in its own process.

| Subject | ral itself | Linux | Linux guest | macOS | Windows |
|---|---|---|---|---|---|
| `run`: a command ral starts | yes | and Landlock | and Landlock | and Seatbelt | ral alone |
| `run`: what a program starts in turn | cannot see it | Landlock | Landlock, also the read test | Seatbelt | **nobody** |
| files: ral's own operations | yes | | | | |
| files: a program's reads and writes | cannot see them | bubblewrap | **nobody** per grant | Seatbelt | path list |
| `net` | no network of its own | network namespace | network namespace | Seatbelt | path list |
| `gpu` | nothing to withhold | device nodes hidden | **nobody** | Seatbelt | **nobody** |
| `editor` | yes | | | | |
| `shell`: `chdir`, `detach` | yes | | | | |
| `env`: what ral hands on | yes | no sandbox needed | no sandbox needed | no sandbox needed | no sandbox needed |

`editor` and `shell` govern ral's own verbs; a program's own `chdir` and its own forks are not theirs. ral builds for Linux, macOS and Windows only.

`env` holds because ral builds the environment that it hands to a program. It does not hide a variable from a program that reads another process: on macOS any program of the same user can read the variables that any process was started with; on Linux a confined command sees no other process only where it has a pid namespace (§29.2), and ral opens nothing in `/proc` that no grant lists; on Windows what `setx` saved is open to all (§32.2).

In a guest, a grant's files hold against a program in two ways only. A projected command and its descendants may *execute* only what both `run` and the read region admit. From Landlock ABI 9 they reach a pathname Unix socket bound outside the command only by the rule of §12.4 (§30.1). Nothing else holds what a grant says of files against a program. The guest's topology, read-only mounts and Unix ownership and modes are the perimeter (§30.1). The host's network policy, not a grant, chooses where a guest's traffic may go.

A withheld GPU in a guest is enforced by nobody: the jail adds nothing for it, and the machine ral builds has no GPU device. On Windows the sandbox cannot withhold the GPU, so the launch goes on with the GPU in reach, and the grant exarch shows its agent says so.

### 28.1 When the sandbox is built

At each launch ral folds the grant stack into what the operating system is asked to hold: its files, `net`, `gpu` and, where the backend can, `run`. A grant that restricts only `run` is enough to build the sandbox where the backend can hold `run`, so on Linux and macOS a grant that narrows only which programs run is still held by the kernel. A guest jails every command, restricted or not.

A stack *restricts* when some layer denotes less than everything: programs other than every program less nothing, files other than all written with no denial, a withheld network or GPU, a verb withheld, or a variable withheld. A layer that restricts nothing (`[]`, a policy that denotes everything, or full `editor` and `shell` lists) changes no protection, and no judgment but what a nested grant reads by the programs it names (§12.3).

While a restriction is active, the loader variables `LD_PRELOAD`, `LD_AUDIT`, `LD_LIBRARY_PATH` and `DYLD_*` are removed from child environments. Beyond these, a grant filters only what `env` withholds (§12.6a). Confined Unix children also get resource limits; Windows confines a process tree with a Job Object.

### 28.2 What both enforcers hold

The sandbox holds a denial where the denied object was named and, on Linux and macOS, where it is at the launch (§12.2). On Windows it holds it where it is while the program runs (§32.2). In the sandbox too an exclusion beats every allowance: no backend makes an exception for a carrier, the dynamic linker or ral's own binary.

Under the pins of a `deny` (§12.4) the entries of a pinned directory stay writable. On Linux a pinned directory that has become a symbolic link since the grant was read refuses the launch, naming it.

No grant admits a write onto a binary that the sandbox pinned at startup: every bubblewrap on Linux (§29.1) and ral's own executable on Unix. The binary is judged by inode, so a hard link or a rename made since startup names it too. The refusal names the binary and is not a grant denial. Replacing such a file by rename is permitted, and the session keeps running the copy it pinned.

A `deny: [write: …]` takes writing and leaves reading and running:

| | Held by | Price or limit |
|---|---|---|
| ral's own check | position, name and object, as any denial (§12.2) | |
| Linux | a read-only bind wherever the sandbox would show the name writable, under the pins of §12.4 | a name absent at launch is not held (§29.2); a socket there can be connected to, except as §29.3 says |
| macOS | Seatbelt refuses writing, linking and the sockets there | |
| Windows | what is denied is listed as readable, where reading is given (§32.2) | a second hard link is not looked for where no written place meets the denial |
| Linux guest | ral's check, and the sockets as §30.1 says | |

### 28.3 What an allowance cannot take back

An allowance never withdraws write authority: ral does not freeze a directory that `run` admits against a broader written place that covers it. So a broad `write` over such a folder lets a child write programs there, which the user may later run from their own `PATH`, outside any sandbox. For example, exarch's `edit-only` launched from the home directory can write `~/.local/bin`.

The deputy findings of an `audit` trail name every such folder (§13.3).

## 29. Linux

This section holds what Linux does, and what every Unix does with processes, terminals and signals (§31 for macOS's sandbox).

### 29.1 The envelope

ral confines a program with bubblewrap to restrict files or to withhold the network or the GPU; the bubblewrap sandbox of a command is its *envelope*. On x86-64 and aarch64 every confined child also gets a seccomp filter. A program's executable paths are held by a Landlock domain that the child enters inside the envelope, since bubblewrap has no path-based filter.

At startup ral pins every `bwrap` on the `PATH` it was given, ranking first those neither found in nor reached through its working directory. A launch runs the first that its grant's programs cannot write, meaning that neither the file, nor any directory or link on the way to it, lies under a written place. A grant that writes the whole filesystem runs the first. If every one is passed over, the launch is refused and names them.

| Needs | Or |
|---|---|
| bubblewrap 0.10.0 or later | no confined command runs |
| Linux 5.9 | every confined command is refused: the descriptors above standard error cannot all be closed |
| Linux 6.9, for a command ral keeps (all but `detach`) | it is refused: ral signals its process group only through a pidfd, never by number |
| Landlock (5.13), for a grant that limits which programs run | such a grant is refused |

The seccomp filter applies whatever `net` says.

- It kills, with `SIGSYS`: `ptrace` and the calls that act on another process, `perf_event_open`, `bpf`, module loading, `kexec`, `reboot`, swap, the keyrings, `userfaultfd`, `open_by_handle_at` and the mount family.
- It refuses with an errno: user-namespace creation, `setns`, `clone3`, `ioctl(TIOCSTI)` and `ioctl(TIOCLINUX)`, so there is no mounting and no container inside a grant; `socket` outside Unix, IPv4, IPv6 and routing netlink; `socketpair` outside Unix; and all three io_uring calls, since io_uring can create and connect sockets through no call the filter sees.

Routing netlink stays, for interface discovery.

ral opens every path the envelope shows itself, never through a symbolic link, and has bubblewrap mount that open file rather than a name. A path replaced by a link after the grant was read therefore shows nothing the grant did not name. A path whose components became a link refuses the launch, as does a mount point turned into a link after the open.

A confined command whose working directory lies at or beneath a directory the grant denies reading is refused.

### 29.2 What the child sees

The read floor (§12.4) is read-only and consists of:

- `/bin`, `/usr`, `/lib`, `/lib64`;
- under `/etc` only what dynamic linking, name resolution, user lookup, certificates and toolchain resolution need;
- the system-wide package prefixes of `` `homebrew ``, `` `macports ``, `` `nix `` and `` `pkgsrc `` that exist;
- of `/sys` only `/sys/devices/system/cpu` and `/sys/kernel/mm/transparent_hugepage`.

The rest of `/sys` describes the host (`class/net` lists the host's interfaces whatever `net` says), and a grant that wants it lists `/sys` under `read`. A directory `run` admits is readable inside. No Linux resolver socket is admitted: name resolution falls back to DNS over IP.

Where files are restricted the child has a private `/tmp` and its own `/dev`, and no host terminal is reachable by name. Where bubblewrap cannot create a fresh devpts (a container whose mount policy refuses it, as SELinux's `container_t` does), the envelope has no devpts at all. The child then keeps the terminals it inherits and allocates none, so `tmux`, `script` and `ssh -t` fail there. Running the container `--privileged` lifts it.

Every confined child is isolated as follows, whatever the grants say of files:

- its own ipc and uts namespaces;
- where the host can mount a fresh procfs, its own pid namespace with its own `/proc`, so it sees and can signal no host process. A container runtime that masks `/proc` prevents the pid namespace;
- where the kernel can, a cgroup namespace, so `/sys/fs/cgroup` is ral's cgroup and a runtime reads its real limits; where it cannot, the child sees the host's tree.

Where the host cannot build the pid or the cgroup namespace, the launch still runs without it. The ipc and uts namespaces are not optional, and neither is the network namespace of a command whose network is withheld: where the host cannot build one of these, the confined command does not start.

When a confined command that ral waits for ends, what it left running is killed. Without the pid namespace this reaches only the command's own process group: a process that moved to another group lives on, without a terminal (§29.4).

With the network withheld the child has its own network namespace.

With the GPU withheld, the device nodes (DRM render nodes, never the `card` nodes; NVIDIA's; AMD's `kfd`; WSL's `dxg`) and the sysfs a driver finds the render nodes by are hidden, over an unrestricted filesystem by masking them. A grant that reads `/sys` is shown that sysfs, and still no node.

**What a denial holds.** A denied file is held as it stands at the launch. A file put in its place by rename, which is how many programs save, is neither masked nor read-only to a command that already runs, on Linux alone; the next launch holds it, and ral's own check does throughout. A denied folder holds whatever is put into it, so deny the folder of a file that is replaced.

**A denial that cannot be seen** refuses the launch: where a folder on the way to it is closed to the user (`chmod 000`) and a program of the grant could open it again, ral names the folder and starts nothing until it is open. That is a folder closed since the grant was read, as one closed before refuses the grant (§12.2).

**A denial of a path that does not exist** gets no mask or read-only bind, since making a mount point would touch the host. So there is a gap:

- even under a read-only grant, the host can create the name during a launch, and that launch reads it; the next masks it;
- under a writable grant, the child can create the name, use it, and leave it on disk.

Each launch whose rendering finds the name absent keeps that gap for its lifetime, its processes included, so overlapping launches can share it.

The risk includes leaked secrets that the host creates and planted files. ral's own check, on every system, refuses what is denied there throughout, before and after the name appears, creation included; a `deny: [write: …]` leaves reading. A symbolic link created at the name is not the denied object; what it reaches is judged on its own.

### 29.3 Executables

Landlock gates the path passed to `execve`, so a `run` restriction holds the programs that a child launches itself, as on macOS. Here `sh` runs, and the kernel refuses the `rm` that it starts (`rm: Permission denied`):

```ral
grant [allow: [run: [`dir `system]], deny: [run: [`name rm]]] { sh -c 'rm -f x' }
```

Neither ral's check nor the kernel reads a command's arguments: an admitted dynamic loader or interpreter runs any file it can read, whether ral starts it or a child does.

Newer kernels hold more:

- On Linux 6.12 and later (Landlock ABI 6) the child can signal no process outside the envelope, even where no pid namespace could be built, nor connect to an abstract Unix socket bound outside it.
- From Linux 7.1 (ABI 9) §12.4 decides which pathname sockets bound outside the envelope it can connect to. Below ABI 9 every pathname socket the envelope shows stays reachable, even with the network withheld; a `deny: [read: …]` hides those beneath it, and a `deny: [write: …]` does not.

**How a directory is admitted.** Landlock can admit but not subtract. So ral admits a directory, to run from it and from ABI 9 to reach its sockets, in one of two ways, judged for each apart:

| Directory | Admitted | Consequence |
| --- | --- | --- |
| one in which an exclusion lies, or through which one leads, or in which the search for a denied name (below) finds a file or fails | entry by entry, as the entries stand at launch | a program added later, by the command itself too, and a socket that another program makes later wait for the next launch; what the command itself makes there, a file of any kind or a folder, it cannot rename into an admitted folder beside it (`EXDEV`, on which `mv` copies), since it would gain a right on the way; a folder that cannot be listed admits nothing |
| any other | whole | a file of a denied name added later runs until the next launch |

An entry, or a file admitted by name, that is an excluded object is refused under whatever name. Where every program is allowed and some file or folder is denied, a file found for a denied name included, the private `/tmp` of a launch that restricts files (§29.2) runs nothing.

**Names.** The kernel knows files and folders, and no names. It refuses the files that the `PATH` found for a denied name (§12.3). To find the other files of that name, ral searches, before each launch, the folders that the grant admits. These are not searched, and there a child, though not ral, can start a program of a vetoed name:

- any folder, where the allowances together admit every program, as in `` [deny: [run: [`name rm]]] ``;
- a folder that the child can write, or can make writable as its owning user, and all beneath it;
- `/usr/lib`, `/usr/lib64` and `/usr/share`, too large to search, where `` `system `` alone admits them. Each is admitted whole, or listed where a folder inside it is admitted by its own name; such a folder is searched, as `` `system `` does with `/usr/lib/git-core`, `/usr/lib/gcc` and `/usr/lib/cargo/bin`. A grant that names one of the three itself, or a folder that holds it, has all of it searched, and so has every grant nested with it; each launch then takes a few tenths of a second longer.

Here `bin/rm` is a copy of `rm`, and `bin` is not on the `PATH`. Called by ral it is refused; started by `sh` it runs, since the child may write `bin`. With ``read: [`cwd .]`` added to the `allow` the child writes nothing, `bin` is searched, and `sh` is refused it too:

```ral
grant [allow: [run: [`dir `system, `dir `cwd bin]], deny: [run: [`name rm]]] {
    sh -c 'bin/rm -f x'
}
```

**Further limits.**

- A program denied from running but not from reading runs if another program moves it, once the command has started, into a directory admitted whole.
- Landlock admits inodes, not names. So an excluded program that has another name, a hard link, runs by that name where a directory admitted whole holds it, and only there; and a file inside an excluded directory runs there too when a listed directory admits another name of it.
- The writability check does not model filesystem servers that allow writes their modes do not show, or a directory shown read-only at one mount position and writable at another.

### 29.4 Processes, the terminal and signals

**Who is lent the terminal.** On every Unix the programs of one pipeline share a process group that ral is not in. **A command or pipeline that ral runs in the foreground is lent the terminal for as long as it runs, wherever its output goes**, at a prompt and in a script alike. So `cat > notes` takes what is typed, `sudo make > log` can ask for a password, and `let x = !{fzf}` can draw. ral restores the terminal's modes afterwards. These differ:

- A command confined by a grant is lent another terminal in its place (below).
- What a worker runs is lent nothing.
- Where a script, a worker or an event hook's pipeline is lent nothing, no program it runs has a terminal, alone or in a pipeline: `/dev/tty` does not open.
- What the rc or an event hook runs shares ral's own hold of the terminal, so the modes that `stty` sets in the rc last.

**Stages written in ral.** A stage written in ral runs on a thread of ral's own process, so it cannot read the terminal while the pipeline's process group owns it: that would raise `SIGTTIN` against the whole shell. When the group holds the terminal, a stage with no upstream pipe gets the terminal as standard input, so that a program started inside the stage reads it as a member of the group; where the group does not hold it, such a stage reads end of file in the terminal's place. An external stage that reads the terminal (`cat | grep x`) is in the group and is unaffected.

**A command confined by a grant never holds your terminal, on any Unix.** Where it would be lent it, it has a private one instead, whose bytes ral carries. That is so for a command alone in the foreground, and for the last stage of a pipeline that is confined as a whole. So `grant […] { git log | less }` and, under `--capabilities`, `ls | fzf` work, and what such a command leaves running can read nothing you type later.

The private terminal has your terminal's modes and size, and is the command's in full: Ctrl-C and resizes reach it, `/dev/tty` names it, a shell in it has job control. ral opens one only if a standard stream of the command would have been your terminal; with all three redirected the command can ask for nothing.

**What was typed and not read at a private terminal.** What is typed while a command with a private terminal runs is that command's, and ral never runs what it left unread. A bare Return typed ahead is not a line. What it left decides:

| Left unread | At ral's next prompt |
| --- | --- |
| the start of a line not yet ended, none of it read, typed while the command had echo on, and holding no erased or control character | it stands there, to be ended or edited; without the line editor, the next line entered is refused |
| anything else: a line, whole or read in part, or the start of one that fails the row above | the next line entered is refused |

A refusal comes once, says why, and keeps the refused line out of the history; a Ctrl-C at the prompt does not lift it. It keeps what follows `cd build` from running in the old folder, and the end of a line from running alone. The end of a line can still run alone after a program in raw mode that reads more than it uses or discards its input as it ends, and where the start held `Ctrl-V` Return or `Ctrl-D`, which ral takes for a line's end.

A parent shell can be told nothing. Under `ral script.ral`, what the script's last command left unread is lost, a whole line or the start of one, and the shell runs what follows it, as does an unconfined program that reads the terminal next.

On macOS a process of ral's waits beside a command that has a private terminal, inside the same sandbox, since the terminal goes with the process that leads its session. If that process is killed, ral kills the command too. Then, or if a key comes in the last instant, ral may take the start of a line for read.

**Other confined commands have no terminal:** an earlier stage of a pipeline, a stage of a pipeline that is not confined as a whole (`grant […] { git log } | less`, or `git log | grant […] { less }`, whose `less` then only prints), and what a worker, an event hook or the rc runs. For such a command:

- its input from the terminal is empty, and `/dev/tty` does not open;
- what it writes to the terminal goes through ral, so it may leave out its colours;
- ral shows what it wrote by its end, and does not wait for a process that it left running.

A grant that does not restrict files leaves a program your files, the terminals' devices among them.

**Which terminal ral lends.** ral lends only a terminal that it holds: in the background, or with no controlling terminal, it neither lends nor asks. Redirecting its standard streams to files changes nothing where it leads its process group, as a shell's job does: under `ral script.ral < data > log`, an unconfined command may still read the keyboard from `/dev/tty`.

A pipe changes that, since the program at its other end is in ral's process group and a loan would put it in the background.

- In `p | ral script.ral` and `ral script.ral < data | p` ral lends nothing, though `ask`, which needs no loan, works.
- In `ral script.ral | p` it lends only to a command that writes to ral's own standard output, and to a confined command nothing, since ral would read the keys that `p` waits for.
- In `{ ral script.ral > log; } | p` none of ral's streams tells of `p`, and ral lends as usual.

In the last two the whole job stops if `p` reads the terminal during a loan. ral looks at each command, so a batch stopped with Ctrl-Z and resumed with `bg` stops lending, and lends again after `fg`. A shell that gave the terminal to a child takes it back afterwards, and on exit hands it to the process group it started in.

**Keys and cancellation.** Only a key that reached a command's group can make its failure a cancellation (§7.5); the keys are Ctrl-C, Ctrl-\ and a hangup. A signal from elsewhere is the command's own failure, as is any other death, such as `SIGSEGV`. The exception is a lone command that holds a terminal, lent or private: ral knows only the signal that it died of, so a `SIGINT`, `SIGQUIT` or `SIGHUP` from elsewhere counts as the key. Where the key goes depends on the command:

| The command | A key |
| --- | --- |
| holds the lent terminal, as an unconfined command does from before its program starts | reaches ral when it takes the terminal back. A command that dies of the key is stopped with that key's cause, so `try` never sees it; one that catches the key and carries on, or exits, has handled it. A pipeline hears the key itself, whatever its stages do with it. Ctrl-\ aborts the job, and the session lives on. |
| has a private terminal | is the command's alone, in a pipeline too: the line stops if the command dies of it, and an earlier stage hears of the key only then. Once the last stage has ended, the key is the pipeline's. |
| shares ral's process group, as a command that an event hook runs alone does | is signalled by the terminal as ral is: if it dies of `SIGINT` while ral is interrupted, it is stopped as interrupted, and otherwise the signal is its own failure. |
| is a worker's | never reaches it: a worker's programs lead their own sessions, and its pipelines a group the terminal never holds (§7.5). |

**Signals to ral.** On Unix:

- Ctrl-C is a foreground interrupt (§7.5); at an idle prompt it discards the line being edited.
- Ctrl-\ asks for a root abort.
- `SIGTERM` and `SIGHUP` ask for the session's end. In a script or `-c`, Ctrl-C and Ctrl-\ end the run for good too. A signal that ral was started ignoring stays ignored, by ral and by what it runs; at a prompt ral hears it all the same. On the third signal that ends ral, it exits at once. At a prompt only `SIGTERM` and `SIGHUP` count.

**A ral that is killed outright (`SIGKILL`) while a command has a private terminal leaves yours in raw mode**, which an unconfined command that sets no modes does not; `bash` and `zsh` put it right, and elsewhere `stty sane` does.

ral does not suspend (§11.6): a child stopped by `SIGTSTP`, `SIGTTIN`, `SIGTTOU` or `kill -STOP` is resumed at once by whoever waits on it, so Ctrl-Z in `vim` does nothing visible.

**What a teardown reaches.** When ral ends a command (§7.5, §9.2), it signals and then kills the process group that the command runs in. It reaches a program that ral itself started and that moved to a group of its own too, together with that group; so `timeout 60 make` ends as `make` does.

A process that such a program sent to another group or session lives on, unless a pid namespace (§29.2) or a guest (§30.2) holds it, and ral does not wait for it.

A lone command in a group of its own that dies of a Ctrl-C (above) counts as ended by ral: a server that it left running with `&` or `nohup` goes with it. A command that catches the key, or ends by itself, leaves the server alone. To keep a server, start it in a session of its own (`setsid`), or with `detach` (§11.7) where the host has it (§27.1).

## 30. The Linux guest

A synod guest runs ral in a virtual machine. `--guest-engine` takes the absolute path of the session cgroup the machine's init made for the engine. The engine must start as root, and at once becomes the unprivileged user its commands run as (§30.1). The guest refuses to boot without Landlock ABI 6 or later.

### 30.1 The jail

Every command a script names runs under one shared unprivileged user and group, with:

- a cgroup with limits of 6 GiB of memory, 1024 tasks and 400% CPU;
- `NO_NEW_PRIVS`;
- the seccomp filter of §29.1;
- its descriptors above standard error closed.

Any failure to set this up refuses the launch.

The engine is the same user by its effective user id, so what ral itself opens in a guest, for a redirect or a builtin, is what a command could open. The engine keeps root as its saved user id alone, for three uses:

- to change a cgroup;
- to send a signal, since an install's processes are root's (§30.3);
- to enter a child's jail.

A thread takes it back for one system call to do either of the first two, and a child takes it back for the third. A thread that cannot give it up again ends the engine. No program inherits it. The engine's real user id is no command's, so by user id too no command can signal it.

The jail gives each command a Landlock domain: no command can signal a process or reach an abstract Unix socket outside its own. Beyond the domain:

- Yama's `ptrace_scope` is 3, so no command can attach to or open another's memory, nor can the engine open any process's; other accessible `/proc` entries stay visible.
- `socket(AF_VSOCK)` is refused with `EPERM`; debuggers and `strace` die of `SIGSYS`.
- An offline command gets its own network namespace with the loopback up: local IP works within the command, and nothing leaves.

Below ABI 9 pathname Unix sockets stay reachable through the shared filesystem and can relay for an offline command. From ABI 9 a projected command reaches an outside one by the rule of §12.4, as §29.3 says, whichever list denies a place.

Landlock refuses renaming and hard-linking across directories in any layer that does not grant it, so the jail grants it on `/` to keep the ordinary operations; a projected layer that handles filesystem rights grants it too, and neither can lift the other's refusal.

Every attach checks the protocol's version, which covers confinement and frames, and refuses a mismatch, including a machine image without the guest filter.

### 30.2 A command's processes

Every process a command starts lives in a cgroup only that command may kill, its *domain*. When the command's own process ends and no cancellation is in force:

- an empty domain is removed;
- a populated one, holding the command's *remnants* (a daemon it started), is adopted by the session. Adoption is not a failure. Only an install's (§30.3) remnants are killed instead.

The command's captured output is exactly what its pipes held when its process ended, and what a remnant writes afterwards to an inherited stream is discarded. The end of the top-level run reports each adoption on the run's standard error: the command, how many processes it left, up to three of them by name and pid, and which streams they held.

Nothing else reaches a remnant: no builtin lists or kills one, only its own command (`tmux kill-server`, say) ends it early, and the session kills them when it ends. A host may list remnants among its resources.

A cancellation in force when the command ends (an interrupt, a wall-clock limit, `cancel`, a sibling stage's failure or `exit`) kills the whole domain instead. A remnant already adopted therefore survives a later `cancel` of the worker that ran its command. A stage reading a pipe that a remnant still holds waits until the remnant closes it or the run is cancelled.

The session's end kills and removes every domain. If ral cannot kill, observe or remove a domain, or a killed domain still holds processes after the grace, the command fails with that cleanup failure.

- That failure keeps the command's own failure as context.
- Beside an `exit` or a stop, which it never displaces, the failure is reported at the end of the run.
- A stage cut because its reader ended otherwise succeeded, so a failed cleanup is its failure; a stage the pipeline stopped is a stop.
- A cgroup already gone counts as killed and removed.

Detached programs (§11.7) join one shared cgroup, `ral-exec/detached`, with one command's allowance, and each runs under the same user. They outlive the session that started them, and the machine's halt kills them.

Only the session's own shell can detach. A ral running inside a command's domain refuses `detach` before any process is born, since that domain ends with its command or session; a program that daemonises there is adopted instead. Preparing, failing or abandoning a launch never tears down the shared cgroup. The receipt of a detached command that a grant confines names its supervisor.

### 30.3 Installing packages

The image cannot foresee every package a session needs, and no command of a script may become root. So an engine with a guest session has two base commands more, `apt` and `apt-get`, whose arguments are judged as a program's are (§6.4).

`apt install NAME…` makes the engine install those Ubuntu packages, as root, for as long as the machine lasts.

- **The words.** `-y`, `-q`, `-qq` and `--no-install-recommends` are taken and change nothing. Every other word after `install` must be a package name, of at least two characters from lowercase letters, digits, `+`, `-` and `.`, starting with a letter or digit and not ending in `-` (which to apt means remove). One word that is not refuses the whole command, so no option, version, path, archive or pattern is ever root's to read; so does an install with no name. The engine never removes a package.
- **`update`** succeeds and does nothing, for the package index is the image's and never changes.
- **Every other verb** is the program's, run as any command is, as is `^apt`.
- **What the grant must admit.** The file typed (`/usr/bin/apt` or `/usr/bin/apt-get`), `/usr/bin/dpkg` and `/usr/bin/apt-get`, each judged by that path, whatever `PATH` says. A grant that withholds the network refuses. No grant is asked about what a package's own scripts run, nor about the files the install writes: the install is the engine's act. A grant that narrows only files therefore does not stop it from changing the machine; to forbid installs, deny running `apt-get`.
- **The process.** It runs in the guest jail as root, with a fixed environment (the system `PATH`, `HOME=/root`, a fixed locale, the engine's proxy settings) and no input, and finishes what an interrupted install left before it starts. It writes, makes and removes files only where packages do (`/usr`, `/etc`, `/var`, `/opt`, `/srv`, `/boot`, `/root`, `/home`, `/run`, `/tmp` and `/dev/null`), and creates no device node. This bounds files alone: root keeps its capabilities, and a package's script may change a file's mode or owner anywhere. A redirect of its output is opened as any other, never as root. Its cgroup is killed when it ends and never adopted.
- **Failure.** apt-get's one status for its own failures, 100, gets hints: search for an unknown name, expect a package whose own script failed to be tried again by each later install, and wait for another install that holds the lock.

## 31. macOS

ral launches confined children under Seatbelt, which holds filesystem, offline-network, withheld-GPU and executable-path restrictions in the kernel. The allow-list also holds programs that an admitted child launches. Seatbelt logs filesystem, executable, network and Mach/IPC denials in one stream, from which ral draws its hint (§22).

Network access means IP sockets, loopback included, and the system resolver's Unix socket. §12.4 decides which other pathname Unix sockets bound outside the sandbox can be connected to, and where a program may bind and accept at one. Admitting a socket (the ssh-agent's, say) admits a daemon that acts with the user's authority outside the sandbox.

The read floor is `/bin`, `/usr`, `/lib`, `/System`, `/dev`, the Command Line Tools and Xcode developer directories, the system-wide package prefixes of `` `homebrew ``, `` `macports ``, `` `nix `` and `` `pkgsrc `` that exist, the dyld cache, all of `/etc`, and the `xcode-select` and runtime-socket directories under `/var`. Rosetta's runtime is runnable by every confined child.

A child left the GPU may open Metal's device and IOSurfaces, reach its shader compiler, and read and write Metal's per-user caches, and so can alter shader caches other programs read; with the GPU withheld it can do none of these.

A denial naming a path that does not exist is held by the kernel: spawned programs can neither create it nor, where reading is denied, read it, a file the host creates during the launch included. A granted directory that is replaced by a symbolic link reaches nothing.

Processes, the terminal and signals are as §29.4 says for every Unix. Where files are restricted no terminal opens by its device name (`/dev/ttys001`), this window's or another's.

What a confined command leaves running is not killed as the command ends, unless the command ran in a pipeline and the process stayed in its group. It has no terminal.

## 32. Windows

ral enables virtual-terminal processing where the console has it. There are no Unix process groups and no stop signals. A pipeline's members share the console and are supervised as one job; there is no foreground handoff. Nothing a worker starts gets a console event: its processes lead console groups ral never signals.

Where Unix uses signals, ral opens a teardown with Ctrl-Break and ends it with one fixed exit code. A process that ends by either while a cause is in force is reported as that cause; a Ctrl-C exit reads as an interrupt only while an interrupt is in force. Cancellation messages and statuses are as elsewhere.

Direct execution refuses `.bat` and `.cmd` images, recognised after Windows drops trailing dots and blanks (`run.bat.`, `run.bat `), because their second `cmd.exe` quoting pass has no safe general argument encoding; invoke `cmd.exe` explicitly if that risk is acceptable.

`ral-sh` is a Unix login-shell bridge and is not a usable Windows shell dispatcher.

### 32.1 Paths

A relative path is read against the working directory, which is always absolute and on a drive or a share: `cd` and `within [dir: …]` refuse any other, and ral does not start in a process that has none. Two more spellings are relative, read as Windows reads them:

- `\x` and `/x` name `x` at the root of the working directory's drive or share;
- `C:x` names `x` in the working directory when that is on `C:`, and otherwise in the current directory Windows keeps for `C:`, or at `C:\` when it keeps none.

Every path ral returns or prints is `/`-separated, never `\`-separated: `cwd`, `home`, `~`, `$SCRIPT`, `absolute-path`, `resolve-path`, `list-dir` and `file-info` names, `glob` matches, `temp-dir`, `temp-file` and paths in error messages. There are two exceptions:

- a command written as a path is named in its error as the user wrote it, so a failed `.\missing` reports `.\missing`;
- a path only the operating system can read literally, such as `\\?\UNC\server\share\x` or `\\.\pipe\name`, keeps its backslashes, because `/` is no separator there.

A `\\?\` prefix that can be dropped without changing the meaning is dropped in display, and the rest shown with `/`. A grant's written value, and a refusal quoting it, keep the frozen head of the namespace, folding separators only where that can be reversed.

Whatever the grants say, ral refuses a file operation on a path whose last component is a reserved DOS device name, `\\.\NUL` being the one device name accepted. The reserved names are `NUL`, `CON`, `PRN`, `AUX`, `COM1` to `COM9`, `LPT1` to `LPT9`, `COM¹` to `COM³` and `LPT¹` to `LPT³`, in any case and with any extension.

A path opening with two separators that is no well-formed share or verbatim path is resolved as written, `..` included. So is a verbatim path spelled `\\?\` with backslashes alone, whose rest Windows hands to the kernel uninterpreted; one with `/` in its head, such as `//?/C:/x`, is normalised like any other. A file operation fails, rather than reaching a path on the current drive, in two cases: its path, or the target of a symlink on the way, opens with two separators that name neither a share nor a namespace (`\\x`, `\\\srv\share`, `/\x`); or such a target is relative to a drive's current directory (`C:x`).

### 32.2 The sandbox

ral confines each program by Windows 11's sandbox by path (`CreateProcessSecurityEnvironment`): the launch hands Windows a list, and nothing is written to any file.

**Which Windows.** It needs Windows 11 24H2 or later with the updates of August 2026 (builds 26100.9278, 26200.9278, 28000.2804 or later). Windows Server has none. Elsewhere a confined launch is refused, naming this; there is no fallback. Before the update of October 2026 (builds 26100.9711 and 26200.9711) git and Node may fail in it.

**The list.** At every place that the grant names, given or denied, and at the program's image, the list says what ral's rules give there: writable, readable or denied. Windows obeys the longest listed path that covers a name. Beside what the list gives:

- the read floor is `%SystemRoot%`, `%ProgramFiles%`, `%ProgramFiles(x86)%` and `%ProgramData%\Microsoft\VisualStudio`, where the Rust toolchain looks for the linker;
- a file whose own rights admit every sandbox (Windows' own, installed programs, what somebody opened to Store apps) is open as far as those rights go, unless denied;
- the variables that the user has saved with `setx` or in the system's settings are readable: keep no secret there.

Where a grant opens a place, the permissions of a folder in it keep no program out, though they name the person alone: a socket there is reached where the grant writes. Of a drive that is given whole to write, the folders are opened that are at its top when the command starts, but no file there.

**Denials.**

- Where the folder of a denied path is missing, the first name on the way that is no folder is denied instead: no program can make it, and a file of that name is as little opened. New files can be made beside a denied one.
- A denied link is denied with what it leads to at the launch, a denied short (8.3) name with the long one, and a denied file by all its hard links. A link that vanishes while ral reads them refuses the launch.

**What is held.** From before the list is made until the last program of the launch has ended, ral holds every given folder or file, and, wherever something denied lies in a given place, the folder that holds it and a denied folder itself, each with all folders above it. So while a command runs:

- a granted folder, or one above something denied, cannot be renamed, moved or deleted;
- a granted single file, and the program's own, cannot be replaced, so an editor that saves by renaming fails on it;
- the program cannot delete a granted folder that lies in another writable one.

**The end.** Every confined program has a job of its own. When the program ends, whatever it left running is ended, and only then are the folders let go and the end reported. If Windows does not report the job empty within five seconds, ral says so and holds them until ral itself ends.

**Other limits of a program.** The clipboard cannot be read. The network is open or shut as a whole. The GPU cannot be withheld. Windows has no path-based executable filter, so an admitted program may run any other it can see. A program can make no hard link and no junction, starts no MSYS program such as Git Bash, and meets no server that runs on this computer outside its sandbox (`localhost`).

**Refused.** A launch is refused for: a place on a network share, a removable drive, a volume without a letter or a drive made by `subst`; a place that is now a link or junction; a place that another program is moving; a denial of the program's own image; and a grant of every path, as under any grant that only denies files (exarch's `dangerous` with such a denial from `--extend` or `--restrict`). ral's own check still judges.

**What is not held.**

- Nothing checks at a launch that nothing denied is in reach: Windows enforces the list. ral checks only that Windows made the program in a sandbox, and ends it before it runs if not.
- If ral is killed, Windows closes its handles in no promised order, so for an instant a folder may be free while the program still runs.
- A denied file that somebody else moves during a command is not followed: where its new name lies in a given place, the program can open it there.
- A hard link made during a command is seen by the next launch.
- A file denied for writing alone is not asked for its hard links where no writable place meets it.
- In a folder set to tell upper from lower case, a grant of `Foo` may admit `foo`.
- Windows shares its console with the program, which can write on the screen, and reads the keys where the console is its input.
- Not measured: WebDAV, WSL, Windows' services that act for a program (COM), a OneDrive file that is not on the disk, and volumes without permission lists (FAT, exFAT).
