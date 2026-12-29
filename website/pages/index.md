# ral

Running a program is an *operation*. The operating system is only its default interpretation.

```ral report.ral
let file  = 'my report.txt'
let lines = wc -l < $file
echo "$file has $lines lines"
```

```console
$ ral report.ral
my report.txt has 3 lines
```

{Black} is. *{Red} does.*

ral is a typed shell that keeps data apart from commands. Old service books print the words to be said in black and the directions for what to do in red, and these pages print programs in the same way: {red} marks what runs, and the other colours mark data and syntax.

Line 1 binds a string, and runs nothing. Line 2 runs `wc` and binds what it prints, less the final newline. The space in the file's name does not split it in two: a bound string is passed as one argument, and is never read again as shell syntax.

[Install ral](install.html), or begin with the [tutorial](tutorial.html).

## A failed command

This script asks whether two servers hold the same document. Neither host can be reached, yet it prints `in sync` and exits with 0. Neither `set -e` nor `pipefail` sees how a process substitution `<(…)` ends, so `diff` compares two empty inputs. The errors of `curl` went to standard error, which is discarded here.

```sh in-sync.sh
set -euo pipefail
if diff <(curl -fsS "$1") <(curl -fsS "$2")
then echo 'in sync'
fi
```

```console
$ bash in-sync.sh a.invalid b.invalid 2> /dev/null; echo $?
in sync
0
```

In ral each document is bound to a name before the comparison. The first `curl` fails, the failure is an error, and the program stops at line 2.

```ral in-sync.ral
let [primary, replica] = args
let a = curl -fsS $primary
let b = curl -fsS $replica
if $[$a == $b] { echo 'in sync' }
```

```console
$ ral in-sync.ral a.invalid b.invalid
curl: (6) Could not resolve host: a.invalid
[R0001] Error: curl: exited with status 6
   ╭─[ /tmp/ral/in-sync.ral:2:9 ]
   │
 2 │ let a = curl -fsS $primary
   │         ─────────┬────────
   │                  ╰────────── here
   │
   │ Help: could not resolve host
───╯
```

## Data read as code

The third line of `harvest.txt` should end in a number. In `(( … ))` bash evaluates the value of `count` as an arithmetic expression, in which an array subscript is expanded, command substitution included. So reading the file runs `id`, which writes `PWNED`, and the script then reports 7.

```text harvest.txt
plums 4
pears 7
figs max[$(id>PWNED)0]
```

```sh most.sh
max=0
while read -r fruit count
do (( count > max )) && max=$count
done < "$1"
echo "the most is $max"
```

```console
$ bash most.sh harvest.txt
the most is 7
$ ls PWNED
PWNED
```

In ral the field stays a string until `int` parses it, and `int` accepts only a whole number.

```ral most.ral
let [path] = args
let counts = map { |line|
    let [fruit, count] = words $line
    int $count
} !{from-lines < $path}
echo "the most is !{maximum $counts}"
```

```console
$ ral most.ral harvest.txt
[R0001] Error: int: 'max[$(id>PWNED)0]' is not a valid integer
   ╭─[ /tmp/ral/most.ral:4:5 ]
   │
 4 │     int $count
   │     ─────┬────
   │          ╰────── here
   │
   │ Help: expected a whole-number string, e.g. int '42'
───╯
```

## Checked before it runs

Line 3 has a slip: the table that `from-csv` returns has a field `rows`, and none called `row`. A shell would reach the slip only after line 1 had removed `build`. ral infers the types of the whole program before it runs any of it, and refuses this one.

```ral deploy.ral
rm -r build
let table = from-csv < hosts.csv
let first = $table[row][0]
echo "deploying to $first[host]"
```

```console
$ ral deploy.ral
[T0020] Error: this record has no field named 'row'
   ╭─[ /tmp/ral/deploy.ral:3:19 ]
   │
 3 │ let first = $table[row][0]
   │                   ──┬──
   │                     ╰──── no field 'row' in this record
   │
   │ Help: available: columns, rows; did you mean one of those?
───╯
$ ls build
app
```

## Handling a command

A call such as `git push` is an operation, which the operating system usually carries out by running `git`. `within [handlers: …]` gives a block of yours to carry it out instead, while the body runs. Handlers are dynamically scoped: `publish` is defined outside the `within`, and its `git` is still handled.

```ral rehearse.ral
let publish = {
    git push origin main
    echo 'published'
}

within [handlers: [:, git: { |words|
    echo "would run: git !{intercalate ' ' $words}"
}]] {
    publish
}
```

```console
$ ral rehearse.ral
would run: git push origin main
published
```

## Restricting a command

Here is somebody else's build script. After building, it reads a key from outside the project and makes a request to `example.com`.

```sh project/build.sh
echo compiled > out/app
cat ../keys.txt
curl -sS https://example.com
```

`grant` restricts what a block may do. Here the block may read the project and the system's own files, write only in `out`, and use no network. The restriction applies to every program that the block starts, and to the programs that those start. A grant nested inside another can narrow it further, and can never widen it.

```ral build.ral
within [dir: project] {
    grant [
        allow: [read: [`cwd .], write: [`cwd out]],
        deny:  [net: [`any]],
    ] {
        sh build.sh
    }
}
```

```console
$ ral build.ral
cat: ../keys.txt: No such file or directory
curl: (6) Could not resolve host: example.com
[R0001] Error: sh: exited with status 6
   ╭─[ /tmp/ral/build.ral:6:9 ]
   │
 6 │         sh build.sh
   │         ─────┬─────
   │              ╰─────── here
───╯
$ cat project/out/app
compiled
```

ral checks what it does itself, such as opening a redirect, and the operating system confines the programs that it starts: with bubblewrap, Landlock and seccomp on Linux, Seatbelt on macOS, and the sandbox of Windows 11, which needs the updates of August 2026; an older Windows refuses to run a program under a grant. On Windows nothing restricts which programs a started program may run, and on every system a grant bounds only the commands that run under it: a file that they leave behind, such as a git hook, runs unconfined when you later use it. The [sandbox's limits](wiki/design/sandbox-limits.html) are listed in one place.

## exarch and synod

[**exarch**](exarch/index.html) is a coding agent whose only tool is ral. Each program that the model writes is type-checked before it runs, and runs under a grant that the model cannot widen.

[**synod**](synod/index.html) is a desktop app for office work, built on exarch. The agent runs on your computer, and its shell runs in a virtual machine that sees only the folders that you share.

## For those who study programming languages

- **Call-by-push-value.** `{ M }` suspends a computation as a value, `!` forces it, and `let` sequences. The block serves for functions, handler arms, `eval` and the bodies of subshells (§5).
- **Algebraic effects.** Running a program is an operation, and the operating system its default handler. Handlers are deep, hide their own frame while their arm runs, and resume once, by returning the call's result (§10).
- **Authority.** Nesting grants takes their meet, subject by subject, and no allowance reopens a denial (§12).
- **Inference.** Hindley–Milner, with Rémy's rows for records and variants. A program has no type annotations (§18).
- **A definition.** The grammar (§16), the core and its elaboration (§17), the typing rules (§19) and an abstract machine (§20) are written out. No soundness theorem is claimed.

`explain` prints the type of a name. `retry` takes a number and a suspended computation of any type `ϕ`, and is itself a computation of that type.

```console
$ ral -c 'explain retry'
retry · prelude
  Retry body up to n times on failure.

  type    ∀ϕ. Int → {ϕ} → ϕ

```

The [rationale](rationale.html) gives the reasons for the design and what each costs. The [wiki](wiki/index.html) records the decisions, with the alternatives that were rejected.

## Programs written twice

[The examples](examples.html) are common shell jobs, each written in bash and in ral, with a note on how the bash goes wrong.
