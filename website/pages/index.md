# ral is a shell that never mistakes data for a command.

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

In old service books the words to be said are written in black, and the directions for what to do in red. These pages print programs in the same way. A {red} word is what runs, when its turn comes. All the rest is data, or the grammar that holds it.

Line 1 binds a text, and nothing runs. Line 2 runs `wc`, and binds what it prints. The space in the file's name splits nothing, because a text is never read a second time to see what it might mean.

That is the whole idea. A value *is*, a command *does*, and only a sign that you can see turns one into the other. ral is a shell for daily use, with pipes, redirects and your own programs; it is also typed, and the types need no writing.

[Install ral](install.html), or begin with the [tutorial](tutorial.html).

## A failure is not an answer

This shell script asks whether two servers hold the same document. Both servers are down, and it says that they agree, and exits with 0. `diff` has compared nothing with nothing, and `set -e` does not look inside `<(…)`. The complaints of `curl` are on standard error, hidden here, where a script's caller seldom looks.

```sh in-sync.sh
set -euo pipefail
if diff <(curl -fsS "$1") <(curl -fsS "$2")
then echo 'in sync'
fi
```

```console
$ bash in-sync.sh http://a.invalid http://b.invalid 2> /dev/null; echo $?
in sync
0
```

In ral each document is bound before it is compared. The first `curl` fails, so there is no document, and no comparison.

```ral in-sync.ral
let [primary, replica] = args
let a = curl -fsS $primary
let b = curl -fsS $replica
if $[$a == $b] { echo 'in sync' }
```

```console
$ ral in-sync.ral http://a.invalid http://b.invalid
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

## Data does not run

The third line of `harvest.txt` ought to end in a number. The shell reads it as arithmetic, arithmetic looks into subscripts, and a subscript may hold a command. So the harvest runs `id`, and leaves a file behind.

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

In ral a line is text until `int` reads a number from it, and this is no number.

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

## Nothing runs until all of it makes sense

There is a slip on line 3: a table has `rows`, not `row`. A shell would find that out after it had removed the build. ral infers the type of everything in the program first, and refuses it.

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

## A command is a request

To run `git push` is to ask for something, and the operating system is only the one who usually answers. `within` lets a block of yours answer instead, for one block and for all that it calls. At the closing brace `git` is git again.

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

## And a request can be refused

Here is somebody else's build script. It does its work, and then it reads your key and calls home.

```sh project/build.sh
echo compiled > out/app
cat ../keys.txt
curl -sS https://example.com
```

`grant` says what a block may do. This one may read the project, write in `out`, and reach no network, and the same holds for every program that it starts, and for all that those start. A grant inside can take more away, and none can give anything back.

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

The operating system enforces it: bubblewrap, Landlock and seccomp on Linux, Seatbelt on macOS, an AppContainer on Windows. Where it cannot, ral refuses to start the program.

## The same shell, in other hands

A language that can say what a program may do is a good one to hand to somebody whom you do not quite trust.

[**exarch**](exarch/index.html) is a coding agent whose only tool is ral. It writes programs, ral checks them, and a grant that it cannot widen says what they may touch.

[**synod**](synod/index.html) is a desktop app for office work. The agent runs on your computer, its shell runs in a virtual machine, and the machine sees the folders that you share.

## For those who study programming languages

You will recognise the parts. Here they make a shell.

- **Call-by-push-value.** `{ M }` is a thunk, `!` forces it, and `let` sequences. Blocks take the place of functions, handlers, subshells and `eval` (§5).
- **Algebraic effects.** To run a program is the one operation. Handlers are deep, do not see themselves, and resume by returning (§10).
- **Authority.** Nested grants meet, and a denial is never reopened (§12).
- **Inference.** Hindley and Milner's, with Rémy's rows for records and variants. There is no syntax for a type (§18).
- **A definition.** The grammar (§16), the core (§17), the typing rules (§19) and an abstract machine (§20) are written out. It claims no soundness theorem, and says so.

The shell will tell you the type of what it provides. `retry` takes a number and a suspended computation of any type `ϕ`, and is itself a computation of that type.

```console
$ ral -c 'explain retry'
retry · prelude
  Retry body up to n times on failure.

  type    ∀ϕ. Int → {ϕ} → ϕ

```

The [rationale](rationale.html) argues for the design and says what it costs. The [wiki](wiki/index.html) keeps the decisions, and what was rejected.

## Programs written twice

Each is a job that people do in shell, done once in bash and once in ral, with the way in which the bash goes quietly wrong. [Read the examples](examples.html).
