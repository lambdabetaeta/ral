# ral plugins

A plugin extends an interactive `ral` session. It is a module exporting
`plugin`, a function from its options to its manifest: a record naming the
handlers, hooks, and keybindings it contributes. The rc links it by `use`
and lists its manifest in `plugins:`; plugins remain installed for the
session. A new plugin requires a new session.

This document is the design narrative. The [SPEC](SPEC.md) is the
reference: §10.3 (`use`), §15.5 (manifest, loading), §15.6 (hooks, key
notation, dispatch), §15.7 (the `_ed-*` builtins), §12.8 (the `editor` and
`shell` grants). Where a rule is exact, this document cites it rather than
restating it. Section numbers below without the word SPEC are this
document's own.

## 1 What a plugin is

A plugin is data, not a program that registers things. Its function
computes a manifest; the host reads the manifest and does the registering.
Four consequences follow.

- **No plugin language.** There is no `register-hook` call, no `plugin`
  form, no magic config binding, and the checker does not know plugins. A
  plugin is a module, linked by `use` and configured by application. Its
  manifest has the manifest's type (SPEC §15.5), so a misspelled key, a
  missing collection, or a handler that does not fit its event refuses the
  rc before anything runs. Quoted constant keys are names too:
  `["name": 'example', "handlers": [:], "hooks": [], "keybindings": []]`
  is a record and may be a manifest. `[:, name: 'example']` is a map and
  cannot stand for one.
- **Installation is judged whole.** Every manifest is judged before the rc
  commits anything. A refusal refuses the rc, and leaves none of its
  bindings or settings, and no hooks, keybindings, or handlers, behind.
- **Registration is static.** A plugin cannot add a hook at run time. What
  it contributes is what its manifest says at startup.
- **No native ABI.** A plugin is ral source and nothing else: no shared
  object, no bytecode module, no guest interface. The interface it
  programs against is the set of hook events and `_ed-*` builtins below,
  all of them ral values and ral builtins.

By convention a plugin exports one name, `plugin`, a function from its
options to its manifest, and every other top-level name, its imports
included, begins with `_`, so it stays out of the record `use` returns
(SPEC §10.3). A plugin with nothing to configure ignores its argument,
`{ |_| … }`. Nothing enforces the convention.

```
let plugin = { |options| [
    name: fzf-files,
    handlers: [:],
    hooks: [],
    keybindings: [[key: !{get $options key ctrl-t}, guard: `always, handler: { |_| … }]],
] }
```

The manifest is a closed record of four keys, every one written; a
collection with nothing in it is its blank.

| Field | Meaning | Blank |
|---|---|---|
| `name` | `Str`, unique among plugins | none |
| `handlers` | `[:, name: handler, …]` (SPEC §9.4) | `[:]` |
| `hooks` | `` [`event handler, …] ``, a list of the six events (section 5) | `[]` |
| `keybindings` | `` [[key: Str, guard: `always \| `when Str, handler: block], …] `` (section 6) | `[]` |

The keyset is closed: any other key is an unknown key.

Manifest fields are ordinary uses during inference, within the unit that
meets the manifest's type: the rc. A manifest the rc writes can fix a
decoded value's type to text by its `name:`, so incompatible data is
refused at its decode, naming the field use. A plugin cannot leave this to
the rc: a module may not export an undecided shape (SPEC §10.3), so a
decoded value in the manifest `plugin` returns must be used at its type
inside the plugin's own file.

`handlers:` is a map, as in the rc, of type `Map(U([String] → Command))`.
Its keys are data, not table keys. A record such as `[hi: …]` is refused;
write `[:, hi: { |args| … }]`, or `[:]` for none. Each handler is checked
against this type at the rc's `plugins:` element, as below; installation
does not check it again.

`hooks:` is a list of hook events, each tagged with its handler:
`` [`chpwd $handler] ``. The events are a closed vocabulary, so a
misspelled event is refused naming the nearest one. Each hook handler is
held to its event's payload and result (section 5), and each keybinding
handler to `[key: Str, mode: Str]` and `()`. A handler of the wrong arity,
one reading a field its payload lacks, one returning the wrong result, or a
binding without a guard, refuses the rc before anything runs. This holds of
a handler a plugin takes from its options as of one it writes, since
options are typed by application (section 8).

A manifest is not checked in the plugin's file. ral has no signature
ascription, so the plugin's function is inferred there and its result met
with the manifest's type where the rc applies it. A wrong manifest is
reported at its `plugins:` element, worded by the key whose field clashed:
a hook's payload or result by the hook events, a missing key with its
blank. A type error in the plugin's own code is the module's, reported
under the rc's `use` (U0002).

## 2 Authority

A plugin has no authority of its own to declare. A manifest field naming
capabilities would be decoration: nothing could enforce it against the
plugin's own code, and a reader would take it for confinement. So the
manifest has no such key: to confine a plugin, wrap its invocation in
`grant`.

What a plugin may do is what the code that runs it may do.

- **Hooks and keybinding handlers** run in the session, under the
  session's grant stack: the root layer, narrowed by any `--capabilities`
  profile the session started under (SPEC §15.3). They fire from the
  read-eval loop, not from a user line, so no lexical `grant` encloses
  them. A plain `ral` withholds nothing; a session under a profile
  narrows every handler exactly as it narrows everything else. A handler
  may itself wrap risky work in `grant`.
- **Command handlers** run as commands in a user's line and push no grant of their
  own, so they run under whatever grant encloses the line that names
  them. A handler that calls `cd` inside `grant [shell: [`detach]] { … }`
  is refused like any other `cd`.
- **Loading** is `use`'s: the rc's `use` reads the plugin's file under
  the session's filesystem grant at check time (SPEC §10.3). A denied read
  refuses the rc. The rc is checked and run during bootstrap, before the
  command-line ceiling narrows the session (SPEC §15.3): the rc is
  trusted, and so are the plugins it links.

Two grant fields exist for plugin machinery (SPEC §12.8). `editor` lists
verbs gating the `_ed-*` builtins, `shell` lists verbs gating `cd` and
`detach`:

| Verb | Gates |
|---|---|
| `` editor: `read `` | `_ed-get`, `_ed-parse`, `_ed-history`, and the read half of `_ed-state` |
| `` editor: `write `` | `_ed-set`, `_ed-set-lbuffer`, `_ed-insert`, `_ed-push`, `_ed-accept`, `_ed-ghost`, `_ed-highlight`, `_ed-clipboard`, and the write half of `_ed-state` |
| `` editor: `tui `` | `_ed-tui` |
| `` shell: `chdir `` | `cd` |

A builtin that needs two verbs checks both before its first effect.
`_ed-state` checks `write` before its updater runs, so a refused call has
done nothing. `_ed-hyperlink` is a pure formatter and needs no verb.

A plugin that needs `cd` from a handler cannot grant it to itself. It
documents that the session needs `` shell: [`chdir] ``, and lives under
whatever the operator allows.

## 3 Architecture: split at the protocol

The `ral` executable is a host over an engine, and a plugin straddles the
two. The split is chosen so that the engine keeps no editor state and the
host keeps no ral values.

- **Engine side.** Hooks, keybinding handlers, and command handlers are ral values
  and live in the shell: the hook table and persistent handler frames,
  under a per-plugin namespace. Handlers never cross to the host.
- **Host side.** The editor state, the keybinding router, the per-plugin
  state cells, and the first-order part of each manifest (name, which
  events, the key notations and guards) live in the REPL's plugin
  runtime. Only data crosses.
- **Between them.** The host drives a handler by dispatching a hook run
  to the engine. A handler reaches the editor by calling an `_ed-*`
  builtin, which puts the request to the host as an enquiry.

The consequence for plugin authors is a single rule: **the `_ed-*`
builtins work only inside a handler that carries an editor context**. That
is a `buffer-change` hook, a `complete` hook, or a keybinding handler.
Lifecycle hooks (`pre-exec`, `post-exec`, `chpwd`) and `prompt` carry
none, and an `_ed-*` call there, or at an ordinary prompt, or in a batch
host, is refused with a message saying so.

## 4 Loading

A plugin is linked by the rc's `use` and configured by application in its
`plugins:`, a list of manifests (SPEC §15.5):

```
let _shipped = use xdg:config/ral/plugins/shipped.ral
let [plugin: _hello] = use xdg:config/ral/hello.ral

return [
    …,
    plugins: [
        !{$_shipped[zoxide] [:, key: alt-z]},
        !{$_shipped[autosuggestion] [:]},
        !{_hello [:]},
    ],
    …,
]
```

A plugin of your own takes one `use` line, its pattern naming the function,
and one element. The plugins ral ships take one `use` between them:
`plugins/shipped.ral` is an ordinary module that exports each one's `plugin`
under the plugin's name, `let [plugin: zoxide] = use zoxide.ral`. A folder of
your own plugins can have such a module too. A misspelled plugin is then a
missing field, and the refusal lists the names there are. A plugin that does
not check refuses the whole module, whether or not the rc lists that plugin.

Resolution, cycles, and depth are `use`'s (SPEC §10.3, §10.4). There is no
plugins directory, search list, or implicit `.ral`. A relative path is read
against the rc's directory, which differs between `~/.ralrc` and
`<config>/ral/rc`; an `xdg:` path does not. A `_` name stays out of
`help`. A module is checked against Σ (natives and the prelude) and runs
under Σ: it sees neither rc helpers nor session bindings, and its own
`let`s never reach the session. A helper shared with the rc belongs in a
module; either file may `use` it.

The rc is a plan, judged whole. Its `use`s are linked when it is checked,
so a plugin's type error refuses the rc before anything runs. A plugin's
top level runs at its `use`, and its function when the rc's tail is
evaluated: both before the rc commits anything, and before its `env:`
applies; the rc's top-level bindings are not yet published either. The
rc's settings are judged, then every manifest in list order, reading the
shell only: key notation and guard regexes, each event listed once, a name
no plugin holds, no hook the engine already holds in that plugin's
namespace, no handler the session, the rc's `handlers:`, or an earlier
plugin defines. Each hook and command handler was already checked at the
manifest's `plugins:` element. A refusal is reported as `plugin 'NAME': …` and
refuses the rc; the shell starts with defaults and none of the rc's bindings.

Once every manifest passes, the rc's bindings are published and its
settings committed, then each plugin in list order: the host is told of
it, then its hooks, handlers, and name are committed. List order is load
order, and with it hook and keybinding precedence. A host refusal is reported and ends the
installation: that plugin and those after it are not installed, and the
settings stay. Nothing of the refused plugin was committed, so nothing is
rolled back.

There is no run-time loading or unloading command; changing the plugin set
requires a new session.

## 5 Hooks

A hook is a handler for one of six events, listed in the manifest's
`hooks:` as `` `event handler ``, each event at most once. Hooks are
registered statically from the manifest and are never added at run time.
The events, their records, and their exact semantics are SPEC §15.6; the
design points are these.

**One argument, one result.** Every handler takes exactly one argument: an
event record, or for `prompt` the prompt string. It returns its event's
result. A handler that takes any other arity, reads a field its record
lacks, or returns anything else refuses the rc before it runs (section 1).
A record carries only what the event alone knows (`buffer-change` gives
the old buffer, not the new one); the editor is read through `_ed-*`.

| Event | Role | Result |
|---|---|---|
| `buffer-change` | observe an edit; set ghost text, highlights | `()` |
| `complete` | claim a completion request for the word at the cursor | `[[replacement: Str, display: Str]]`; `[]` passes |
| `pre-exec` | rewrite the line about to run | `Str`, the line to run |
| `post-exec` | observe the line that ran and its status | `()` |
| `chpwd` | observe a change of the session's directory | `()` |
| `prompt` | transform the prompt string | `Str`, the next prompt |

Each event fixes its result because one type serves every element of
`plugins:`. Were a result free, the first plugin to list an event would
fix it for every other, and two plugins valid alone could be refused
together. A `pre-exec` hook that only observes returns `$ev[src]`.

**Three shapes of composition.** Observers (`buffer-change`, `post-exec`,
`chpwd`) run for every plugin, in load order, and return `()`.
Transformers (`pre-exec`, `prompt`) fold: each handler receives what the
previous one returned. Claimants (`complete`) are tried in order and the
first non-empty answer wins, passing to ral's own completion when none
does.

**No handler can wedge the shell.** A failing handler is reported with
the label `plugin 'NAME' hook 'EVENT': ` and the others still run. A
failing `pre-exec` leaves the line as it was, so no hook can stop every
line. A line is refused by rewriting it to one
that fails, and its status reaches `post-exec` through the ordinary run:

```
hooks: [
    `pre-exec { |ev|
        if !{re-match '^rm -rf /' $ev[src]} {
            return "fail 'refused'"
        } else { return $ev[src] }
    },
]
```

`buffer-change` and `complete` run on the editing path. They run aside,
so nothing they do flows back into the session. A `buffer-change` hook's
ghost text and highlights are its output and are kept; a `complete` hook's
writes to the buffer, ghost text, and highlights are discarded. They are
braked per plugin and event. A run that overruns its budget (100ms,
500ms), or three failures in a row, disables that hook for the rest of
the session with one notice. A fault and that notice are printed above the
prompt as they happen.

`prompt` is the one event whose payload is a string rather than a record:
the prompt so far, which for the first handler is the session prompt's.
Its handler returns the next prompt, as the session prompt's block does
(SPEC §15.3).

```
hooks: [
    `prompt { |base|
        let b = try { return !{git branch --show-current | from-line} } { |_| return '' }
        if $[$b == ''] { return $base } else { return "$base [$b] " }
    },
]
```

`complete` receives the same `[words, current, offset, prefix, end]` record
as `_ed-parse` (section 7). A candidate's `replacement` goes into the source;
its `display` goes into the menu. The editor replaces only `offset..cursor`,
so a whole-word replacement would leave the old suffix attached if the
cursor were still inside the word. This Git branch completer filters by
`prefix` and returns `[]` unless the cursor is at `end`. It renders each
replacement with `ral-quote` and displays the branch name unchanged:

```
hooks: [`complete { |[words: ws, current: i, prefix: p, end: e]|
    let st = _ed-get
    let head = intercalate ' ' !{take 2 $ws}
    if $[$e == $st[cursor] && $i == 2 && !{elem $head ['git checkout', 'git switch']}] {
        let branches = try { return !{lines !{git branch '--format=%(refname:short)'}} } { |_| return [] }
        let n = length !{chars $p}
        let hits = filter { |b| $[!{slice $b 0 $n} == $p] } $branches
        return !{map { |b| [replacement: !{ral-quote $b}, display: $b] } $hits}
    } else { return [] }
}]
```

The minimal frontend, used on dumb terminals, dispatches no
`buffer-change` or `complete` hooks and no editor keybindings, and shows
no ghost text or highlights. Command handlers and the other four events do not
depend on raw-mode editing and work there (SPEC §15.6).

## 6 Keybindings

A keybinding is ``[key: Str, guard: `always | `when Str, handler: block]``,
and every binding states its guard. The design
is one ordered dispatch table shared by every frontend, so that
precedence is decided once and the frontends cannot disagree: plugins in
load order, manifest order within a plugin, and the editor's built-in
action as the tail.

**A guard decides, not the handler.** A press runs the first entry whose
keys match and whose guard allows: `` `always `` allows every press, and
`` `when '<regex>' `` only one where the regex matches the text left of
the cursor. Whether a binding claims a press is settled before its
handler runs, and the handler returns `()`. There is
no fallthrough protocol for a handler to forget or get wrong. Several
`` `when `` bindings on one key compose as an ordered pattern match, and an
unmatched press does the built-in thing: a `` `when ``-guarded `tab`
cooperates with ral's own completion.

**Key notation has one spelling per key** (SPEC §15.6): chords are
`modifier-…-key`, a sequence is chords separated by spaces. Where a
terminal cannot distinguish two spellings (`ctrl-h` from `backspace`,
`ctrl-C` from `ctrl-c`, `shift-a` from `A`), the unreachable one is
refused, and the refusal names the spelling to use. A key that could be
written two ways would be bound twice and fire once.

**Load-time rules** keep the table honest:

- `ctrl-c` and `ctrl-d`, alone or in a sequence, are the session's escape
  hatches and cannot be bound. A wedged handler on either would leave no
  way to stop it or to leave the shell.
- The line editor's own keys cannot be bound either: `ctrl-j`,
  `shift-enter` and `alt-enter` insert a newline, and `ctrl-g` and
  `ctrl-x ctrl-e` open the external editor. Nor can a sequence that one of
  them begins or that begins one of them, such as `ctrl-x` alone: the
  shorter would shadow the longer.
- An unmodified key other than `f1` to `f12` carries a built-in editing
  action, so binding it requires a `` `when `` guard; otherwise the binding
  would shadow typing on every press. Modified chords and function keys may
  be bound `` `always ``, since replacing the editor default (`ctrl-t`,
  `alt-c`, `ctrl-r`) is the point.
- A sequence begins with `ctrl-x`, the prefix the line editor leaves free.
- A binding that can never fire loads with a warning naming what claims
  its keys first: an earlier `` `always `` binding on the same keys, or an
  `` `always `` binding on a proper prefix of the sequence, wherever loaded.

A handler receives `[key: Str, mode: Str]`: the binding's notation and the
editor's input mode at the press (`insert`, `command`, `replace`; always
`insert` in emacs). It reads the buffer with `_ed-get` and acts through
the other `_ed-*` builtins. When it returns without `_ed-accept`, the
editor re-enters with the handler's final buffer and cursor.

A keybinding handler is the one run that holds the terminal, which is
what `_ed-tui` needs (section 7).

## 7 The editor interface

The `_ed-*` builtins are the whole of a plugin's access to the editor.
They are installed only by the interactive host and hidden from `help`.
Each is its own builtin, not one `_ed` command with an op argument, so
that the checker sees each op's real return type and arity is fixed per
op. Signatures and contracts are SPEC §15.7. What a plugin author needs
to know that the table does not say:

- **Offsets are characters**, as `chars` splits text and `slice` counts it,
  never bytes.
  The cursor is clamped into the text after every write.
- **State is read whole.** `_ed-get` answers text, cursor, and the
  configured keymap (`emacs` or `vi`); the live vi mode arrives instead
  with a keybinding's `mode`.
- **`_ed-push` and `_ed-accept`** are zsh's `push-line` and `accept-line`.
  The pushed buffer returns at the next prompt, so a handler can run a
  generated command and give the user back the line they were typing.
- **`_ed-ghost` and `_ed-highlight`** set display state, not input. Among
  plugins the last in load order with non-empty ghost text wins. Each
  highlight call replaces the spans that run had set, spans from several
  plugins are composited with the later plugin on top, and out-of-range
  offsets are clamped. The style names are a fixed vocabulary (`command`,
  `builtin`, `prelude`, `argument`, `option`, `path-exists`,
  `path-missing`, `string`, `number`, `comment`, `error`, `match`,
  `bracket-1`, `bracket-2`, `bracket-3`); an unknown one is an error.
- **`_ed-parse`** reads the lexer's simple command at the cursor. Open
  strings and groups are allowed; no closing delimiters are added.
  `words[current]` is the selected word and `offset..end` is its written
  span, including quote delimiters. Use `prefix` for the part typed up to
  the cursor, not a slice of the source: single and hash quotes give literal
  contents, and double quotes retain the spelling of escapes and splices.
  A gap gives an empty word and prefix with `offset = end = cursor`. If
  only the left slice fails to lex, `prefix` is empty. If the whole buffer
  fails to lex, `words` is empty and no `complete` hook runs.
- **`_ed-set-lbuffer`** preserves the right side, just as a `complete`
  candidate does. A keybinding that replaces a whole word must account for
  any part of that word to the right of the cursor.
- **`_ed-history`** returns entries most recent first, deduplicated;
  limit `0` means all.
- **`_ed-state`** is the plugin's one persistent cell, held by the host
  for the session. The first call runs the updater on the default,
  later calls on the stored value; to read without changing, return the
  argument. The cell is a boundary: what it holds was written by an
  earlier run, so it is admitted against the type this call uses it at,
  before the updater runs, and refused with the field named when it does
  not fit. The updater's result must be first-order data.
- **`_ed-clipboard`** copies natively when ral runs locally and by OSC 52
  otherwise, and answers whether all of the text landed. It needs
  `editor: `write`.

**`_ed-tui`** runs a body with the editor suspended, stdout captured, and
the terminal lent to it, so that a fuzzy finder can draw while its pick
comes back as a string. The body is a command, its value its output; the
captured bytes are decoded lossily after stripping exactly one trailing
LF or CRLF. The call never raises. On success `status` is `0`; when the
body fails, `status` is its exit code and `output` its error message, so
a plugin tells cancellation (fzf's 1 and 130) from a real error without
wrapping in `try`. The terminal is lent only to a keybinding handler.
From any other hook, or nested inside another `_ed-tui`, the call
reports status 1 and says why instead of raising, since those runs have
no terminal to lend.

## 8 Configuration

A plugin is configured by applying its function to its options in the
rc's `plugins:`. The options' type is the plugin's own: whatever its
function makes of its argument, held to the rc's application before
anything runs. Every configurable shipped plugin reads its options with
`get $options key <default>`, so its argument is a map: `[:]` gives every
default, and a record such as `[key: alt-z]` is refused at the rc's
application. `autosuggestion` has nothing to configure and ignores its
argument. A plugin may as well take a record or a block.

Options, not `env:`, configure a plugin at load. A plugin's code runs while
the rc is evaluated, before the rc's `env:` applies, so a variable it reads
then comes from the environment ral started in. `fzf-completion`'s
trigger defaults to `$FZF_COMPLETION_TRIGGER` read so, and its `trigger:`
option sets the trigger from the rc. A handler runs after the rc is applied, and sees its `env:`.

A conditional or computed plugin list is ordinary rc code. The rc's record
has every key (SPEC §15.3), so the lines below belong in a complete rc,
such as [rc.example](rc.example), not a file on their own:

```
let _shipped = use xdg:config/ral/plugins/shipped.ral
let _plugins = if !{succeeds { which fzf > /dev/null }} {
    return [!{$_shipped[autosuggestion] [:]}, !{$_shipped[fzf-files] [:]}, !{$_shipped[fzf-history] [:]}]
} else {
    return [!{$_shipped[autosuggestion] [:]}]
}
```

Then write `plugins: $_plugins` in the rc's final record.

## 9 Examples

The plugins shipped in `plugins/` are the working examples, and each is
loaded in CI (`just test`). Each file's header shows the rc lines that
load it.

- `autosuggestion.ral`: fish-style ghost text from history, one
  `buffer-change` hook over `_ed-get`, `_ed-history`, and `_ed-ghost`.
- `zoxide.ral`: handlers (`z`, `zi`), a `chpwd` hook, and a keybinding
  with `_ed-tui`, with a configurable key.
- `fzf-files.ral`, `fzf-cd.ral`, `fzf-history.ral`: fzf's `CTRL-T`,
  `ALT-C`, and `CTRL-R` widgets. They port fzf's own `key-bindings.zsh`,
  and what those scripts share (the option stack, the `fzf-tmux` switch,
  the exit statuses) is one module, `plugins/lib/fzf.ral`, bound with
  `use` at each plugin's top level, where the path resolves beside the
  plugin file.
- `fzf-completion.ral`: a `` `when ``-guarded `tab` for a configurable
  trigger (normally `**`). The picker opens only at the word's end, and
  only if its lexer-derived `prefix` ends in the literal trigger. The query
  uses that prefix without the trigger. A Tab not claimed by the guard
  follows ordinary key routing; if the guard claims it but the handler
  declines to open the picker, the key does not fall through.

`fzf-cd` shows the whole shape: a private import, a function of its
options, one keybinding, the shared picker with a continuation that runs
only on a selection, and the `push`, `set`, `accept` triple.

```
let [pick: _pick, var: _var] = use 'lib/fzf.ral'

let plugin = { |options| [
    name: fzf-cd,
    handlers: [:],
    hooks: [],
    keybindings: [[key: !{get $options key alt-c}, guard: `always, handler: { |_|
        _pick '--reverse --walker=dir,follow,hidden --scheme=path' "!{_var FZF_ALT_C_OPTS ''} +m" `walk !{_var FZF_ALT_C_COMMAND ''} [] { |[d]|
            _ed-push
            _ed-set [text: `set "cd !{ral-quote !{absolute-path $d}}", cursor: `keep]
            _ed-accept
        }
    }]],
] }
```

A small `buffer-change` plugin with no options, dimming everything after
a `#`:

```
let _dim = { |_|
    let text = !{_ed-get}[text]
    let [code, ...rest] = re-split '#' $text
    if !{is-empty $rest} { _ed-highlight [] } else {
        _ed-highlight [[start: !{length !{chars $code}}, end: !{length !{chars $text}}, style: 'comment']]
    }
}

let plugin = { |_| [name: dim-comment, handlers: [:], hooks: [`buffer-change $_dim], keybindings: []] }
```

## 10 Deliberately not supported

Each of these is a choice, not a gap.

- **A capability manifest.** See section 2. Confinement is `grant` and
  the session ceiling.
- **Run-time registration.** Hooks, keybindings, and command handlers come
  only from the manifests the rc lists.
- **Return-value fallthrough in keybindings.** A guard claims a press
  before the handler runs.
- **Plugins outside the interactive `ral`.** Batch hosts, exarch, and
  synod load no REPL plugins and install no `_ed-*`; portable code must not
  assume them (SPEC §15, §15.8).
- **Key sequences not under `ctrl-x`, and a bindable `ctrl-c` or
  `ctrl-d`.** See section 6.

Wanted, not built:

- **Left and right prompt hooks.** `prompt` transforms the whole prompt
  string, which suffices for decorating the left and leaves no clean way
  to contribute to a right-hand prompt.
- **Several handlers for one event.** A manifest lists each event once,
  since the host dispatches and brakes a plugin's hooks by event; one
  handler can do both jobs.
- **Asynchronous prompt segments.** A `prompt` handler runs to
  completion before the prompt draws; slow work such as VCS queries
  wants a cached result.
- **Highlight-style overrides.** The style vocabulary is fixed and the
  rc keyset has no key to remap it.
- **`_ed-parse` over the parser.** It splits the lexer's tokens, so a
  cursor inside `$[…]`, a list literal, or a redirect target is not seen
  for what it is.
