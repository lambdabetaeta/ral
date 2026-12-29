# ral — a tutorial

Like every shell, `ral` runs commands:

    ls
    cat notes.txt | wc -l
    echo "hello" > greeting.txt

It also has values, functions, structured data, typed pipelines, concurrency,
and scoped authority. You do not need those ideas all at once.

This tutorial starts with the shell you need today. Each section adds one idea.
The last sections explain the model underneath.

To install it on Linux or an Apple silicon Mac:
`curl -fsSL https://lambdabetaeta.github.io/ral/scripts/install.sh | sh`.
Windows has an [installer](https://github.com/lambdabetaeta/ral/releases/latest).

## 1  Commands

A command name comes first. Its arguments follow:

    ls -la /tmp
    git status --short
    make -j4

`|` connects commands. External commands send bytes through the pipe:

    cat access.log | grep ' 500 ' | wc -l

Newlines and `;` sequence commands. Failure stops the sequence, so `make` runs
only if `./configure` succeeds:

    ./configure
    make
    make install

`?` supplies a fallback:

    curl -fsS $primary ? curl -fsS $fallback
    cat VERSION ? echo unversioned

There is no command-level `&&` or `||`. Sequencing already stops on failure;
`?` handles the failure.

Redirects look familiar:

    command > output.txt
    command >> log.txt
    command < input.txt
    command 2> errors.txt
    command > output.txt 2>&1

Each stream (stdin, stdout, stderr) takes at most one redirect, and `2>&1` sends stderr wherever stdout goes, wherever it is written; `cmd > a > b` and `cmd 2> e 2>&1` are parse errors.

`>` is atomic for regular files: a reader sees the old file or the complete new
file, never a half-written file. `>~` is the streaming form for live logs and
FIFOs.

There is no `1>&2`. To tell the human something without putting it on the byte
channel a caller may be binding, say it:

    warn "no matches under $dir"

## 2  Values and bindings

`let` gives a value a name. Use `$name` to retrieve it:

    let name  = 'Ada'
    let port  = 8080
    let debug = true

    echo "$name is listening on $port"

The first important rule is:

> A bare word in command position runs a command. A quoted word is data.

The second is that **a bare word is text, digits included, and a number is
written in `$[…]`**, as in `nth $[2] $hosts`. A program takes words, so its
arguments need none: `head -n 5`.

These definitions do different things:

    let greeting = 'hello'   # bind the String "hello"
    let greeting = hello     # run hello and bind its stdout

Capturing a byte-producing command gives you its UTF-8 stdout as a `String`,
with one trailing newline removed:

    let branch = git branch --show-current
    let host   = hostname
    let count  = wc -l < notes.txt

    echo "$branch on $host has $count lines of notes"

A `let` captures a command's stdout even through a bound block or function.
A value-returning computation instead binds its result. Use `| from-line` to
decode stdout explicitly:

    let f    = { hostname }
    let x    = f               # binds the host name as a String; no streamed stdout
    let host = f | from-line   # explicitly decodes the same output

A bare word runs a command only at the head of a command. In a list, record,
argument, or `return`, it is a string:

    let colours = [red, green, blue]
    echo green

To run a program named by a quoted or computed text, put `^` before it:

    ^'./my tools/run' --all
    ^"$dir/bin/x" a
    let tool = 'rg'            # quoted: the name, not what it prints
    ^$tool TODO

A path at the head, `./configure`, is short for `^./configure`. `^ls` also
reaches the program `ls` when a binding has taken the name.

Bindings are immutable. A later `let` shadows an earlier binding; it does not
change it:

    let n = $[1]
    let n = $[$n + 1]

ral never word-splits a value:

    let file = 'my report.txt'
    rm $file                       # exactly one argument

Quote when you want to join values and text into one argument:

    echo "$dir/report.txt"
    curl "$host:$port/api"

Outside quotes, `$dir/file` is not concatenation.

### Strings

Single quotes are literal. Double quotes interpolate:

    echo 'literal: $name \n !{date}'
    echo "hello $name"
    echo "host !{hostname}, sum $[2 + 3]"

Inside double quotes, `$name` inserts a binding, `$record[field]` inserts a
field, `!{command}` runs a command, and `$[…]` computes an expression. The
escapes are `\n`, `\r`, `\t`, `\e`, `\\`, `\"`, `\$`, `\!`, and `\u{…}`; a dollar
sign is always `\$`. A `~` in quotes is text, so a path under the home directory
that needs quotes is `"!{home}/my folder"`.

Only text, numbers, and `true`/`false` interpolate directly; `()` is nothing to
print. Convert collections and bytes explicitly; blocks and handles have no
text:

    echo "items: !{str $items}"

`$(name)` marks the end of a name:

    echo "$(name)[old]"
    echo "$(os)-$arch"

Raise the hash level when literal text contains apostrophes:

    let message = #'it's working'#
    let code = ##'
    print('hello')
    '##

Both string forms may span lines. `dedent` removes the line break that opens
the literal, the one that closes it, and the indentation that all non-blank
lines share:

    let query = dedent '
        SELECT name
        FROM users
    '

There are no heredocs. `<<` feeds a string to stdin:

    sqlite3 app.db << $query
    cat << #'first line
    second line
    '#

## 3  Blocks and functions

A block `{ … }` stores a command without running it:

    let clock = { date +%s }

Force it to run:

    clock
    !$clock
    !{date +%s}

A bound block in head position is forced implicitly. `!$clock` is explicit.
`!{…}` makes and forces an anonymous block, which is useful inside an argument
or expression.

`!` means **force**, never logical negation. Logical negation is `not`.

Blocks may take space-separated parameters:

    let greet = { |name|
        echo "hello, $name"
    }

    greet Ada
    greet 'Grace Hopper'

Commas do not separate parameters:

    { |left right| $[$left + $right] }   # two parameters
    { |left, right| () }                 # error: a comma

A block returns its last command's result. `return` says what a block's value
is; it does not leave early. Choose with `if`:

    let absolute = { |x|
        if $[$x < 0] { return $[-$x] } else { return $x }
    }

Blocks are lexically scoped. They remember the values visible at definition,
and their local bindings disappear at the closing brace:

    let outer = 'kept'

    !{
        let temporary = 'gone soon'
        echo "$outer, $temporary"
    }

    echo $temporary   # not bound here

Multi-parameter blocks are curried:

    let add      = { |x y| return $[$x + $y] }
    let add-five = add $[5]
    add-five $[3]                           # 8

A block may also return a block, and arguments left over go to it:

    let scale = { |k| let twice = $[$k * 2]; return { |x| $[$x * $twice] } }
    scale $[5] $[3]                         # 30

A function in ral is a parameterised, stored command.

## 4  Expressions and control flow

Arithmetic, comparison, and Boolean logic live in `$[…]`:

    $[$x + 1]
    $[$width * $height]
    $[$count % 2]
    $[$x >= 0 && $x < 10]
    $[not $done]

Arithmetic and ordering require numbers, and text is read as one with `int` or
`float`. `&&`, `||`, and `not` require booleans; there is no
truthiness conversion. `/` on two integers is integer division.

`if` takes a `Bool` and block branches:

    if $debug { echo 'debug logging enabled' }

    if $[$mode == 'check'] {
        echo checking
    } elsif $[$mode == 'build'] {
        echo building
    } else {
        fail [status: 1, message: "unknown mode: $mode"]
    }

A two-armed `if` returns a value:

    let sign =
        if $[$n < 0] { return negative }
        else         { return nonnegative }

`==` inside `$[…]` compares data structurally, both sides of one type. `<`, `>`,
`max` and `sort-list` take numbers only; `sort-text` sorts text, and `sort-text-by` sorts by a text key.

Failure and falsehood are different:

    if !{exists $path} { echo present }   # branch on Bool
    cat $path ? echo missing              # recover from failure

`exists` returning `false` is a successful computation. `?` reacts only to
failure.

## 5  Structured values

Lists and records share square brackets:

    let hosts  = [web-1, web-2, web-3]
    let server = [host: 'db.example.com', port: 5432]

    $hosts[0]
    "$server[host]:$server[port]"

Entries use commas. `[]` is an empty list; `[:]` is an empty map. A record has
known fields, possibly of different types: `["user name": 'Ada', age: 36]`
is a record too. A map has string keys that are data and values of one type.
Any computed key makes the literal a map; `[:, …]` builds a map on written keys:

    let key   = 'staging'
    let ports = [$key: 8080, production: 443]
    let fixed = [:, staging: 8080, production: 443]

The key says what you read: `$server[host]` and `$server["host"]` read a
record field, `$hosts[0]` a list element, and `$ports[$key]` a map value.
For a computed list position, write `nth $i $hosts`, not `$hosts[$i]`.

`...` spreads collections and command arguments:

    let defaults = [host: localhost, port: 8080]
    let config   = [...$defaults, port: 9090]

    let flags = [-l, -a]
    ls ...$flags ...$directories

A spread of a record comes first, and the fields written after it replace the ones
it already has; it never adds one. A map takes spreads anywhere, and a later entry
replaces an earlier one:

    let given = [:, web: 9090]
    let ports = [:, web: 8080, db: 5432, ...$given]   # web is 9090

Patterns take values apart:

    let [first, ...rest] = args
    let [host: host, port: port] = $config
    let [name: name, address: [city: city]] = $person

A field that isn't there is a type error, found before the run; a list of
another length fails when it is matched, and `try` can catch it. One `$[…]`
serves a whole list or record, so `range $[1] $[5]` returns `$[[1, 2, 3, 4]]`.

### Collection functions

Blocks are values, so functions can take them:

    let ns = $[[1, 2, 3]]
    map    { |x| return $[$x * 2] } $ns          # $[[2, 4, 6]]
    filter { |x| return $[$x > 2] } $ns          # $[[3]]
    fold   { |s x| return $[$s + $x] } $[0] $ns  # 6

`map` collects the values your block returns; `fold` needs the next
accumulator back at every step. A command alone won't do. Use `each` to run
commands, or return the captured text to collect it:

    each { |f| echo $f } [1, 2]            # prints 1 and 2
    map { |f| return !{echo $f} } [1, 2]   # ["1", "2"]

`for` is `each` with the data first:

    for $hosts { |host|
        echo "checking $host"
        ping -c 1 $host
    }

There are no mutable loop counters. Carry state through `fold`, or use a
tail-recursive block. Tail calls reuse the current frame.

A named function used as data needs `$`:

    map $upper [hello, world]   # [HELLO, WORLD]
    map upper  [hello, world]   # refused: "upper" is text

Only head position invokes a bound block implicitly. Use `explain NAME` for
the current signature of `map`, `first-where`, `sort-list-by`, `group-by`, and the
rest of the prelude.

### Variants

A variant says that a value is one of several alternatives:

    let result =
        if !{exists $path} { return `found !{file-info $path} }
        else              { return `missing }

`case` handles each alternative:

    case $result [
        `found:   { |info| echo "$path: $info[size] bytes" },
        `missing: { |_| echo "$path: not found" },
    ]

The arms are written out at the `case` itself, which is what lets the type
checker prove they cover every alternative the value can be. A tag without a
payload binds `()`; `_` ignores it. An arm may also name what to run —
`` `missing: $explain `` runs `$explain` on the payload — but the list of arms
is always there to read.

When only some tags matter, a last arm `_:` takes all the others. It receives
the variant itself, tag and payload:

    case $report[outcome] [
        `ok: { |_| return true },
        _:   { |_| return false },
    ]

## 6  Pipelines, codecs, and files

ral has one pipeline. `|` is an operating-system byte pipe: the stage on its
left writes its standard output into the standard input of the stage on its
right. Position is the whole of the wiring:

    cat data.txt | sort | uniq

Neither side has to use the pipe. A stage may write nothing, and a stage may
never read. What `|` never carries is a value: a non-final stage must be a
command, and the pipeline's value is the final stage's.

Each stage must be a command ready to run. A function still waiting for an
argument is a type error, because there is nothing there to start:

    cat notes.txt | fold-lines { |n line| return $[$n + 1] }        # error
    cat notes.txt | fold-lines { |n line| return $[$n + 1] } $[0]   # runs

Apply such a stage to its argument rather than piping into it. The second line
runs and returns the number of lines.

Codecs cross between bytes and values:

| Decoder | Bytes become |
|---|---|
| `from-line` | one `String`, trailing newline removed |
| `from-string` | one `String` |
| `from-lines` | a list of strings, one per line |
| `from-json` | a ral value decoded from JSON |
| `from-jsonl` | a list of values, one per line of JSON |
| `from-csv` | `[columns: …, rows: …]`: the header's names and the header-keyed rows, checked as records or maps where used |
| `from-bytes` | a `Bytes` value |

The encoders are `to-line`, `to-string`, `to-lines`, `to-json`, `to-jsonl`,
`to-csv`, and `to-bytes` — each writes its value's encoded bytes; `to-csv` also takes the
column names first. `to-json` ends its output with a newline, which a capture drops. `to-bytes` is
`from-bytes`'s inverse and takes a `Bytes` value; ral has no byte literal, so
`ints-to-bytes` writes bytes given as numbers, and
`ints-to-bytes $[[104, 105]] | from-bytes` is how a `Bytes` value is minted.

Decode while bytes are flowing, and let the decoder be the last stage. Its
returned value is the pipeline's, and `let` binds it:

    let branch = git branch --show-current | from-line
    let config = curl -fsS $url | from-json
    let table  = curl -fsS $csv-url | from-csv

JSON keeps text and numbers apart, and nothing warns you: `to-json [port: 80]`
writes `"80"`, and `to-json $[[port: 80]]` writes `80`.

`from-csv`, like `from-json`, checks data against the shape your script uses.
A written key reads a row as a record; a computed key reads it as a map:

    let table = from-csv < servers.csv
    map { |row| $row[host] } $table[rows]

Cells are text, even when they contain digits. Use `int $row[port]` to parse a
number; arithmetic directly on that cell fails at `from-csv`, naming the column
and the line that needed a number.

`to-csv` takes the column names, then the rows, records or maps, and writes the
header and those columns of each row in that order. A key not named is left out;
a row that lacks a named column is refused:

    to-csv [host, port] [[host: db, port: 5432, enabled: true]] > servers.csv

So a filter keeps the file's column order, and a table with no rows its header:

    to-csv $table[columns] !{filter { |row| return $[$row[host] != db] } $table[rows]}

Every cell must be text, a number or a boolean. Numbers and booleans are written
as `str` writes them, and read back as text. An invalid cell names its row index
and key before anything is written.

A value already in hand is not on any pipe. Encode it into one first, or read
the file directly:

    let config = to-string $text | from-json   # right
    let config = from-json < $path             # right

    let config = $text | from-json             # refused

The last line is refused before anything runs. `$text` is a value, which reads
and writes nothing, so the string could never reach `from-json`. For the same
reason a redirect on a value, such as `$text > out`, is refused.

`|` moves bytes: a stage feeds the next by writing, and the pipeline's value is
its final stage's. The type checker checks every stage before a process starts.

Values compose by application, not by `|`:

    let evens   = filter { |n| return $[$n % 2 == 0] } !{range $[1] $[10]}
    let doubled = map { |n| return $[$n * 2] } $evens

File I/O is a redirect plus a codec:

    let body   = from-string < $path
    let rows   = from-lines < $path
    let config = from-json < $path

    to-string $body > $path
    to-json $config > $path
    echo $line >> $log

Mutations use `cp`, `mv`, `rm`, `mkdir`, and the other bundled tools. Queries
return values:

    glob #'src/**/*.rs'#
    list-dir $path
    file-info $path
    line-count $path
    exists $path
    is-file $path

`map-lines`, `filter-lines`, `each-line`, and `fold-lines` read the byte pipe a
line at a time, in bounded memory, so they belong in a pipeline:

    cat access.log | filter-lines { |line| re-match ' 500 ' $line } | wc -l

As with lists, the block for `map-lines` returns a value, `filter-lines`
needs a Boolean, and `fold-lines` needs the next accumulator. Use `each-line`
for a command whose output should pass through.

`from-lines` instead reads to the end and returns a list, so it ends the
pipeline like any other decoder:

    let commits = git log --oneline | from-lines
    take $[5] $commits

Every line reader splits the same way: a line ends at `\n` or `\r\n`, and the
last line need not end at all. `to-lines` ends every line with `\n`.

## 7  Scripts, scope, and modules

A script begins:

    #!/usr/bin/env ral
    let [target, port] = args
    echo "deploying to $target on $port"

`args` returns only user arguments. Forward them with `...!{args}`. `$SCRIPT`
is the current file's path. The shell's own state is read by builtins, not
variables: `env` reads environment variables, `nproc` is the CPU count,
and `cwd`, `home`, and `user` are what they say. Each `env` call is checked
against its use: `!{env}[HOME]` checks that field is present, while
`keys !{env}` uses a map. Environment values remain text.

Use `within` for a scoped directory or environment:

    within [dir: build] {
        cmake ..
        make -j !{nproc}
    }

    within [env: [:, RUST_LOG: debug, PORT: 8080]] {
        cargo run
    }

`env:` is a map from variable name to text, which `8080` already is. At the closing brace the environment is as it was, and
with `dir:` so is the directory. Without `dir:`, a `cd` inside stays. Functions
called inside the block see the active overrides, even if defined elsewhere.

`use` links a module when your script is checked, then runs it when reached
and returns its public bindings:

    let strings = use 'lib/strings.ral'
    $strings[trim] '  hello  '

Write the path as a constant word or a quoted string without interpolation;
computed paths are refused. A relative path names a file beside the
containing script, or relative to the session's cwd when there is no file.
bare `~` and `xdg:` heads expand (a quoted `'~/x'` is a folder called `~`), and
absolute paths are used as written. There is
no search list or implicit extension.

The module sees only natives and the prelude, not your script's `let`s or
rc helpers. Bindings beginning with `_` stay private. Each public binding has
its checked type, including polymorphism; missing exports and wrong argument
types are caught before your script runs. An export whose shape a decoder
left undecided is refused: use it at the intended type inside the module,
or export text and decode it in the caller.

Modules are read afresh on each check, not each function call. A `use`
inside a function runs the checked module body on every call, but does not
read the file again. An earlier `cd`, `within`, or `grant` in the same script
cannot change the path or permission used to read it at check time.
Missing files, denied reads, module compile errors, and import cycles are
compile errors of your script, not failures `try` can catch.

## 8  Failure and audit

Failure propagation is always on. A nonzero exit, `fail`, or a runtime error
stops the current computation unless something handles it.

`try` catches a failure:

    let config = try {
        return !{curl -fsS $primary | from-json}
    } { |error|
        echo "primary failed: $error[message]"
        return !{curl -fsS $fallback | from-json}
    }

Keep the handler on the same line as the body's closing brace: `} {`.
The handler receives exactly `[frame, message, status, site]` (SPEC §7.1).
`frame` names the failing frame: a command, an operation such as `index`, or
`fail` itself. `message` is the failure's text; it is not the command's stderr.
`status` is its exit status, from 1 to 255: the command's own `n`, `128+n` for
signal `n`, 127 for a missing command, the number given to `fail`, or 125 for a
failure of ral's own. `site` is always `[script: String, line: Int, col: Int]`.

Raise a status and a message, or raise a record:

    fail [status: 2, message: 'usage: deploy HOST']
    try { risky-work } { |error| raise $error }

An unhandled `fail` ends the script with its status. Keep 1 for a "no" and use 2
for trouble, as `grep` and `test` do. `raise` takes any record, caught or
hand-built, as it stands. Both refuse a `status` of 0 (use `return`) or above
255. A caught error is plain data, so raising it again does
not restore its typed cause or the hints that cause determined.

Use `with-temp-dir` for a temporary workspace. It acquires the directory
under a cancellation shield and removes it when the body ends, including on
failure, `exit`, or a stop:

    with-temp-dir { |dir|
        let temporary = "$dir/download"
        curl -fsS -o $temporary $url
        consume $temporary
    }

`with-temp-file { |file| … }` does the same for one file. A worker using the
path belongs inside a `gather` in the body, so removal waits for its work.
Bare `temp-dir` and `temp-file` leave removal to you; all four helpers refuse
before creating anything if `rm` is unavailable or denied by the active grant.

For other resources, `guard ACQUIRE BODY RELEASE` is the underlying form:

    guard { acquire-resource } { |resource|
        use-resource $resource
    } { |resource end|
        release-resource $resource
    }

The release sees the resource and an ending: `` `ok ``, `` `err error ``,
`` `exited status ``, or `` `stopped cause ``. Its value is ignored; the body's
original outcome continues. A release that halts pre-empts that outcome. If
acquisition halts, no release runs. Acquisition and release share the host's
one cleanup-grace budget from the stop's arrival (SPEC §7.6). If acquisition
or release delegates to a worker, open its `gather` inside that operand to
shield it: workers of an already enclosing gather, worker body, or session
do not gain the shield merely by being spawned there. The shield holds off
ral's cooperative stops, not terminal signals to external children.

The prelude contains common policies:

    retry $[3] { curl -fsS $url }
    attempt { rm stale.lock }
    passes { grep -q ERROR log.txt }        # Bool
    tolerate [1] { diff old new }           # 1 counts as success

`grep`, `diff` and `test` answer with their exit status: 0 is yes, 1 is no, and 2
is trouble. `passes` runs such a test: it is `true` if the test passes and
`false` if it does not, with 1. A test that breaks, for a bad pattern,
a missing program or anything else, fails as any command does. `tolerate` lets
the statuses it lists count as success, and under both is `exits`, which hands a
listed status to a handler:

    exits [1] { diff old new } { |_| echo 'they differ' }

A failure of ral's own, as a refused read, has 125, so it is never taken for a
"no". For whether a command
failed at all, write `try { cargo check -q; return true } { |_| return false }`.

`audit` turns success or failure into a report — `[outcome, trail]`:

    let report = audit { make -j4 }
    echo !{bytes-to-string !{commands $report}[0][stderr]}

`outcome` is `` `ok `` of the body's value or `` `err `` of the very record
`try` would have handed a handler, so failure reads the same either way:

    if !{succeeded $report} { echo built } else { echo 'build failed' }

    case $report[outcome] [
        `ok:  { |value| return $value },
        `err: { |error| echo $error[message] },
    ]

`trail` is the flat list of what the body did, the work of its `gather`s
included; at the prompt, a `spawn` outside any `gather` belongs to the session
and leaves only its birth. Each
entry is an envelope — source location, timing, working directory, principal —
around one `what`, a variant tagged `` `command ``, `` `write ``, `` `read ``,
`` `check ``, or one of their kin. Entries stand in the order in which their thread settled them,
so a command follows what happened within it; pipeline stages follow in written
order and a `gather`'s workers in birth order. Their `start`/`end`
intervals say which contained which. `commands $report` picks out the
`` `command `` payloads — `argv`, status, origin, stdout, stderr, error — and is
what you want whenever only commands matter.

`ral --audit script.ral` prints the same report for a whole script as JSON on
stderr; add `--pretty` for indented JSON.

## 9  Concurrency

`spawn` runs a block on another thread and returns a handle at once. The
string before the block is its title, which says what the work is:

    let tests = spawn "tests" { cargo test -q }
    let lint  = spawn "lint" { cargo clippy -q }

    # do other work

    await $tests
    await $lint

`await` behaves as if the block had run on that line: its output appears
here, its value is returned, and its failure is raised here, so put the
`await` inside `try` to recover. `let log = await $tests` binds the output, as
`let log = cargo test -q` would. The interactive shell lets you leave the
title out, `spawn { cargo test -q }`; an agent host requires it. There is no
trailing `&`: a POSIX `&` makes a job for `fg`/`bg`, while `spawn` makes a
worker you `await`, so ral asks you to say which you meant.

A handle's result is claimed once: a second `await` of it fails, as does an
`await` after `race` or `cancel` claimed it. `poll` checks without blocking,
printing or claiming, and never fails merely because the result was claimed:
it returns `` `running `` with the output so far and the seconds elapsed,
`` `stopping `` with the elapsed time while a cancelled worker finishes,
`` `ready `` with the output, the time it took, and how the block ended
(`` `ok `` with the value, `` `err `` with the error record, `` `exited `` with
the status, or `` `stopped `` with the cause), or `` `consumed `` with the time
it took after the result was claimed. `poll` only looks: a failure or an `exit`
in the block reaches your script where the block is awaited, by `await` or by
the `gather` that owns it.
A `` `ready `` handle can still be awaited after `poll`. `is-done $tests`
returns `false` while `` `running `` or `` `stopping `` and `true` once
`` `ready `` or `` `consumed ``. `cancel $tests` stops a worker, and everything
it started. A `spawn` inside a spawned block belongs to that block, which
finishes only after it has, its output and failure folded into its own.

Every worker has a numeric id beside its title. `workers` lists the live and
unclaimed ready workers, one record each with its id, title, owner, state and
timing:

    workers

`workers` is status data, not handles: an id cannot reconstruct a handle, so
keep the handle returned by `spawn` or `watch` in a binding when you need to
`await`, `poll`, `is-done`, or `cancel` that worker.

Fan-out that must leave nothing running is a `gather`, a block that owns
the workers spawned inside it:

    gather {
        let t = spawn "tests" { cargo test -q }
        let l = spawn "lint"  { cargo clippy -q }
        return [tests: !{await $t}, lint: !{await $l}]
    }

When the block returns, every worker in it that no one has awaited is awaited
in the order it was born; when it fails or is interrupted, they are all
cancelled. The prelude builds the common shapes on it:

    par { |file| convert $file; return () } $files !{nproc}
    both { return !{cargo test -q} } { return !{cargo clippy -q} }
    first-success [{ fetch-from a }, { fetch-from b }]
    race [$first, $second]

`par` is a bounded parallel `map`: it collects returned values and replays
output in input order. Here `return ()` lets `convert`'s output through and
gives `par` a value for each file. To collect the text instead, use
`{ |file| return !{convert $file} }`.
`both` runs two value-returning blocks at once and returns `[fst: …, snd: …]`;
it awaits `fst` then `snd`, so a failure in either is raised in its turn and
the other is cancelled. `first-success` runs several blocks and behaves as the
first to succeed, cancelling the rest; it fails only if all do, as the last to
fail did. `race` takes handles you already hold: it claims the first it finds
finished, failed or not, looking in list order, and cancels the others. In
`par` and `race` the first failure cancels the others and is raised, and Ctrl-C
cancels them all. A gather leaves nothing running when it returns.

A script is a `gather` too. When it reaches its end, every worker it has
neither awaited nor cancelled is awaited, its output follows the script's, and its failure or `exit`
is the script's; so `spawn { write-report }; echo done` writes the report, and
fails if the report does. A script that fails or `exit`s first cancels them.
`cancel` a server you started before the script ends, or the script waits for
it. At the prompt workers outlive the command that spawned them.

`watch build { make -j !{nproc} }` is a spawn that streams labelled output.
Spawned blocks inherit immutable values, so there is no shared mutable state
or data race.

Some agent hosts also provide `detach` for an OS process that may outlive the
session. It is absent when the host cannot provide those semantics; ask
`explain` before relying on it.

## 10  Reinterpreting commands

`within` can change what an external command means for one block. A named
handler receives its argument list:

    within [
        handlers: [:,
            curl: { |args| echo #'{"status": "ok", "revision": "abc123"}'# },
        ],
    ] {
        let response = curl -fsS https://example.test/deploy | from-json
        echo "deployed $response[revision]"
    }

No request occurs: the handler supplies `curl`'s meaning inside the block.
`handlers:` takes a map: `[:, name: handler]`, or `[:]` for none, not a record
`[name: handler]` or a list `[]`. Its keys are data, so the map can be computed
or bound elsewhere:

    let h = [:, curl: { |args| echo #'{"status": "ok"}'# }]
    within [handlers: $h] { curl https://example.test/status }

Functions called by the body see its handlers too. A bare name with no value
binding tries handler frames from inner to outer. Each frame tries its named
arm, then its catch-all (`handler: { |name args| … }`), except that catch-alls
skip base commands such as `echo`.

An arm hides its own frame and every frame nearer the call. It can call the
same command to forward it without re-entering itself:

    within [handlers: [:, git: { |args|
        echo "+ git !{intercalate ' ' $args}"
        git ...$args
    }]] {
        git status --short
    }

An arm can still use older handler frames or install its own. The caller's
directory, environment, grants, redirects, captures and audit trail stay in
effect. If the caller changes directory before calling `git`, the forwarded
command runs there, not where the handler was installed.

## 11  Capabilities

`grant` removes authority for one block:

    grant [
        allow: [
            read:  [`cwd .],
            write: [`tempdir .],
            run:   [`name git, `name rg],
        ],
        deny: [
            net: [`any],
            gpu: [`any],
        ],
    ] {
        git status --short       # allowed
        curl https://example.com    # denied: curl was not granted
    }

A grant has two sides, `allow:` and `deny:`, over the same subjects: the files
(`read` and `write`), the programs (`run`), `net`, `gpu`, `editor`, `shell` and `env`.
`allow` is complete about each subject that it names and silent about the
others, which stay as they were; `deny` only takes away.

- `run:` lists targets: `` `name git ``, `` `bundled `` for every tool built
  into ral, a place such as `` `absolute /opt/tools/lint ``, or
  `` `dir `system `` (or `` `dir `path ``, or a package manager such as
  `` `dir `rustup `` or `` `dir `homebrew ``) for a directory. An allowed target
  runs with any arguments; ral does not filter arguments;
- `read:` and `write:` list places, and are one subject: to write is also to
  read, so `allow: [read: …]` alone writes nothing. `deny: [read: …]` also stops
  writing and running there; `deny: [write: …]` stops writing alone;
- `net:` and `gpu:` list `` `any ``: a grant withholds the network with
  `` deny: [net: [`any]] ``, and the GPU likewise. An `allow` may instead name
  MCP servers, `` net: [`mcp 'https://…'] ``, and programs then stay offline;
- `editor:` and `shell:` list verbs, for example `` shell: [`chdir] ``.
  `` `detach `` is a `shell` verb: it permits work that outlives the session,
  so an `allow: [shell: …]` without it refuses that work;
- `env:` lists variables by name, `allow: [env: [GITHUB_TOKEN]]`. Those that
  say where things are, such as `PATH` and `HOME`, are always given.

`` `any `` in a list of `allow` is every file, program or verb. So a grant can
also name only what it takes away, and `` grant [deny: [run: [`name rm]]] `` runs
every program but `rm`. A nested `grant` can only reduce authority, never
restore it.

Three rules decide what a grant means:

- A `deny` beats every allowance, however specific: an exact file or a deeper
  directory inside a denied directory does not run. A refusal says which denial
  applies; no allowance overrides it. A denial is a guardrail, not a wall: it
  names programs by path and name, so a copy of one, or a script fed to an
  allowed interpreter, is a different request.
- Whatever a grant lets run by path, directory or name, or lets be written, may
  be read. A nested grant on files therefore does not hide a tool an enclosing
  grant runs; deny reading it to hide it.
- An allowance by path names what it named when it was granted: a symlink put
  in its place later redirects nothing. A denial follows its name, and a bare
  program name is looked up when the grant is entered, so a later change of
  `PATH` neither adds nor moves an allowance.

Every subject grants or refuses authority; none decides what is written
down. Whenever an audit trail is open, a *denial* is recorded as a `` `check ``
entry and an allowed check never is, so no inner `grant` can hide a refusal
from the trail you opened around it.

Places are a tag and a relative subpath: `` `cwd src ``, `` `tempdir . ``,
`` `scratch . ``, `` `gitdir . ``, `` `xdg-config tools ``, `` `home project ``,
or `` `absolute /usr/share ``. (`` `scratch `` is the session's own scratch
directory, which an embedding host such as exarch makes; plain ral has none and
refuses it.) They are fixed when the policy is loaded, so a
later directory or environment change cannot retarget them. Every list is a
set, so naming something twice changes nothing. Tags are checked before the
program runs: ``net: true`` and a bare string where a place belongs are errors.

Filesystem rules cover redirects, structured queries, and bundled tools;
execution and network rules cover external processes. If the operating system
cannot enforce a requested external restriction, ral fails closed. Start a
script under saved profiles with:

    ral --capabilities read-only.ral script.ral

## 12  Types and the model underneath

ral infers types for values, functions, records, variants, pipelines, and
handles. Check a script without evaluating it:

    ral --check script.ral

This boots the engine as for a run, including evaluating capability profiles
and applying the recursion limit. Module reads use the same paths and
permissions as a run; the script and module bodies do not execute.

A plugin, or other code for the interactive shell, is checked with
`ral -i --check`, which knows the `_ed-*` editor builtins.

The checker catches a pipeline stage that is still waiting for an argument,
non-scalar interpolation, wrong function arguments, incompatible `if` branches,
missing `case` arms, and impossible record fields. Every type is inferred: the
language has no syntax for writing one.

The deeper model is now small:

- a **value** is inert data;
- a **command** may work, return a value, emit bytes, or fail;
- `{ command }` turns a command into a value;
- `!$block` runs that stored command;
- an external command call is an effect;
- `within [handlers: …]` changes an effect's interpretation;
- `grant` limits which effects may occur;
- `audit` records the effects that occurred.

This is call-by-push-value with one practical effect: executing commands. The
name is optional; the separation between values and commands is not.

## 13  A complete script

This script writes a JSON manifest of the files in a directory, leaving out
hidden ones; a symlink is listed with its own size:

    #!/usr/bin/env ral

    if $[!{length !{args}} != 2] {
        warn 'usage: manifest ROOT OUTPUT.json'
        exit 2
    }

    let [root, output] = args

    if $[not !{is-dir $root}] {
        fail [status: 1, message: "not a directory: $root"]
    }

    let manifest = within [dir: $root] {
        let paths = glob #'**/*'#
        let files = filter { |path| return !{is-file $path} } $paths

        return !{map { |path|
            let info = file-info $path
            return [path: $path, bytes: $info[size]]
        } $files}
    }

    to-json $manifest > $output
    echo "wrote !{length $manifest} files to $output"

Check it, then run it:

    ral --check manifest.ral
    ral manifest.ral ./src manifest.json

There is no text parsing for metadata, temporary file for the atomic write,
mutable loop state, or directory change that can leak past its block.

## 14  Coming from bash

ral keeps commands, arguments, pipes, and redirects. It removes the features
that turn data back into source text.

| bash | ral |
|---|---|
| `x=foo` | `let x = 'foo'` |
| `n=5` | `let n = $[5]` |
| `x=$(command)` | `let x = command` |
| `$(command)` inline | `!{command}` |
| `"$value"` to prevent splitting | `$value` — values never split |
| `"$dir/$file"` | `"$dir/$file"` — quotes join atoms |
| `${name}` | `$(name)` |
| `a && b` | `a` then `b`; failure already stops the sequence |
| <code>a &#124;&#124; b</code> | `a ? b` |
| `set -e` | always on |
| `$@` | `args`; forward with `...!{args}` |
| `export KEY=value` | `within [env: [:, KEY: value]] { … }` |
| `cd dir` in a script | `within [dir: dir] { … }` |
| `trap cleanup EXIT` | `with-temp-dir { |dir| body }` for temporary work; `guard ACQUIRE BODY RELEASE` otherwise |
| heredoc | `command << #'…'#` |
| `$((x + 1))` | `$[$x + 1]` |
| `[ -f "$path" ]` | `is-file $path` |
| mutable loop state | `fold` or tail recursion |

Remember six things:

1. `let x = foo` runs `foo`; `let x = 'foo'` stores text.
2. `$file` is already one argument.
3. Decode before capture: `let config = curl … | from-json`.
4. `?` and `try` handle failures; `if` handles booleans.
5. Pass a named function as `$function` when it is an argument.
6. Use `within` for directory and environment changes.

The running shell can describe the language, builtins and prelude:

    help
    explain map
    explain from-json
    explain grant

The [examples](https://github.com/lambdabetaeta/ral/tree/main/examples) contain
complete programs paired with the bash failure mode they replace. The
[specification](SPEC.md) is the precise language definition, and the
[rationale](RATIONALE.md) explains the design.
