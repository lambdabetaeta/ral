---
generated_at_commit: 224fd18b
generated_at_date: 2026-12-09
covers_paths: [plugins/, ral/src/repl/plugin.rs, ral/src/repl/plugin/, ral/src/repl/keybinding.rs, ral/src/repl/enquiry.rs]
---

# Map: repl / plugins

The plugin runtime — the hook model, the `_ed-*` editor builtins,
keybindings, and startup loading. **A plugin is split
at the protocol: its hooks and persistent command handlers live engine-side,
in the shell's hook table and handler stack, and never cross to the REPL host;
its editor state, keybinding table, and first-order manifest live host-side, in the REPL's `PluginRuntime`; the two meet only
through dispatches one way and two enquiry classes the other.** Editor state
is a host concern, so core holds none of it
([[decisions/260514_repl-builtins-stay-in-repl|repl-builtins-stay-in-repl]]).
The runtime is frontend-neutral: it drives the in-editor plugin surface —
ghost text, highlight overlays, chord dispatch — that the rustyline editor renders ([[map/repl/frontend|frontend]]); this page owns
the runtime, that page owns the rendering.

## The hook model

A *hook* is a handler a plugin's manifest names for one of six events (the
`HookEvent` enum, whose labels are the keys of the manifest's `hooks:` table;
both come from one `hook_events!` row per event in core's
`shell/runtime/state/hooks.rs`, [[map/core/shell-state|shell-state]]),
registered into the shell's hook table under `HookName::plugin(name, event)`
by the load builtin, with the policy its event needs
(`load.rs::register_plugin_hooks`, an exhaustive match on the event): all as `HookSig::Hook { kind }`, all
`Denied` terminal authority, `buffer-change` and `complete` taken `aside`,
`prompt` taken with capture like the session prompt; a keybinding's
handler as `key#<index>` (its position in the manifest, so two guarded bindings on one key stay distinct) with `DefaultPolicy::leased()`, so an `_ed-tui` body
can foreground a captured pipeline. **A keybinding handler is the only run
that holds the terminal**, which is all `_ed-tui` asks.

**Running a hook is a dispatch.** `ReplHost::run_hook` sends one
`Program::Hook` run — with an optional wall, and optionally a `PluginContext`
installed host-side for that dispatch — and answers a `HookResult`. The
engine applies the registered policy: `aside` runs the hook on a
`Shell::join_session` sibling, which *shares* the session's cancel root, so a
Ctrl-C struck while a hook runs reaches it, while one aimed at a command
already in flight is older than every frame the aside mints, and
nothing it does flows back. Plugins run under the session's grant stack: the
root layer plus any `--capabilities` layer pushed at boot.

**Each event passes one payload, a core type the manifest is checked
against.** The payloads (`PreExec`, `PostExec`, `Chpwd`, `BufferChange`,
`CommandAt`, `KeyPress`; `prompt`'s is the `String`) are `Typed` records in
`ral_core::shell::runtime`, which the dispatchers encode, so a handler the
plugin file writes or imports, of the wrong arity or reading a field its
payload lacks, refuses the plugin before it runs. A handler a factory takes
from its options is not checked, since rc `plugins:` values are only decoded:
registration catches its arity, `parse` a missing guard, and a misread field
fails when the hook fires. Results stay free: each is read per event when the
hook fires.

- **Lifecycle** — `exec.rs::fire(t, host, event, payload)` dispatches the event
  on every plugin registering it, with its `PostExec {src, status}` or
  `Chpwd {old, new}` ([[map/repl/loop|`exec.rs`]] fires them after each line). A
  fault prints at once; the value is ignored.
- **Pre-exec** — [[map/repl/loop|`exec.rs::pre_exec`]] folds the plugins'
  `pre-exec` hooks over the line, each a dispatch with `PreExec {src}` whose `Str`
  result is the next hook's line. A `()` or an `exit` leaves the line; so do a
  fault and a value of another shape, each reported (the latter as a plugin
  warning), so no hook can stop every line.
- **Prompt** — [[map/repl/loop|`prompt.rs`]] folds every plugin `prompt` hook
  over the session prompt's text, reading each result as the session prompt
  is read.
- **Buffer-change** — `run_buffer_change_hooks`, called from rustyline's
  `Hinter`, dispatches each plugin's hook
  whenever the line or cursor moves, with `BufferChange {old}` (the payload carries only what the event alone knows; the
  editor is read through `_ed-*`), then gathers the
  ghost text and highlight spans the handlers left in the context.
- **Complete** — `run_complete_hooks`, called from `RalHelper`'s `Completer`
  ([[map/repl/frontend|frontend]]), reads the simple command at the cursor with
  `completion::parse_at` and gives each plugin's `complete` hook the
  `CommandAt` record `{words, current, offset}` — the one `_ed-parse`
  answers. A handler's value decodes as `Vec<Candidate>` (`Candidate`'s
  `Datum`: a `Str` is both fields, else exactly `{replacement, display}`);
  the first non-empty list claims the word from `offset`, an empty one or `()`
  passes on, and a mis-shaped value defers a plugin warning and passes. `None` — no
  handlers, a buffer that does not lex, no claim — leaves the engine's
  `completion::complete` to answer. Whatever the hook wrote to the editor is
  dropped; only its state cell is kept.
- **Keybinding** — `keybinding.rs::dispatch_keybinding` (below).

`buffer-change` and `complete` both go through `plugin.rs::run_braked`, under
the event's `Brake` (its event and wall, `BUFFER_CHANGE` or `COMPLETE`): it
reads the plugin's state cell, the history and the configured keymap under one
lock, dispatches with a wall and a fresh `PluginContext`, then under one lock
saves the state cell back, defers any fault, and folds the outcome into the
breaker.

The runtime's lock is never held across a dispatch: the host answers the
dispatch's `repl-editor` enquiries from that very state.

## Faults and the breaker

A hook fault is rendered by the engine against the session's source registry,
where the load registered the plugin's text, so it points at the plugin
file's line exactly as a command fault does, and it is labelled
`plugin 'p' hook 'h'` by `HookName::fault_label` — every plugin fault prints
one shape. A hook inside the readline loop defers its fault through
`defer_plugin_message` past the line-erase escape, flushed by
`flush_pending_messages` ([[map/repl/frontend|frontend]]); a lifecycle hook
prints at once.

**A buffer-change hook fires on every keystroke and a complete hook on every
Tab, so a slow or faulting one is braked.** `HookHealth` (per plugin and event,
in `LoadedPlugin::health`) is a circuit breaker: `FAULT_LIMIT` consecutive
faults, or any run overrunning the wall its dispatch arms
(100 ms for `buffer-change`, 500 ms for `complete`), trips it and the hook is
skipped for the rest of the session; any other ending resets the count.
`HookHealth::record_outcome` folds the dispatch's `Outcome` (`host.rs`) in.
`PluginRuntime::with_hook(event)` names the plugins registering `event` whose
breaker has not tripped, which is every caller's one list of handlers. The trip
emits one disable notice (`errfmt::format_plugin_disabled`). The wall is
cooperative — the machine polls cancellation, so an overrunning handler is
preempted.

## The `_ed-*` builtins

`plugin/ed_builtins.rs` defines `ED_BUILTINS`, the line-editor builtin family,
one `BuiltinEntry` per op so the typechecker sees each return type and arity is
fixed per op ([[invariants/fixed-arity|fixed-arity]]). The `_` prefix hides
them from `help`. They split into reads (`_ed-get`, answering the whole `EditorSnapshot`), buffer writes (`_ed-set`, `_ed-set-lbuffer`,
`_ed-insert`, `_ed-push`, `_ed-accept`), display effects (`_ed-ghost`,
`_ed-highlight`), services (`_ed-tui`, `_ed-history`, `_ed-parse`, `_ed-state`),
and terminal escapes (`_ed-clipboard` copies natively when local, else by OSC 52; `_ed-hyperlink` is OSC 8).

Each is a **thin engine-side builtin**: it keeps its own checks — the grant, via
`ask`/`answer` (`Shell::check(op.flag(), name)` then the enquiry), and its
arguments' shape — and puts the rest to the host as one enquiry, decoding the
answer strictly. **A grant follows the request**: `enquiry::Gated` names the
grant a request needs (`flag`) and turns into an `Enquiry`, implemented by
`EditorOp` (`` `repl-editor ``) and `ClipboardReq` (`` `repl-clipboard ``,
`editor.write`), so a builtin checks every grant it needs before its first effect
— `_ed-state`, whose cell read needs `read` and write `write`, checks `write`
first, before its updater runs. `_ed-tui` needs `editor.tui` and the terminal, not the
editor: `Mooring::lend_terminal` is `Some` only from `Leased` (a keybinding
handler's run), so anywhere else, or nested, it answers status 1 with a
sentence saying this run holds no terminal to lend. Its captured stdout is
decoded lossily after removing one LF or CRLF (`repl::captured_line`, over `io::without_terminator`);
a lone CR, embedded NULs, and preceding terminators remain. Captured prompt
text follows the same rule; returned prompt Strings do not. The host answers an editor
op only while a `PluginContext` is installed for the dispatch — inside a
plugin handler — and refuses otherwise with "no plugin context". The builtins ride the
REPL surface the `repl` recipe boots, so the typechecker reads them off the
session's own builtin table from the first rc check.

## Context and editor state

`plugin/editor.rs` holds the host-side types. `PluginContext` is installed by
`ReplHost` around one hook's dispatch and taken back after it: the live
`editor_state` (private fields: `apply` clamps the cursor into the text after
every op) with its `Keymap`, the `history` (an `Arc<[String]>`), the `outputs` (ghost text,
highlight spans, pushed buffer, accept flag), and the plugin's `state_cell`,
saved back onto its `LoadedPlugin` afterwards. `PluginContext::apply` answers
one `EditorOp`; `Get` answers `EditorSnapshot {text, cursor, keymap}`, whose
`keymap` is the configured one (`emacs` or `vi`, the `Keymap` datum), never the
live vi mode — rustyline has no mode-change callback, so that rides a
keybinding's `KeyPress` as `mode` (below). All cursor offsets here are **character** offsets; core's
`text::char_to_byte` / `text::byte_to_char` convert at the rustyline boundary
so plugin code never handles UTF-8.

## The enquiry vocabulary

`enquiry.rs` types the REPL's three classes once, for builtin and host alike:
`` `repl-editor `` carries an `EditorOp` (`get`, `set`, `set-lbuffer`,
`insert`, `push`, `accept`, `ghost`, `highlight`, `history`, `state-get`,
`state-set`) and answers `EditorSnapshot` or data; `` `repl-plugin `` carries
a `PluginNote` — `loaded` with the manifest's first-order part; `` `repl-clipboard `` carries a `ClipboardReq` and answers
whether the whole text landed. A bare `` `state-set `` sets `()` as
`` `state-set () `` does. `EditorOp` and `ClipboardReq` are `Gated`. An
unknown class or tag is refused by name.

## Runtime, manifests, loading

`plugin.rs::PluginRuntime` is the `Arc<Mutex<…>>` the `ReplHost` holds,
threaded between the loop, rustyline's `Hinter`/`Highlighter` callbacks, and keybinding dispatch. It holds the
host's plugin list (`LoadedPlugin`s, told by the load builtins), the `KeyRouter`,
and the `keybindings_dirty` flag directly and partitions the rest into
`EditorHooks`, `Keybindings`, and `DeferredDiagnostics` so each call site
reaches only its slice. `PluginRuntime::note` takes what a load builtin says:
`admit` re-validates a manifest into a `LoadedPlugin` (chords parsed, guard
regexes compiled) — the engine's own admission checks do not excuse it — and
may refuse, which the builtin acts on.

The frontend-neutral key vocabulary lives in `plugin/router.rs`:
`parse_key_notation` yields a sequence of `KeyChord`s (a `KeyName` plus
`ctrl`/`alt`/`shift`) that rustyline adapts to `KeyEvent`s
(`chord_to_key_event`; rustyline normalises shift-tab itself); the grammar is
the SPEC's (§15.6), and a refusal is one sentence naming the offending text
(a modifier twice, a non-key, a control character, and the spellings a
terminal cannot tell apart — `shift` with a character, `ctrl` with an uppercase
letter, `ctrl-h`/`i`/`m`/`[` — each with "did you mean …?", other modifiers
kept). `Keymap` (`Emacs` / `Vi`) reduces rustyline's
`EditMode`. **Keybinding dispatch is one ordered router**: `KeyRouter` — held
on the runtime, rebuilt by `keybindings_changed` whenever the plugin list
changes — flattens every binding in load order (then manifest order within a
plugin), and `resolve` returns the first entry whose chord *sequence* equals
the one pressed and whose `guard` regex (matched against the text left of the
cursor) allows.
`Resolution::Claimed` names the owning plugin and binding index;
`Resolution::Default` is the editor's built-in tail, which each backend
realises natively (rustyline's per-sequence `RouterKeyHandler` returns `None`,) — precedence is decided
once, so the frontends cannot disagree. Resolution is pure host-side work,
safe inside editor callbacks where no dispatch may run.

**Sequences are rustyline's.** rustyline binds `Event::KeySeq` in its own trie
but consults sequences only after `ctrl-x` (emacs) or a key the keymap leaves
unbound, so `KeySpec::bind` requires a sequence to begin with plain `ctrl-x`.
A bound *prefix* is consulted before rustyline reads on, so an unguarded
binding on a proper prefix of a sequence kills it: `dead_entries` pairs each
entry with its blocker — an unguarded entry on the same sequence loaded
earlier, or on a proper prefix wherever loaded.

- `plugin/manifest.rs` — a manifest is a written record, directly at the
  file's tail or at the tail of a written one-parameter factory (SPEC §15.3).
  Its runtime carrier is a map; `parse(MapRef)` splits it into the first-order
  `Manifest` (`{name, hooks, keybindings: [{key, guard}]}`) the host is told
  and the `ManifestHandlers` (hook, keybinding, and command-handler values)
  the engine keeps. A `KeySpec`'s `key` and core `Guard` are decoded as data
  (`data_field`; the handler, a block, is the one field that is not), and it
  is validated at load — notation parsed, a
  `` `when `` regex compiled (`` `always `` is unguarded):
  `ctrl-c`/`ctrl-d` are reserved outright, as any chord of a sequence
  (`reserved_action`, the session's escape hatches); a sequence not beginning
  with `ctrl-x` is refused; and an unguarded binding on a single chord
  carrying a ral-owned built-in action (`builtin_action` — every unmodified
  key except F1–F12, none once any modifier is set) is a load error, so
  same-key bindings compose as an ordered match with the built-in as the
  final arm. A `capabilities:` key is refused statically, with advice to
  wrap an invocation in `grant { … }`: plugins run with host authority.
  `typecheck::table::declared(Form::Manifest)` names the four admitted keys —
  `name` (required, `String`), `handlers`, `hooks`, `keybindings`.
  `check_options` checks them key by key during generation: unknown keys
  are T0076, a missing `name` is T0081, including for `()` or an empty file.
  A written `handlers:` map is checked arm by arm;
  a bound or computed map meets `Map(U([String] → Command))` as a whole.
  A record is refused with the map spelling, `[:, name: { |args| … }]`.
  These equations reach decoder admission sites before sealing.
  Syntax guarantees the manifest result's shape and keyset; `parse` checks
  field value shapes, domains and installability, not those facts again.
  `hooks:` is a table of the six events, each handler held to a function of
  its event's payload, so an unknown event is T0076 (form
  `plugin manifest hooks`) and `parse_hooks` never meets one. `keybindings:`
  is one ordered list of the closed record `[key, guard, handler]`: every
  binding states its guard, its handler takes a `KeyPress {key, mode}`, and
  manifest order is router order. Hook results are host-checked, rendered
  or discarded, not passed unchecked to typed code.
  Command arms are vetted again at install against the same constant
  `U([String] → Command)` type, yielding a verdict, never a scheme.
  Head types and argument gates depend only on Σ and lexical bindings;
  handled names contribute only diagnostic context. A handler for an external name therefore cannot widen
  its external argument gate. `handlers:` installs persistent handlers;
  scoped handlers use `within`, and interactive functions use `let`.
- `plugin/load.rs` — startup-only `load_plugin`, called by the rc plan with
  an options map. A key without a path separator names exactly
  `<config>/ral/plugins/NAME.ral`; any other key is a written path, with
  sigil expansion and anchoring as for `use`. `resolve_plugin_path` judges
  that one candidate with `shell.locate`, without fallback or extension
  inference. The file is checked against Σ and run under Σ through
  `shell::load::evaluate_closed` with `table::declared(Form::Manifest)`.
  It sees no rc or session bindings, and its helper `let`s stay local;
  shared helpers are modules. Its check and run use the session's grant.
  The file must end in a written record
  or a written block of exactly one parameter whose body's tail is that
  record; factory recursion is disabled inside the body. A bound factory,
  spread or computed tail is T0077. `instantiate` applies the factory to its
  options under the startup mooring; their contents are not checked against
  its parameter type. A direct manifest refuses non-empty options.
  After instantiation the loader asserts the statically guaranteed record
  shape and calls `manifest::parse` for value validation.
  Hooks and handlers are installed before the host enquiry
  `` `repl-plugin `loaded ``. Any failure, including host refusal, removes the
  hooks and the locally retained `FrameHandle`s. Only committed names enter
  the session's `HookTable` ledger, for duplicate checks. Plugins live for
  the session; there is no
  load or unload command. A new plugin requires a new session. Loading also runs the
  shadow lint host-side (`PluginRuntime::admit`): a binding the router's
  `dead_entries` flags is warned about, not rejected, when either it or its
  blocker belongs to the plugin being loaded — a later unguarded prefix can
  kill an earlier plugin's sequence.
- `keybinding.rs` — when a plugin-registered key fires, rustyline stashes a
  `PendingKeybinding` and accepts the line; `dispatch_keybinding` then
  dispatches the handler's hook outside the readline borrow with a fresh
  context, resolving the owning plugin by **name**
  (`PluginRuntime::resolve_keybinding`, which also yields the key notation the
  handler's `KeyPress {key, mode}` carries) and saving its `state_cell` back
  exactly as the braked path does. `mode` is `insert`, `command` or
  `replace`: the editor's input mode at the press, which rustyline's
  `EventContext::input_mode()` gives the handler (`RouterKeyHandler`) and
  `PendingKeybinding.mode` carries across the accepted line (`insert` in
  emacs). A `PendingKeybinding` carries the
  plugin's name plus a binding index *within* it, never a position in the
  runtime `Vec`; a resolution miss re-edits the line unchanged.
- `plugins/` (repo root) ships `autosuggestion.ral` as a direct manifest,
  `fzf-*.ral` and `zoxide.ral` as written one-parameter factories, and the
  shared module `lib/fzf.ral`, written against the `_ed-*` builtins.
- `plugin/rustyline.rs` is the runtime's rustyline boundary: `sync_plugins`
  reconciles rustyline's binding table by full unbind-then-rebind,
  registering one `RouterKeyHandler` per distinct bound sequence
  (`bound_keys`, in `plugin/router.rs`), as an `Event::KeySeq` of
  `chord_to_key_event`s, that consults the live router on each press. The
  bound events live on `RustylineFrontend` (`Vec<Event>`), passed to
  `sync_plugins` by `&mut`. `CtrlDHandler` and the rustyline `chord_to_key_event` conversion
  live here too, over the `RalHelper` editor rustyline adapts against
  ([[map/repl/frontend|frontend]]).

_The design narrative is `docs/PLUGINS.md`; the formal account is `docs/SPEC.md` §15.5-§15.7._
