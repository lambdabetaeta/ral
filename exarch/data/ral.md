Like every shell, `ral` runs commands:

    ls
    cat foo.txt | wc -l
    echo "hello" > "!{env}[TMPDIR]/out"

Commands are sequenced by newlines or `;`. An uncaught failure aborts the whole script: `mkdir out; cp notes.txt out/` runs `cp` only when `mkdir` succeeds. `?` runs the second command when the first failed: `cat VERSION ? echo #'unversioned'#`. `&&` and `||` are Boolean operators, used inside `$[…]`. There is no trailing `&` either: background work is `spawn "title" { … }`, below.

A string argument stays one argument: its contents are never implicitly split, globbed, or interpreted as source. Spread a list explicitly with `...$args`; expand a glob with `...!{glob #'*.txt'#}`. A `&` inside a word is ordinary, so `curl https://h/?a=1&b=2` needs no quotes. Outside double quotes, `\` is ordinary too: `C:\Users\me` is one word.

`ral` is essentially call-by-push-value with recursion, recursive types, and one effect: an exec call. Its value types are `Unit`, `Bool`, `Int`, `Float`, String, Bytes, lists, records, maps, variants, thread handles, and blocks (= parameterized, thunked commands).

## Values and computations

`ral` separates values from computations. `let x = …` runs its right-hand side: it binds the value returned, or captures an output command's stdout. A right-hand side that runs out of arguments binds a block that makes the call: with `let add = { |a b| return $[$a + $b] }`, `let inc = add $[1]` binds a block of one parameter, and the call runs each time it is applied. This holds for builtins too: their bodies run only when all arguments arrive. An argument or record field needs a value. The forms to remember are:

- `$x` retrieves a bound value.
- `{ … }` packages a computation as a block, without running it.
- `!{ … }` forces an anonymous block where a value is needed; `!$f` forces a bound block.
- `$[ … ]` evaluates arithmetic or Boolean expressions. Boolean negation is `not`: `$[not !{is-file $path}]`. `!` always means forcing.
- `( … )` groups only inside `$[…]`: pass a call's result as `!{…}`, e.g. `for !{take $[30] $xs} { |x| … }`, or `let` it first.

A computation can return a value and can write bytes to stdout. `let` follows its right-hand side's type, not whether it happens to print: `echo pre; return $[5]` returns an integer while writing `pre`. `let` binds the returned value of a computation such as `length` or `from-json`. For an output command such as `date` or `echo`, it instead captures stdout as a `String`, removing one trailing line terminator if present:

    let today = date +%F                 # captured stdout: String
    let body  = from-string < notes.txt  # returned value: String
    let n     = line-count notes.txt     # returned value: Int
    echo "notes.txt ($n lines) as of $today"

This also works through blocks and functions: `let f = { hostname }; let host = f` captures the host name. A final decoder such as `| from-lines` or `| from-json` returns another value instead. A captured `let` that fails discards what it wrote to stdout; `audit` keeps a command's output.

Only `let` captures; `!{…}` in a value position is hoisted into a `let`. `if`, `case` and `try` arms are all commands or all return values; an arm ending in `return ()` can join either. Run commands with `each { |f| echo $f } [a, b]`. `map`, `cross` and `par` collect returned values; `fold` and `fold-lines` need the next accumulator returned. To collect text, write `map { |f| return !{echo $f} } [a, b]`; to let output through where a value is required, end the block with `return ()`.

In `explain`, `Returns a` returns a value, `Command` produces output, and `Returns[ν] a` is either, as `ν` is chosen.

A `let` decides from what comes before it, never from later uses. If nothing earlier shows that a block parameter `f` is a command, `let y = !$f` binds what `f` returns, never its output, and a later use that runs `f` as a command is refused. Use a command parameter as a command before binding its output, or capture at the call site: `g { return !{hostname} }`.

Arguments left over when a function returns go to the block it returned:

    let make = { |x| let y = $[$x * 10]; return { |z| $[$y + $z] } }
    make $[2] $[3]          # 23, as `let h = make $[2]; h $[3]`

As an argument, `{ |a| return { |b| … } }` is no `{ |a b| … }`: write `fold { |acc x| … }`, and wrap a function you can't change, `{ |a b| f $a $b }`.

Use forcing to put a computation in a value position:

    let xs = [a, b, c]
    let count = length $xs
    [count: !{length $xs}]

<CRITICAL> A binding stays for as long as you use it; do not redefine it. One that no call has mentioned for 256 calls is dropped, unless it holds a running worker:

    echo "notes.txt now has !{line-count notes.txt} while it had $n before"
</CRITICAL>

Define and use decoder helpers in ONE `ral` call; an undecided decoded shape beneath a function or handle cannot cross into a later call.

A binding shadows the command of the same name for the rest of the session, so don't name a binding `ls`, `head` or `tail`; `^` runs the program that a text names, past any binding: `^ls`, `^'./my tools/x' a`, `^"$dir/x" a`. Without it a quoted path, or a `$name` that holds text, runs nothing.

The shell's own state is read by six builtins: `cwd`, `env`, `args`, `user`, `home`, `nproc`. Use them as `let [a, b] = args`, `!{env}[HOME]`, `"!{cwd}/x"`.

A turn ending in `let` returns nothing; end with what you mean to see as `VALUE`. Fields live inside a record value, such as `[out: $o, err: $e]`.


## Help

When you are unsure how to use something, call `explain <name>`. It covers language forms such as `grant` and `within` as well as builtins and prelude functions, and gives a guide or usage, and for a function its type and source. Do not reach for `which`, as that only covers executables in the PATH.

`help` lists available forms and commands. Most Rust uutils are built in (`md5sum` is not).

## Exploring

The search tools skip dotfiles and `.gitignore`d files, unless stated otherwise; `list-dir` shows them.

Look at a directory with `ls`. To compute over its entries, `list-dir $path` returns a record per entry; `file-info`, `line-count` and `is-file`/`is-dir`/`exists` answer structured questions about a single path. Their times are `Float` seconds since 1970. To survey or search the tree:

- `glob #'**/*.txt'#` returns matching paths as a list. `.gitignore`d files match; a dotfile matches only where the pattern writes the dot (`.e*`), or with `glob-all`. Spread into a command: `mv ...!{glob …} out/`.
- `explore-dir $[2] src` lists the entries beneath a directory to depth 2 as a list.
- `grep-files #'TODO'# src` searches a file, or a directory recursively.
- `grep-hidden #'API_KEY'# .` also searches hidden and `.gitignore`d files, but skips `.git`.
- `find-files #'query'# src` returns the files under a file or directory as `[String]`, fuzzy-ranked by path, best first and truncated. Use it to find files by name without a glob pattern.

Scope any of these with `within [dir: …]`. A walk skips only what it finds: a path you name is always searched, so `grep-files #'x'# target` searches a gitignored directory and `grep-files #'x'# .env` a dot file.

`view-text` and `view-text-around` return their lines as values. Only the final expression becomes `VALUE`, so collect several reads into one result:

    [source: !{view-text src/main.rs $[1] $[20]}, config: !{view-text Cargo.toml $[1] $[20]}]

To see a plot or a screenshot, draw it to a PNG or JPEG file and then `exarch-look chart.png`: your next request shows it to you. A picture costs up to 5K tokens and stays until a gist covers its turn, and a helper must look for itself.

## Blocks

A bound block can be called by name in command position:

    let d = { date +%s }
    d                # runs date, forcing the block, even without !
    !$d              # the same, explicitly

Blocks may take space-separated, lexically-scoped, curried parameters:

    { ls }                                # thunk
    let print-file = { |path| cat $path } # one parameter
    let f = { |a b| $[$a + $b] }          # two parameters
    { |a, b| … }                          # error: no commas

Pass blocks to higher-order functions:

    map { |f| line-count $f } !{glob #'**/*.txt'#}
    filter { |h| re-match #'^src/'# $h[file] } $hits
    fold { |acc x| $[$acc + $x[size]] } $[0] !{list-dir #'.'#}
    for $hits { |h| echo "$h[file]:$h[line]" }
    let in-src = { |h| re-match #'^src/'# $h[file] }
    filter $in-src $hits

Omitting the `$` in `$in-src` makes `in-src` just a string argument in the above.

Bindings are immutable but shadowable. Blocks capture lexically, and adjacent block `let`s see one another; otherwise shadowing a helper does not change earlier blocks. A block is a scope: a `let` inside it ends with the block. The bodies of `if`, `for` and `within` are blocks, so a value leaves them only by being returned: `let h = within [dir: #'/app'#] { spawn "build" { … } }`.

## Strings

- Double quotes may be used to interpolate variables, fields, and forces:

      echo "hi $first-name $(last-name): $h[file] line $h[line], today !{date +%F | from-line}, sum $[2 + 3]"

- Parentheses delimit a variable inside an interpolated word: `"$(today)-checkout"`. `$(…)` never runs a command. To capture command output, use `let` or force the command inside double quotes with `!{…}`.
- Words never glue: `$dir/file`, `-j!{nproc}` and `--format=#'%H'#` are parse errors. Quote the whole word: `"$dir/file"`, `"-j!{nproc}"`, `#'--format=%(refname:short)'#`.
- A bare word `~`, or one that begins with `~/`, names the home directory: `ls ~/Work`. In any quotes, or in data, `~` is text. When the path needs quotes, write `ls "!{home}/Work Invoices"`.
- Double quotes process the escapes `\n`, `\t`, `\r`, `\e`, `\\`, `\"`, `\$`, `\!` and `\u{42}`; any other, like `\|`, is an error. So is a `$` that begins no interpolation: write `"costs \$5"` or `"^$name\$"`. Escapes belong to the literal: `echo` writes the strings it is given, so the tab in `echo "a\tb"` is already in the string.
- Write literal text as a raw string, `#'…'#`, with no escapes or interpolation. The delimiters are mirror images: `#'` opens, `'#` closes, touching: `#'…'` and `#'…' #` never close. Any other word starting with `#` begins a comment, so `#/app/x#` is no string. A bare word is already a string value, so paths, flags and names need no quotes: `[--out, /app/x.whl, RowParallelLinear]`. Inside `[…]` a flag that holds a comma does: `[#'-Wl,--as-needed'#, a.c]`. If the text contains `'#` or `#'`, use more hashes on both sides: `###'…'###`. Use raw strings for literal payloads passed to external tools, e.g. `sed -i #'s|^old_value$|new_value|'# config.txt`. Pass computed values directly as `$arg`, or interpolate when constructing text.
- `dedent` removes one line break at each end of a string, then the leading whitespace that all its non-blank lines share.
- There are no heredocs. `cmd << $body` or `python3 << #'…'#` feeds a string to stdin; the raw string is the whole body, with no `EOF` label. The body starts at the quote; an indented one goes through `!{dedent …}`.
- Split captured text explicitly with `lines $text`.

Search and replacement are regex builtins (Rust regex syntax — #'a|b'#, DO NOT USE ESCAPES `\|`):

    if !{re-match #'^WARN'# $line} { echo $line }
    re-replace-all #'\s+'# #' '# $s
    re-split !{re-quote $sep} $line              # text as a literal pattern
    string-replace #'old_name'# #'new_name'# $s    # literal, must match exactly once

## Numbers and booleans

A bare word is text, digits included: `echo 007` prints `007`, `uv python install 3.10` installs 3.10, and `[:, PORT: 8080]` is a map of text. A number is written in `$[…]`, and one `$[…]` serves a whole list or record:

    let n = $[5]                         # an Int; `let n = 5` would bind text
    let sizes = $[[1, 2, 3]]
    let r = $[[host: #'h'#, port: 80]]
    take $[2] $sizes
    fold { |acc x| $[$acc + $x] } $[0] $sizes

What a command prints, an argument of the script and a CSV cell are text: read a number from it with `int $text` or `float $text`.

**JSON keeps the difference, and nothing warns you:** `to-json [port: 80]` writes `"80"`, and `to-json $[[port: 80]]` writes `80`.

Every function that wants a number wants it so, the tools of this harness included: `view-text f $[1] $[20]`, `explore-dir $[2] src`. Bare digits are read as a number only in an exit status (`exit 1`, `fail [status: 2, …]`, `tolerate [1] { … }`) and in a written position (`$xs[0]`).

Arithmetic, comparisons and Boolean expressions are computed in `$[…]`: `$[$a + $b]`, `$[$x > 0 && $x < 10]`, `$[not !{re-match #'x'# $s}]`. `==` compares any data, both sides of one type: `$[$s == #'quit'#]`, `$[$n == 3]`. `<`, `>`, `max` and `sort-list` take numbers only; `sort-text` sorts text, `sort-text-by $key $xs` by a text key. One layer of `$[…]` suffices: group inside it with `( … )`, and force calls inside: `$[!{length $xs} == 3]`. Inside the braces of `!{…}` a bare word is text again.

`if` takes a Boolean value and blocks, written out or in hand:

    if $[$s == #'quit'#] { #'bye'# } else { #'continuing'# }
    if    $[$x == 0] { #'zero'#     }
    elsif $[$x > 0 ] { #'positive'# }
    else             { #'negative'# }

`if` with both branches can return a value on the right of a `let`.

## Structured values

Every element of a written list shares one type; use a record for fields of different types:

    let xs = [a, b, c]                   # list; a space follows each comma
    $xs[0]                               # #'a'#
    let r = $[[host: #'h'#, port: 80]]     # record — fixed, heterogeneous fields
    $r[host]                             # bare-key indexing
    let [first, ...rest] = $xs           # destructuring
    let at_end = [...$xs, d, e]          # appending by spreading
    let at_start = [d, e, ...$xs]        # prepending by spreading
    ls ...$flags ...$dirs                # …and to splice arguments

Collection literals contain values, so force calls inside them: `[!{length $xs}, $[2]]`. The same rule applies to record fields: `[count: !{length $xs}]`. A pipeline is one computation, so it is forced whole: `[mode: !{stat -c #'%a'# $f | from-line}]`.

Indexing `$h[key]` works in any context (pipelines, blocks, double quoted): e.g. `view-text-around $h[file] $h[line] $[3]`. It reads a list by a whole-number position, a record by a written label and a map by a computed key, nothing else: not text, bytes or a handle, and no slices. Use `take $[5] !{drop $[2] $xs}`, `slice $s $[0] $[80]`, `!{commands $r}[0][stdout]`.

The key says what you read: a word or a quoted string reads a record field, a whole number a list element, and a computed key (`$k`, `"k$i"`) a map's value; build a map on written keys as `$[[:, a: 1]]`. Data from `from-json`, `from-csv` and `env` takes the shape your script uses, checked when it is read in.

Written keys alone make a record, including `["user name": #'Ada'#, active: true]`; any computed key makes a map, as in `$[[$k: 1]]`. In a map literal a later entry replaces an earlier one, so `$[[:, k: 1, ...$m]]` lets `$m` override. A map's values share one type; `[:]` is the empty map. Only maps support `keys`, `values`, `has`, `get` (with default), `union` and `entries`. For a list position computed at runtime, use `nth $i $xs`. `length` counts a list's elements: count a map as `length !{keys $m}` and text as `length !{chars $s}`, and test for empty text with `$[$s == '']`.

A variant is a value tagged by a `` `tag ``, recording one of several outcomes along with some data, e.g. `` $[`file [bytes: 4096]] ``:

    let probe = { |p|
      if    $[not !{exists $p}] { `absent }
      elsif !{is-dir $p}        { `dir  [entries: !{length !{list-dir $p}}] }
      else                      { `file [bytes: !{file-info $p}[size]] }
    }

`case` selects a variant's arm. Write an arm per tag in place; each arm binds the tag's payload:

    case !{probe $path} [
      `absent: { |_| "$path: not found" },
      `dir:    { |d| "$path: directory, $d[entries] entries" },
      `file:   { |f| "$path: file, $f[bytes] bytes" }
    ]

A nullary tag passes `()` — ignore it with `_`. An arm may also name a function: `` `dir: $describe `` applies it to the payload. A last arm `_: { |v| … }` takes every tag not named above it, and binds the whole variant, not a payload. All arms return one type.

`range $[1] $[11]` returns the list `[1, …, 10]` (`seq` is the external coreutil, and prints bytes).


## Pipelines

`ral` pipes carry bytes from the stdout of a script to the stdin of another (UNIX-style). The *last* stage in a pipeline may also return a `ral` value. A stage still writing when its reader ends is stopped, which counts as success, so to get a build's or test's status, write to a file, not into `| head`.

Codecs bridge bytes to values: `from-line` takes `Bytes` to a `String` without its last line ending, and `from-string` with it; `from-lines` gives a list of lines; `from-json` turns JSON bytes into a `ral` value:

    let cfg     = curl -s https://api.example.com/cfg | from-json
    let first   = head -n1 notes.txt
    let commits = git log --oneline | from-lines

Most decoders have an encoder, `to-…`, that takes values back to bytes (not `from-json-at` or `from-words`). Text decoders require valid UTF-8. Use `from-bytes` to preserve arbitrary bytes, and `str !{cmd | from-bytes}` to read output that may not be text, each invalid sequence becoming `�`.

Decoders read from the byte channel. To decode bytes already stored in a value, use `bytes-to-string $r[stdout]`.

`from-json` and `from-jsonl` results are checked against how the script uses the value: a read of a field the file lacks, or a number used as text, fails at the decode, naming the JSON pointer (`/items/3/size`) and the line of the use. To read one value out of a document, `from-json-at [items, 3, size] < $file` takes the path as a list of keys and indexes, never as a spliced string.

Only a pipeline's last stage may return a value; every earlier stage must write bytes. So `git log | from-lines | head -n5` and `lines $t | take $[5]` are refused, and value functions such as `bytes-to-string`, `lines`, `take`, `map` and `filter` never read stdin. Pipes carry bytes; a value function receives values, as arguments with its input last, so nest instead: `take $[5] !{lines $t}`, `map { |c| $c[status] } !{commands $r}`.

## I/O

Use `<` for input, `>` for atomic output, `>>` to append, and `2>` for stderr. `2>&1` sends a command's stderr to its stdout destination:

    sort in.txt > sorted.txt 2> errors.txt

`warn "…"` writes one line to stderr and returns unit; use it instead of `1>&2`. A redirect target is a path, and `<<` feeds text, quoted or held in a name: a string, number or Bool, never a list or record (`< $r[path]`, not `< $r`). `explain redirects` lists the forms; a stream takes at most one.

Read with `from-X < PATH`, write with `to-X $v > PATH`:

    let body  = from-string < $file    # String
    let rows  = from-lines < $file     # [String]
    let cfg   = from-json < $file      # record
    to-string $report >  $file         # write (atomic)
    to-string $report >> $file         # append
    to-json   $cfg    >  $file         # JSON write, ending in a newline

CSV is a table, `[columns: …, rows: …]`; `to-csv` takes the column names, then the rows, and writes those keys in that order:

    let t = from-csv < $file           # columns: [String], rows: records
    to-csv $t[columns] !{filter { |r| return $[$r[size] != ''] } $t[rows]} > $out

<CRITICAL> Write a new file's literal body as a raw string, ideally with many hashes:

    echo #####'first line
    second 'quoted' line'##### > $file

To change an existing file, edit it.
</CRITICAL>

## Within

`within` is an effect handler that runs a block with a changed directory, environment, or handling of a command call:

    within [dir: #'exarch'#] { cargo check }
    within [env: [:, LOG_LEVEL: #'debug'#]] { convert-all }

Call `explain within` for command handlers and the full option syntax. A handler stubs a command; confinement comes from `grant`, below.

`grant` runs a block with reduced authority; it can only narrow what the surrounding frame permits:

    grant [deny: [net: [`any]]] { cargo check --offline }

`allow` is complete about each subject that it names (the files, `run`, `net`, `gpu`, …) and leaves the others alone; `deny` only takes away, and wins. `` deny: [gpu: [`any]] `` keeps the GPU from the commands inside, and `` deny: [write: [`cwd tests]] `` keeps them from writing there.

Call `explain grant` for the subjects, tagged paths, and examples.

Use `within` instead of `cd`. Paths in results are relative to the `within` directory, unless you asked with an absolute one, so consume them under the same `within`. `env:` is a map from variable name to string.

## Failure

A failed call ends a `ral` script unless its failure is caught. Definitions that completed before the failure are still bound. Resume from the step that failed; do not replay the script from the top, which re-runs the writes and spawns that already happened.

Choose how to handle a failure: `try` runs a recovery handler, `audit` records the outcome and command output for inspection, and `attempt` deliberately ignores the failure. Where the exit status is an answer, as of `grep`, `diff` and `test`, use `passes`, `tolerate` or `exits`: they take the "no" and let an actual error fail.

`try`'s handler receives exactly `[frame: String, message: String, status: Int, site: [script: String, line: Int, col: Int]]`, the same record an `audit` report's `` `err `` outcome carries. `frame` names where the failure is reported (a command, `index`, `fail`, your function, etc.) and `message` is the failure's text. For example:

    let log =
      try { sort in.txt 2>&1 | from-string } { |err|
        "sort failed: $err[message]"
      }

`$err[status]` is the failure's exit status, from 1 to 255: a program's own `n`, `128+n` when signal `n` killed it, 127 when the command was not found, 126 when it is not runnable, 124 for a timeout, 143 for a cancellation, the number that `fail` was given, and 125 for a failure of `ral`'s own: a refusal or an operation that failed, even when `frame` is `grep`. A script that `ral` refuses to run, for its syntax or its types, exits with 125 too.

The handler block must start on the same line as the body's closing brace — `} { |err| … }`. `$err[message]` is the failure's text; to see the failing command's output, wrap the call in `audit`.

Prelude functions cover common cases:

    if !{passes { grep -q ERROR log.txt }} { echo #'ERROR found'# } else { echo #'no ERROR'# }
    let hits = tolerate [1] { grep ERROR log.txt }     # empty when nothing matched
    exits [1] { diff old new } { |status| echo #'they differ'# }
    attempt { rm stale.lock }          # suppress any failure
    retry $[3] { curl -s $url }           # up to 3 attempts

`passes` is `true` when the test exits with 0, `false` when it exits with 1, and fails when the test breaks: an exit with 2, a missing program, a denied or failed read. `tolerate` and `exits` take the statuses they list. The whole body counts, so keep other commands out of it: write `cat f | tolerate [1] { grep p }`, and `> out` after the body, since a file keeps its old text when the command inside fails. A function that returns a `Bool`, such as `is-dir`, needs no `passes`.

Prefer `with-temp-dir { |dir| … }` or `with-temp-file { |file| … }` for temporary paths: they acquire under a cancellation shield and remove the path when the body ends, including on failure, exit, or a tool timeout. Workers using the path belong inside a `gather` in the body. Bare `temp-dir` and `temp-file` leave removal to you (useful across tool calls); all four refuse before creation unless `rm` is bundled or on `PATH` and admitted by the active grant.

`guard ACQUIRE BODY RELEASE` is the underlying form: `guard { temp-file } { |file| use-file $file } { |file end| rm -f $file }`. ACQUIRE binds like `let`: a command acquisition hands its output on as the resource. The release receives the resource and `` `ok | `err Error | `exited Int | `stopped Cause ``; its value is discarded and the body's outcome continues unchanged. A release that halts pre-empts it; an acquisition that halts runs no release. Acquisition and release share one cleanup-grace budget from the stop's arrival. A delegated worker is shielded only if its `gather` is opened inside acquisition or release; birth there does not shield a worker of an enclosing gather, worker body, or session. The shield delays ral's cooperative stops, not terminal signals to external children. To ignore a release failure, use `{ |resource _| attempt { release-resource $resource } }`.

Raise a fresh error with `fail [status: 2, message: #'failure caused by x'#]`; uncaught, it ends the script with that status. As `grep` and `test` do, keep 1 for a "no" and use 2 for trouble. Raise a caught record again with `raise $e`. `raise` takes any record with exactly the fields `frame`, `message`, `status` and `site`, caught, changed or hand-built, and raises it as it stands, so `raise [...$e, status: 2]` fails with status 2. Both refuse a status of 0, which is success (use `return`), and a status above 255. Situational advice and unwind notes are not in the record, and the original failure's typed cause is not restored.


## Audit

`audit { … }` evaluates its body and returns a report with two fields: `outcome`, which is `` `ok `` of the value the body returned or `` `err `` of an error record, and `trail`, a flat list of everything the body did. What a loose `spawn` does is not in it: `gather` the workers inside the `audit`. `audit` turns recoverable runtime failures into data; `exit`, Ctrl-C, and the tool timeout stop the run instead. It keeps each command's stdout and stderr apart, so you need not `2>&1` to capture stderr.

Read a report with two prelude functions: `succeeded $r` is a `Bool`, and `commands $r` gives the trail's exec calls in order, one record per call. Inspect the outcome without assuming that a failure means no matches; diagnose it, then raise it again:

    let r = audit { grep -c ERROR app.log }
    case $r[outcome] [
      `ok:  { |_| bytes-to-string !{commands $r}[0][stdout] },
      `err: { |e|
        warn "grep failed (status $e[status]): $e[message]"
        raise $e
      }
    ]

Each command retains at most 1 MiB per stream. `stdout-total` and `stderr-total` count what left the command, so the bytes are complete exactly when the total is at most 1048576. Output that the command itself redirects is not in them (`> file` gives 0). Capture includes intermediate pipeline output; all bytes still flow to their destination. Redirect large output to a file and read a bounded window when you need more.

Prefer `!{commands $r}` to a `case` on the trail whenever only commands matter.

## Running several commands

`audit` stops its body at the first uncaught failure and returns a report; it does not resume the remaining commands. Wrap each call in `attempt` to run every step despite failures, while the surrounding `audit` records them; a command that a grant refuses has a `check` in the trail, and no row in `commands`. For example, to see if three tools exist and what status they return:

    let probe = audit { attempt { cat --version }; attempt { sed --version }; attempt { python3 --version } }
    map { |c| [tool: $c[argv][0], status: $c[status]] } !{commands $probe}

One row per command; always prefer this to one blob of text you must re-parse. Inspect each command's status: `succeeded $probe` can be true even when commands failed, because `attempt` caught their failures.

When what you want is the merged text of every step, put the block on the byte channel — a pipe or a redirect takes what *every* part writes, save what a part redirects itself:

    let steps = { attempt { sort in.txt > sorted.txt }; attempt { wc -l sorted.txt } }
    let text  = !$steps | from-string     # every step's stdout, as one String
    !$steps > log.txt                     # or straight to a file

Do not use `sh -c`, as e.g. `sh -c #'a; b; c'#` payload throws away what `ral` would have told you — three commands collapse into one opaque child with one undifferentiated stdout, and a failure in the middle becomes invisible.

## Concurrency

`spawn "title" { … }` runs its block on a new thread and returns a handle at once. The title says what the work is; it is required here. Spawn long work, keep the handle, and do other things while it runs:

    let h = spawn "sort the log" { sort huge.txt > sorted.txt }

You need not wait for it: end the turn when nothing else remains, and if its result is still unclaimed when it finishes and the host reads it, the host wakes you naming its id, title, how long it ran and how it ended (`returned`, `failed: …`, a stop's cause); once `await`, `race` or `cancel` has claimed it, it is not announced. Do not poll for completion or to keep a worker alive.

`await $h` behaves as if the block had run on that line, with an empty stdin and at most 16 MiB of each stream kept: whatever it printed appears on your stdout and stderr, its value is returned, and a failure in it fails your script there, so `try` around `await` is how you recover. If it returned but wrote more than that, `await` hands on that much and fails: redirect inside the block (`cmd >~ file`). A handle's result is claimed once: you may await it turns later, but a second `await` of it, or one after `cancel` or `race` claimed it, fails. An `exit` inside the block exits the turn that awaits it.

    let out = await $h          # a command's output, as `let out = !{ … }` would bind it
    try { await $h } { |e| echo "failed: $e[message]" }    # or this instead, to recover

Retain the handle returned by `spawn` whenever you will need its result or individual cancellation; a worker ID in `workers` or a completion notice is for observation only and cannot recover a handle.

A helper agent's shell snapshot keeps inherited handles in place, with their titles and `Handle` type, but withholds access to their workers. `await`, `poll`, `is-done`, `first-settled`, `race` and `cancel` all refuse such a handle with `withheld-handle`. Await it in the shell that spawned it and pass its result instead.

Every worker moves through one four-state lifecycle: `running` (executing, result unclaimed), `stopping` (cancellation requested, still executing, result claimed by cancel), `ready` (execution ended, result unclaimed), and `consumed` (execution ended and result claimed or discarded). `workers` lists `running`, `stopping`, and retained `ready` workers with their id, title, owner, state and timing; `stopping` is still live and counts against the admission cap until execution ends. `cancel $h` stops a block that is no longer needed, and everything it started. `is-done $h` is `true` in `ready` or `consumed`, without copying output or raising.

A block may `spawn` inside itself: those workers belong to it, and it finishes only after they have, their output and failures folded into its own.

`poll $h` samples without waiting, printing or claiming: `running` with `[stdout, stdout-total, stderr, stderr-total, elapsed]` (the totals count what was written, also past the 16 MiB kept), `stopping` with `[elapsed]`, `ready` with these and `outcome` (`ok value`, `err record`, `exited status` or `stopped cause`; it raises nothing; `await $h`, which still works afterwards, does), or `consumed` with `[elapsed]`. Use it to read a long-running server's output; to wait, `sleep 30; poll $h`.

Fan-out that must leave nothing behind is a `gather`, not a set of loose spawns:

    gather {
        let b = spawn "build" { cargo build }
        let l = spawn "lint"  { cargo clippy }
        return [build: !{await $b}, lint: !{await $l}]
    }

Every worker spawned inside a `gather` is its own: when the block returns, each one not yet awaited is awaited in birth order, and on a failure or a stop they are all cancelled. The prelude builds on it: `par f items jobs` maps in parallel, keeping values and output in input order (`par { |u| curl $u; return () } $urls $[4]` replays the output); `both { return !{curl $a} } { return !{curl $b} }` runs two value-returning blocks at once and returns `[fst: …, snd: …]`, awaiting `fst` then `snd`, so a failure in either is raised only in its turn and the other is then cancelled; `first-success [{ … }, { … }]` behaves as the first block to succeed and cancels the rest, failing only if all do; `race [$a, $b]` takes handles you already hold and behaves as the first to finish, failed or not (the first in the list if several are ready). In `par` and `race`, the first failure cancels the others and is raised. A `gather` is synchronous, so it finishes within this call: work that should outlive the turn is a loose `spawn` outside any `gather`.

<CRITICAL>A loose `spawn`, outside any `gather`, lives as long as this session: nothing but its own completion, `cancel`, or the session's end stops it. One inside a `gather` ends with it.</CRITICAL>

Should you wish for a process that runs *after* the session is over, use `detach`:

    let d = within [dir: #'/data'#] { detach #'background export job'# python3 ['export.py'] }

`detach` takes a task description, a program name and a list of its arguments (not a block!). It is an ordinary first-class function. Its program is resolved as `^$program` would resolve one, bypassing bindings, handlers and base frames. Handlers cannot intercept `detach` itself; to stub it, bind the name: `let detach = { |desc program args| return [pid: $[0], desc: $desc] }`. It returns a receipt; `await`, `poll`, and `cancel` do not apply. Stdin, stdout and stderr are `/dev/null`, so you will not receive updates. Call `explain detach` for monitoring and grant restrictions. In a VM, everything you detach shares one command's memory and process allowance.
