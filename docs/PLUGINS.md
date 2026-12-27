# ral plugins

A plugin extends an interactive `ral` session. This is the guide to writing
one. The [SPEC](SPEC.md) holds the exact rules: §25.1 (manifest, loading),
§25.4 and §25.5 (events, keys), §25.6 (the `_ed-*` builtins), §12.6 (the `editor` and
`shell` grants).

## 1 What a plugin is

A plugin is a value: a name, and one list of what it adds to a session. Here is
a whole one. Ctrl-X Ctrl-S shows the repository's status, then gives you back
the line you were typing.

```ral
let plugin = [name: status, adds: [
    `key [key: 'ctrl-x ctrl-s', guard: `always, handler: { |[line: l]|
        [`run 'git status --short', `edit $l]
    }],
]]
```

A plugin with options is a function to such a value. Its options are a list of
tags, as `adds:` is, and it folds over them from its defaults:

```ral
# status.ral
let plugin = { |options|
    let key = fold { |_ o| case $o [`key: { |k| $k }] } 'ctrl-x ctrl-s' $options
    [name: status, adds: [
        `key [key: $key, guard: `always, handler: { |[line: l]|
            [`run 'git status --short', `edit $l]
        }],
    ]]
}
```

So `[]` gives the defaults, and `` [`key alt-s] `` another key. The `case` has
an arm for each option and no other, so a misspelled one, or one the plugin
does not take, is refused before anything runs.

A plugin is ral source and nothing else. It registers nothing: it computes its
list, and `ral` reads the list once, at startup. So its types are checked before
anything runs, its manifest before anything is installed, and a plugin cannot
add a hook later. To check a module yourself, use `ral -i --check FILE`: the
editor builtins (`_ed-*`) exist only in the interactive shell.

By convention a module exports one name, `plugin`, and begins every other
top-level name, imports included, with `_` (SPEC §14.2).

## 2 Listing it

Plugins are listed in a file of their own, `~/.config/ral/plugins.ral`. It links
each module with `use` and returns the values in `plugins:`:

```ral
let p = use plugins/shipped.ral
let [plugin: _status] = use status.ral

return [plugins: [
    $p[autosuggestion],
    !{$p[zoxide] [`key alt-z]},
    !{_status []},
]]
```

`!{…}` is a call written in a list; a plugin without options is listed bare.
`shipped.ral` exports each plugin `ral` ships under its name. A folder of yours
can have such a module too. A module that does not check is refused whole. A
path in `use` is read against the folder of the file that writes it.

List order is precedence, for hooks and for keys. A list may be computed, as
any ral value may. One plugin may be listed twice, say at two keys, unless its
command handlers then clash.

- The file is read after the rc, and sees its `let`s and `env:`. So an option
  may use a value from the rc. Its own `let`s stay its own.
- A wrong manifest is reported at its `plugins:` element: an unknown tag (with
  the nearest one, if one is near), a handler that does not fit its event, a
  binding without a guard. A type error in the plugin's own code is reported
  under the `use`.
- A refusal refuses this file, and only it: no plugin is installed, `ral` says
  so, and the rc stands. `--norc` skips both files.
- A new plugin needs a new session.

## 3 The two rules

**A handler is a function.** It is given what the event knows, and what it
returns is what happens. The line being typed comes split at the cursor,
`[left: String, right: String]`, so there are no offsets to count or clamp. A
`buffer-change` hook returns what to draw; a key's handler returns what the
session does next.

**An operation is a builtin only if its answer is needed.** Changing the line,
drawing on it and running a command answer nothing, so they are returned. Six
operations answer something, and are builtins (section 7).

## 4 What `adds:` takes

`adds:` is a list of tagged entries, each tag any number of times. A plugin
that adds nothing has `adds: []`. `Line` is `[left: String, right: String]`.

| Entry | Given | Returns | When |
|---|---|---|---|
| `` `handlers [:, name: h] `` | the arguments, `[String]` | as a command does | the command `name` runs |
| `` `key [key, guard, handler] `` | `[line: Line, key, mode, keymap]` | `[Next]` (section 6) | the key is pressed |
| `` `buffer-change h `` | `[line: Line, old: Line, keymap]` | `[Mark]` | the text or cursor changes |
| `` `complete h `` | `[line: Line, at, keymap]` | `[[replacement, display]]` | Tab |
| `` `pre-exec h `` | `[src]` | the line to run | before a line runs |
| `` `post-exec h `` | `[src, status: Int]` | `()` | after a line runs |
| `` `chpwd h `` | `[old, new]` | `()` | after a line that moved the session |
| `` `prompt h `` | the prompt so far, a `String` | the next prompt | before each prompt |

`keymap` is the tag `` `emacs `` or `` `vi ``, and `mode` is `` `insert ``,
`` `command `` or `` `replace ``: `$m == 'comand'` is refused before anything runs.
A pattern takes the fields it needs: `{ |[line: l]| … }`.

Hooks of one event run in precedence order. `buffer-change`, `post-exec` and
`chpwd` all run; `pre-exec` and `prompt` fold, each given what the one before
returned; the first `complete` hook to return a non-empty list claims the word.
`chpwd` hooks are not run where a folder's name is not UTF-8, and `ral` says so.

The minimal frontend (dumb terminals, pipes) has no keys, `buffer-change` or
`complete`. The rest work there.

## 5 One of each

**Command handlers** (SPEC §10.4). The entry is a map.

```ral
`handlers [:, mkcd: { |args| mkdir -p ...$args; cd $args[0] }]
```

**`buffer-change`** returns marks: `` `ghost text ``, shown after the line, and
`` `paint [start, end, style] ``, offsets in characters of the whole line. The
last ghost shows; a later paint covers an earlier one. Styles are a fixed set of
tags (SPEC §25.4). This dims a comment:

```ral
`buffer-change { |[line: [left: l, right: r]]|
    let text = "$l$r"
    let [code, ...rest] = re-split '#' $text
    if !{is-empty $rest} { [] } else {
        [`paint [start: !{length !{chars $code}}, end: !{length !{chars $text}}, style: `comment]]
    }
}
```

**`complete`** is given the command at the cursor, `at`, as `_ed-parse` answers
it. A `replacement` is source text, and replaces the current word up to the
cursor; `display` is what the list shows. So complete only at a word's end:

```ral
`complete { |[at: [words: ws, current: i, prefix: p, word: [right: rest]]]|
    if $[$rest == '' && $i == 2 && !{elem !{intercalate ' ' !{take $[2] $ws}} ['git checkout', 'git switch']}] {
        let branches = try { lines !{git branch '--format=%(refname:short)'} } { |_| return [] }
        let n = length !{chars $p}
        let hits = filter { |b| $[!{slice $b $[0] $n} == $p] } $branches
        map { |b| [replacement: !{ral-quote $b}, display: $b] } $hits
    } else { [] }
}
```

**`pre-exec`** returns the line to run. One that only observes returns
`$e[src]`. To refuse a line, rewrite it to one that fails:

```ral
`pre-exec { |e|
    if !{re-match '^git push --force' $e[src]} { return "fail [status: 1, message: 'refused']" } else { return $e[src] }
}
```

**`post-exec`**, **`chpwd`** and **`prompt`**. These count failures in a row,
show the count, and list each folder entered:

```ral
[`post-exec { |e|
    let _ = _ed-state $[0] { |n| if $[$e[status] == 0] { return $[0] } else { return $[$n + 1] } }
},
`prompt { |base|
    let n = _ed-state $[0] { |n| return $n }
    if $[$n == 0] { return $base } else { return "[$n failed] $base" }
},
`chpwd { |_| ls }]
```

## 6 Keys

A binding is `` `key [key: Str, guard: `always | `when Str, handler: block] ``.
Each key has one name, and modifiers come in any order: `ctrl-t`, `alt-c`, `f5`,
`space`, `ctrl-x ctrl-f` (SPEC §25.5).

**The guard claims the press, before the handler runs.** `` `always `` claims
every press; `` `when '<regex>' `` only one where the regex matches the text left
of the cursor. A press goes to the first binding, in precedence order, whose
guard allows it, and otherwise does what the editor would do. So a guarded
`tab` leaves ral's completion alone elsewhere. A handler cannot decline a key
it has claimed.

Some keys can't be bound:

- Ctrl-C and Ctrl-D, so that you can always stop a handler and leave the shell.
- The editor's own keys (newline, external editor), and any sequence that
  begins or extends one.
- A sequence that does not begin with `ctrl-x`.
- An unmodified key other than `f1` to `f12` without a `` `when `` guard: it
  would shadow typing on every press.

A binding is warned about at startup if an `` `always `` binding claims its keys
first, or claims the keys that its own begin with. A guard and `space` make an
abbreviation:

```ral
`key [key: space, guard: `when '^gco$', handler: { |[line: l]|
    [`edit [...$l, left: 'git checkout ']]
}]
```

### What a handler returns

A list, taken in order:

- `` `run String `` runs the line as if you had typed it: shown, kept in
  history, seen by `pre-exec` and `post-exec`.
- `` `edit [left, right] `` opens the editor on that line.
- `` `say String `` prints above the prompt. One directly behind an `` `edit ``
  is printed above the line that the `edit` opens. Use it to speak: what a
  handler prints itself is lost with the line it was pressed on.

A list with neither `run` nor `edit`, `[]` among them, leaves the line as it
was. So:

| To | Return |
|---|---|
| change the line | `` [`edit [...$l, left: "$l[left]text"]] `` |
| change it and say why | `` [`edit $new, `say 'why'] `` |
| run a command, keep the line | `` [`run 'cmd', `edit $l] `` |
| set the line aside until the next one has run | `` [`edit [left: '', right: ''], `edit $l] `` |

What one key asks for comes before what is still queued from earlier keys. A
failing `run` does not stop the next. A Ctrl-C, in one or at an `edit`, drops the
`run`s still queued and keeps the `edit`s; so does a key's handler that fails.

A key's handler that fails, or is stopped by Ctrl-C, changes nothing on the
line. Its other effects stay: its state, a `cd`, a file, the clipboard.

## 7 The six builtins

| Builtin | Does | Works |
|---|---|---|
| `_ed-parse line` | the command at the cursor: `[words, current, prefix, before, word]` | anywhere |
| `_ed-hyperlink uri text` | an OSC 8 link, or `text` alone | anywhere |
| `_ed-history prefix limit` | entries that start with `prefix`, latest first, once each; a limit of `$[0]` is none | anywhere |
| `_ed-clipboard text` | copy; whether all of it landed | anywhere |
| `_ed-state default f` | apply `f` to the plugin's cell, keep and return the result | in a plugin's hook |
| `_ed-tui { … }` | suspend the editor, run the block and return what it wrote | where the terminal is free |

"Anywhere" means anywhere in an interactive `ral`, though `_ed-history` and
`_ed-clipboard` not in a worker. Those two and `_ed-state` do not work in a
pipeline stage either. No other host has them, and `help` hides them.

- `_ed-parse` is pure and takes any line. `before` is the source up to the
  current word, `word` that word as written, split at the cursor, and `prefix`
  its text up to the cursor without quotes. Empty `words` means the line did
  not lex.
- `_ed-state` is one cell per place in `plugins:`, shared by that entry's hooks
  for the session. Two plugins of one name have two cells, as does one plugin
  listed twice. `default` is what the first call starts from. The cell holds
  data, and each call checks it against the type it uses it at. To read, return
  the argument. A command handler is not a hook and has no cell.
- `_ed-tui` lets a picker draw while its output comes back as a string. If the
  picker fails, so does the call. A cancelled pick is an answer, fzf's 1 or 130:
  write `exits [1, 130] { let out = _ed-tui { fzf }; … } { |_| return [] }`, and
  an fzf that broke is still reported. A key's handler has the terminal, and so
  does a line you type, command handlers included. In any other hook, or inside
  another `_ed-tui`, there is no terminal to lend and the call fails.

## 8 Failing, slow, printing

- **A failure is reported and passed over.** It names its plugin and hook:
  `plugin 'status' hook 'key ctrl-x ctrl-s'`. A failing `pre-exec` leaves the
  line as it was, so no hook can stop every line; a failing `prompt` leaves the
  prompt. An `exit` in a hook is a failure too: a hook cannot end the session.
- **`buffer-change` and `complete` are braked**, since they run while you type.
  They have 100 ms and 500 ms. Three failures in a row, an overrun or a stop
  included, turn that hook off for the session, with one notice. They also run
  aside: a `cd` in one does not reach the session.
- **What a `prompt`, `buffer-change` or `complete` hook prints is dropped.** To
  see something, `fail` with it, or `watch` a worker that prints it.
- What a worker prints while a key's handler runs waits, and lands above the
  next prompt.

## 9 Authority

A plugin declares no authority: a field naming capabilities could not be held
against its code, and would read as confinement. It may do what the code that
runs it may do. Hooks and key handlers run under the session's grant
(`--capabilities`, SPEC §21.5); command handlers under whatever `grant` encloses
the line that names them. The rc, `plugins.ral` and the plugins it links are trusted:
they load before that ceiling applies.

The grants that matter here (SPEC §12.6):

| Grant | Needed for |
|---|---|
| `` allow: [editor: [`read, `write]] `` | being given the line: keys, `buffer-change`, `complete` |
| `` allow: [editor: [`read]] `` | `_ed-history`, `_ed-state` |
| `` allow: [editor: [`write]] `` | `_ed-clipboard`, `_ed-state` |
| `` allow: [editor: [`tui]] `` | `_ed-tui` |
| `` allow: [shell: [`chdir]] `` | `cd` |

A session that lacks `read` or `write` is told so once, at startup, and no
plugin's key, `buffer-change` or `complete` hook is installed.

**To confine a plugin, wrap its handlers in `grant`.** A `grant` around the
manifest confines only the making of it. A handler that wraps its own body is
confined, and a plugin is one list, so a function can wrap them all. This one
takes away every external command:

```ral
let _offline = { |f x| grant [allow: [run: []]] { $f $x } }
let _confined = { |p| [...$p, adds: !{map { |a| case $a [
    `handlers: { |m| `handlers !{fold { |acc e| [...$acc, $e: { |args| _offline $m[$e] $args }] } [:] !{keys $m}} },
    `key: { |k| `key [...$k, handler: { |x| _offline $k[handler] $x }] },
    `buffer-change: { |h| `buffer-change { |x| _offline $h $x } },
    `complete: { |h| `complete { |x| _offline $h $x } },
    `pre-exec: { |h| `pre-exec { |x| _offline $h $x } },
    `post-exec: { |h| `post-exec { |x| _offline $h $x } },
    `chpwd: { |h| `chpwd { |x| _offline $h $x } },
    `prompt: { |h| `prompt { |x| _offline $h $x } },
]} $p[adds]}] }
```

List `!{_confined !{_status []}}`. Change the `grant` to suit; it is written in the
function because a grant is written, not passed. It confines what a handler
does, not what it returns: a `run` line, or the line a `pre-exec` returns, runs
under the session's grant, as if you had typed it.

## 10 The shipped plugins

The files in `plugins/` are the working examples.

- `autosuggestion`: ghost text from history.
- `zoxide`: `z` and `zi`, a `chpwd` hook, and a picker on `alt-z`.
- `fzf-files`, `fzf-cd`, `fzf-history`: fzf's CTRL-T, ALT-C and CTRL-R, sharing
  `lib/fzf.ral`.
- `fzf-completion`: fzf on `**` then Tab.

## 11 What isn't there

- **Run-time loading or registration.**
- **A capability manifest.** See section 9.
- **A key that falls through after its handler has run.**
- **Plugins outside interactive `ral`.** Batch `ral`, exarch and synod load none.
- **A right-hand prompt hook**, and prompt segments filled in asynchronously.
- **Remapping the highlight styles.**
- **`_ed-parse` over the parser.** It splits the lexer's tokens, so a cursor
  inside `$[…]`, a list, or a redirect target is not seen for what it is.
