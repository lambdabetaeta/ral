//! The plugins as the host holds them.
//!
//! [`Plugins`] is one table of their hooks in precedence order (list order,
//! then the order within `adds:`), told once, in the boot answer, with their
//! state cells.  The handlers stay in the engine.
//!
//! The `Mutex<PluginRuntime>` is shared by rustyline's callbacks, the REPL's
//! own keybinding dispatch and the engine's enquiries, and is partitioned so
//! that each call site reaches for only the slice it owns:
//!
//! - [`EditorHooks`] — prev-buffer change-detection state, the most recent
//!   hook outputs (ghost text, highlights), and the keymap.  Touched by
//!   Hinter/Highlighter callbacks.
//! - [`Keybindings`] — the stack of buffers to edit on.
//! - [`DeferredDiagnostics`] — a key handler's faults, buffered for later
//!   flushing past line-erase escapes.
//!
//! One invariant is load-bearing: the lock is never held across a dispatch,
//! since the host answers the dispatch's enquiries from this very state.

pub(super) mod editor;

use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::errln;
use ral_core::io::ansi::{self, BOLD_YELLOW, RESET};
use ral_core::io::terminal;
use ral_core::shell::runtime::{
    BufferChange, Candidate, CommandAt, EventPayload, HookEvent, HookName,
};
use ral_core::sync::LockExt as _;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use self::editor::{EditorState, HighlightSpan, PluginContext};
use super::completion::parse_at;
use super::frontend::EditBuffer;
use super::host::{HookResult, Outcome, ReplHost};
use crate::protocol::keys::KeyChord;
use crate::protocol::plugin::{KeyBinding, PluginHook, Trigger};
use crate::protocol::rc::Keymap;
use ral_core::text::{byte_to_char, char_to_byte};
use std::sync::{Arc, Mutex, MutexGuard};

// ── Lock helper ─────────────────────────────────────────────────────────

pub(crate) fn lock(m: &Mutex<PluginRuntime>) -> MutexGuard<'_, PluginRuntime> {
    m.lock_ignore_poison()
}

// ── Substructs ──────────────────────────────────────────────────────────

/// State touched by the editor's hook callbacks (`Hinter`, `Highlighter`,
/// buffer-change driver).  `previous` tracks the last (text, cursor) so
/// `run_buffer_change_hooks` can short-circuit no-op events.
#[derive(Default)]
pub(super) struct EditorHooks {
    previous: EditBuffer,
    /// Latest ghost text produced by a buffer-change hook.
    pub(super) ghost: Option<String>,
    /// Latest highlight spans, composited across all plugins.
    pub(super) highlights: Vec<HighlightSpan>,
    keymap: Keymap,
}

/// Keybinding-side state.  `buffers` is the stack of what the next reads edit,
/// pushed by `_ed-push` and by a key that leaves a line to edit on.
#[derive(Default)]
pub(super) struct Keybindings {
    pub(super) buffers: Vec<EditBuffer>,
}

/// A key handler's faults, kept until the drawn line is erased, which would
/// take them with it.
#[derive(Default)]
pub(super) struct DeferredDiagnostics {
    pub(super) messages: Vec<String>,
}

/// The editor's side of the plugins.  Wrapped in a `Mutex` because rustyline
/// requires `ConditionalEventHandler: Send + Sync`.
#[derive(Default)]
pub(crate) struct PluginRuntime {
    pub(super) hooks: EditorHooks,
    pub(super) keybindings: Keybindings,
    pub(super) diagnostics: DeferredDiagnostics,
}

// ── The table ───────────────────────────────────────────────────────────

/// Failures in a row that turn a hook on the editing path off.
const STRIKES: u32 = 3;

/// One hook, and what fires it.
pub(super) struct Hook {
    pub(super) plugin: String,
    pub(super) name: HookName,
    on: On,
    /// Failures in a row, an overrun wall being one.
    strikes: AtomicU32,
}

enum On {
    Event(HookEvent),
    Key(KeyBinding),
}

impl Hook {
    /// The binding, of a key's hook.
    pub(super) fn key(&self) -> Option<&KeyBinding> {
        match &self.on {
            On::Key(binding) => Some(binding),
            On::Event(_) => None,
        }
    }

    /// Count a run's outcome; whether it is the one that turns the hook off.
    fn strike(&self, failed: bool) -> bool {
        if failed {
            self.strikes.fetch_add(1, Ordering::Relaxed) + 1 == STRIKES
        } else {
            self.strikes.store(0, Ordering::Relaxed);
            false
        }
    }
}

#[derive(Default)]
pub(crate) struct Plugins {
    hooks: Vec<Hook>,
    /// Each plugin's `_ed-state` cell, by its name.
    pub(super) cells: Mutex<HashMap<String, FOValue>>,
}

impl Plugins {
    pub(super) fn new(told: Vec<PluginHook>) -> Self {
        let hooks = told
            .into_iter()
            .map(|hook| Hook {
                name: hook.name(),
                plugin: hook.plugin,
                on: match hook.on {
                    Trigger::Event(event) => On::Event(event),
                    Trigger::Key(spec) => On::Key(spec.bind().expect("the installer bound it")),
                },
                strikes: AtomicU32::new(0),
            })
            .collect();
        Self {
            hooks,
            cells: Mutex::default(),
        }
    }

    /// The hooks `event` fires, those turned off left out.
    pub(super) fn on(&self, event: HookEvent) -> impl Iterator<Item = &Hook> {
        self.hooks.iter().filter(move |hook| {
            matches!(hook.on, On::Event(on) if on == event)
                && hook.strikes.load(Ordering::Relaxed) < STRIKES
        })
    }

    /// The hook at `index`, as [`Self::claimant`] gave it.
    pub(super) fn at(&self, index: usize) -> &Hook {
        &self.hooks[index]
    }

    /// The first binding of exactly `chords` whose guard allows the text left
    /// of byte `pos`, by its place; `None` leaves the key to the editor's
    /// built-in action.
    pub(super) fn claimant(
        &self,
        chords: &[KeyChord],
        line: &str,
        pos: usize,
    ) -> Option<(usize, &KeyBinding)> {
        self.hooks.iter().enumerate().find_map(|(at, hook)| {
            let binding = hook.key()?;
            let allows = binding
                .guard
                .as_ref()
                .is_none_or(|g| line.get(..pos).is_some_and(|left| g.is_match(left)));
            (binding.chords == chords && allows).then_some((at, binding))
        })
    }

    /// The distinct bound sequences, in table order: the line editor takes one
    /// handler a sequence.
    pub(super) fn bound_keys(&self) -> Vec<&[KeyChord]> {
        let mut out: Vec<&[KeyChord]> = Vec::new();
        for binding in self.hooks.iter().filter_map(Hook::key) {
            if !out.contains(&&binding.chords[..]) {
                out.push(&binding.chords);
            }
        }
        out
    }

    /// A warning for each binding that can never fire.  An unguarded one blocks
    /// every later one on its sequence, and every one whose sequence it is a
    /// proper prefix of wherever it sits: the line editor consults a bound
    /// prefix before reading on.
    pub(super) fn shadowed(&self) -> Vec<String> {
        let keys = || self.hooks.iter().filter_map(|h| Some((h, h.key()?)));
        keys()
            .enumerate()
            .filter_map(|(i, (hook, dead))| {
                let (_, (by, live)) = keys().enumerate().find(|(j, (_, b))| {
                    b.guard.is_none()
                        && dead.chords.starts_with(&b.chords)
                        && (*j < i || b.chords.len() < dead.chords.len())
                })?;
                Some(format_plugin_warning(
                    &hook.plugin,
                    &format!(
                        "keybinding '{}' of plugin '{}' will never fire: an unguarded '{}' \
                         binding of plugin '{}' claims it first",
                        dead.key, hook.plugin, live.key, by.plugin
                    ),
                ))
            })
            .collect()
    }
}

// ── Deferred diagnostics ────────────────────────────────────────────────

/// Buffer an already-rendered plugin diagnostic for the REPL loop to flush
/// after readline returns.
pub(super) fn defer_plugin_message(runtime: &Mutex<PluginRuntime>, message: String) {
    lock(runtime).diagnostics.messages.push(message);
}

/// Drain and write any buffered plugin diagnostics to stderr.
///
/// Called by the editor at points where the terminal is in a stable
/// state (after any line-erase escape, before the next prompt) so each
/// message lands on its own durable line above the prompt.
pub(crate) fn flush_pending_messages(runtime: &Mutex<PluginRuntime>) {
    let msgs: Vec<String> = std::mem::take(&mut lock(runtime).diagnostics.messages);
    for m in msgs {
        errln!("{m}");
    }
}

/// Format the circuit-breaker's disable notice: `plugin '<name>': hook
/// '<kind>' disabled for this session (<reason>)`.  Returned as a string (no
/// trailing newline), for the caller to print.
fn format_plugin_disabled(plugin_name: &str, kind: &str, reason: &str) -> String {
    let c = terminal::stderr_color();
    let (yellow, reset) = (ansi::when(c, BOLD_YELLOW), ansi::when(c, RESET));
    format!(
        "{yellow}plugin{reset} '{plugin_name}': hook '{kind}' disabled for this session ({reason})"
    )
}

/// Format a plugin warning with consistent styling.  Returned as a string (no
/// trailing newline), for the caller to print or defer.
fn format_plugin_warning(plugin_name: &str, msg: &str) -> String {
    let c = terminal::stderr_color();
    let (yellow, reset) = (ansi::when(c, BOLD_YELLOW), ansi::when(c, RESET));
    format!("{yellow}plugin{reset} '{plugin_name}': warning: {msg}")
}

/// A keybinding flagged by rustyline: the hook that claimed the key, by its
/// place in the table, and the notation it is bound under.
pub(super) struct PendingKeybinding {
    pub(super) hook: usize,
    pub(super) key: String,
    /// Cursor position as a byte offset into the line at the moment the key fired.
    pub(super) cursor_byte: usize,
    /// The editor's input mode at the press: `insert`, `command` or `replace`.
    pub(super) mode: &'static str,
}

// ── Circuit breaker ─────────────────────────────────────────────────────

/// Foreground wall for a single buffer-change hook run, its keystroke budget.
/// The wall is cooperative — the machine polls cancellation at every step, so
/// any handler doing ordinary work (iteration, command spawns, recursion) is
/// preempted at the next step.
const BUFFER_CHANGE: Duration = Duration::from_millis(100);

/// The same wall, longer, for a `complete` hook, which runs on a Tab press and
/// may consult the disk or a command.
const COMPLETE: Duration = Duration::from_millis(500);

/// Run `hook` on `payload` within `budget`, against the buffer `line`, the
/// cursor at char `pos`.  A fault is printed at once, and a hook that fails, or
/// overruns, [`STRIKES`] times in a row is turned off, saying so.
fn run_braked<P: EventPayload>(
    t: &dyn Transport,
    host: &Arc<ReplHost>,
    hook: &Hook,
    budget: Duration,
    payload: P,
    line: &str,
    pos: usize,
) -> HookResult<P::Result> {
    let keymap = lock(&host.runtime).hooks.keymap;
    let ctx = PluginContext {
        editor_state: EditorState::new(line.to_owned(), pos, keymap),
        ..PluginContext::default()
    };
    let hr = host.run_plugin_hook(t, hook, payload, Some(budget), Some(ctx));
    if let Outcome::Faulted(fault) | Outcome::Walled(fault) | Outcome::Stopped(fault) = &hr.outcome
    {
        host.above.print(format!("{fault}\n"));
    }
    if hook.strike(matches!(
        hr.outcome,
        Outcome::Faulted(_) | Outcome::Walled(_)
    )) {
        let why = format!(
            "it failed, or overran its {}ms budget, {STRIKES} times in a row",
            budget.as_millis()
        );
        let msg = format_plugin_disabled(&hook.plugin, P::EVENT.into(), &why);
        host.above.print(msg + "\n");
    }
    hr
}

// ── Braked hooks ────────────────────────────────────────────────────────

/// Drive buffer-change hooks whenever the line or cursor moves.
/// Called from `Hinter::hint()`, which holds no lock; the runtime lock is
/// taken and released around each dispatch.
///
/// `pos` is the byte offset rustyline supplies; it is converted once to a
/// character offset so everything downstream (the change-detection snapshot,
/// the editor state exposed to plugins) speaks the same
/// units as the rest of the `_ed-*` surface.
pub(super) fn run_buffer_change_hooks(
    t: &dyn Transport,
    host: &Arc<ReplHost>,
    line: &str,
    pos: usize,
) {
    let pos = byte_to_char(line, pos);
    let old = {
        let mut rt = lock(&host.runtime);
        if line == rt.hooks.previous.text && pos == rt.hooks.previous.cursor {
            return;
        }
        let old = std::mem::replace(&mut rt.hooks.previous.text, line.to_string());
        rt.hooks.previous.cursor = pos;
        old
    };
    let payload = BufferChange { old };
    let mut ghost: Option<String> = None;
    let mut spans: Vec<HighlightSpan> = Vec::new();
    for hook in host.plugins().on(BufferChange::EVENT) {
        let hr = run_braked(t, host, hook, BUFFER_CHANGE, payload.clone(), line, pos);
        if let Some(ctx) = hr.ctx {
            ghost = ctx.outputs.ghost_text.or(ghost);
            spans.extend(ctx.outputs.highlight_spans);
        }
    }

    // With no handler left this clears the last line's ghost and highlights.
    let mut rt = lock(&host.runtime);
    rt.hooks.ghost = ghost;
    rt.hooks.highlights = spans;
}

/// The plugins' `complete` hooks, in load order, over the word at byte `pos`:
/// the first non-empty list of candidates claims it, replacing from the
/// word's start.
pub(super) fn run_complete_hooks(
    t: &dyn Transport,
    host: &Arc<ReplHost>,
    line: &str,
    pos: usize,
) -> Option<(usize, Vec<Candidate>)> {
    let mut hooks = host.plugins().on(CommandAt::EVENT).peekable();
    hooks.peek()?;
    let pos = byte_to_char(line, pos);
    let at = parse_at(line, pos)?;
    let start = char_to_byte(line, at.offset);
    hooks.find_map(|hook| {
        match run_braked(t, host, hook, COMPLETE, at.clone(), line, pos).outcome {
            Outcome::Settled(found) if !found.is_empty() => Some((start, found)),
            _ => None,
        }
    })
}

// ── Plugin lifecycle helpers ─────────────────────────────────────────────

/// Reset the per-read editor state before a read begins.
pub(super) fn reset_editor_hooks(runtime: &Mutex<PluginRuntime>, keymap: Keymap) {
    let mut rt = lock(runtime);
    rt.hooks.keymap = keymap;
    rt.hooks.previous = EditBuffer::default();
    rt.hooks.ghost = None;
    rt.hooks.highlights.clear();
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::protocol::keys::parse_key_notation;
    use crate::protocol::plugin::KeySpec;
    use crate::repl::above::testing::heard;
    use crate::repl::keybinding::dispatch_keybinding;
    use crate::testkit::{booted, dressed};
    use ral_core::Value;
    use ral_core::data::datum::UnsignedInt;
    use ral_core::shell::runtime::Guard;

    /// What `run` prints above the prompt, as the editor would be given it.
    fn printed(host: &ReplHost, run: impl FnOnce()) -> Vec<String> {
        const END: &str = "end";
        let heard = heard(&host.above);
        host.above.reading(|| {
            run();
            host.above.print(END.into());
            std::iter::repeat_with(|| heard.recv_timeout(Duration::from_secs(10)).unwrap())
                .take_while(|text| text != END)
                .collect()
        })
    }

    fn candidate(replacement: &str, display: &str) -> Candidate {
        Candidate {
            replacement: replacement.into(),
            display: display.into(),
        }
    }

    /// The first plugin in list order whose `complete` hook offers anything
    /// claims the word: the hook sees the command at the cursor, and its
    /// candidates replace from the word's start.
    #[test]
    fn a_complete_hook_claims_the_word_or_passes_it_on() {
        let (t, host, sink) = dressed(&[
            (
                "p",
                HookEvent::Complete,
                "{ |at| if $[!{nth 0 $at[words]} == git] { \
                 record $at[current] $at[offset] $at[prefix] $at[end] ...$at[words]; \
                 return [[replacement: 'main', display: 'main (current)']] } else { return [] } }",
            ),
            (
                "q",
                HookEvent::Complete,
                "{ |at| cd /; map { |w| return [replacement: $w, display: $w] } $at[words] }",
            ),
        ]);
        let before = t.cwd().unwrap();
        let said = printed(&host, || {
            assert_eq!(
                run_complete_hooks(&t, &host, "git checkout ma", 15),
                Some((13, vec![candidate("main", "main (current)")]))
            );
            let (int, string) = (Value::int, |s: &str| Value::string(s));
            assert_eq!(
                *sink.lock().unwrap(),
                [
                    int(2),
                    int(13),
                    string("ma"),
                    int(15),
                    string("git"),
                    string("checkout"),
                    string("ma"),
                ]
            );
            assert_eq!(
                run_complete_hooks(&t, &host, "cd x", 4),
                Some((3, vec![candidate("cd", "cd"), candidate("x", "x")]))
            );
            assert_eq!(t.cwd().unwrap(), before, "the hook runs aside");
            // A lexical fault anywhere in the buffer leaves no command to see.
            assert_eq!(run_complete_hooks(&t, &host, r#"cd x "bad\q**"#, 4), None);
        });
        assert!(said.is_empty(), "passing is silent: {said:?}");
    }

    /// A `complete` hook that always fails is disabled on its third Tab, with
    /// one notice, and is not run on the fourth.
    #[test]
    fn a_failing_complete_hook_trips_the_breaker_on_the_third_tab() {
        let (t, host, _) = dressed(&[("p", HookEvent::Complete, "{ |_at| fail 'boom' }")]);
        let seen = printed(&host, || {
            for _ in 0..4 {
                assert_eq!(run_complete_hooks(&t, &host, "git ", 4), None);
            }
        });
        assert_eq!(seen.len(), 4, "three faults, then the notice: {seen:?}");
        assert!(
            seen[3].contains("hook 'complete' disabled for this session"),
            "{seen:?}"
        );
    }

    /// Plugins with one binding each, `(plugin, key, guard)`, an empty guard
    /// being none.
    fn bound(entries: &[(&str, &str, &str)]) -> Plugins {
        let hook = |(at, &(plugin, key, guard)): (u64, &(&str, &str, &str))| PluginHook {
            plugin: plugin.into(),
            at: UnsignedInt(at),
            on: Trigger::Key(KeySpec {
                key: key.into(),
                guard: match guard {
                    "" => Guard::Always,
                    pattern => Guard::When(pattern.into()),
                },
            }),
        };
        Plugins::new((0..).zip(entries).map(hook).collect())
    }

    /// The first binding of the whole sequence whose guard allows the text left
    /// of the cursor; failing any, the editor's own action.
    #[test]
    fn a_key_goes_to_the_first_binding_whose_guard_allows() {
        let plugins = bound(&[
            ("a", "tab", "^git "),
            ("b", "tab", r"\*\*$"),
            ("c", "ctrl-x ctrl-t", ""),
        ]);
        for (key, line, pos, claimant) in [
            ("tab", "git **", 6, Some("a")),
            ("tab", "cd **", 5, Some("b")),
            ("tab", "cd **x", 5, Some("b")),
            ("tab", "ls ", 3, None),
            ("tab", "cd **", 100, None),
            ("ctrl-x ctrl-t", "", 0, Some("c")),
            ("ctrl-x", "", 0, None),
            ("ctrl-x ctrl-t ctrl-f", "", 0, None),
        ] {
            let found = plugins.claimant(&parse_key_notation(key).unwrap(), line, pos);
            assert_eq!(
                found.map(|(at, _)| &*plugins.at(at).plugin),
                claimant,
                "{key} {line:?}"
            );
        }
        let keys = ["tab", "ctrl-x ctrl-t"].map(|key| parse_key_notation(key).unwrap());
        assert_eq!(plugins.bound_keys(), keys);
    }

    /// An unguarded binding kills what comes after it on its own sequence, and
    /// whatever extends that sequence, listed before it or after.
    #[test]
    fn dead_bindings_are_those_an_unguarded_one_always_forestalls() {
        for (entries, dead) in [
            (
                &[
                    ("a", "ctrl-t", ""),
                    ("b", "ctrl-t", "x"),
                    ("c", "tab", "y"),
                    ("d", "tab", "z"),
                ][..],
                &[("b", "a")][..],
            ),
            (
                &[
                    ("a", "ctrl-x ctrl-f ctrl-t", ""),
                    ("b", "ctrl-x ctrl-f", ""),
                    ("c", "ctrl-x ctrl-f ctrl-u", "y"),
                ],
                &[("a", "b"), ("c", "b")],
            ),
            (
                &[
                    ("a", "ctrl-x ctrl-f", "x"),
                    ("b", "ctrl-x ctrl-f ctrl-t", ""),
                ],
                &[],
            ),
        ] {
            let warnings = bound(entries).shadowed();
            assert_eq!(warnings.len(), dead.len(), "{warnings:?}");
            for (warning, (dead, by)) in warnings.iter().zip(dead) {
                assert!(
                    warning.contains(&format!("of plugin '{dead}' will never fire"))
                        && warning.ends_with(&format!("plugin '{by}' claims it first")),
                    "{warning}"
                );
            }
        }
    }

    /// Two failures, overruns or faults, and then a success leave a hook on;
    /// three in a row turn it off.
    #[test]
    fn three_failures_in_a_row_turn_a_hook_off() {
        const HOOK: &str = "`complete { |at| let what = !{nth 0 $at[words]}; \
            if $[$what == fault] { fail 'boom' } elsif $[$what == overrun] { spin 0 } \
            else { return [[replacement: ok, display: ok]] } }";
        let plugins = format!("[[name: p, adds: [{HOOK}]]]");
        let rc = format!(
            "let spin = {{ |n| spin $[$n + 1] }}\n{}",
            ral_core::test_helper::rc_source(&[("plugins", &plugins)])
        );
        for (runs, on) in [
            (&["fault", "fault", "ok", "fault", "fault"][..], true),
            (&["fault", "overrun", "fault"], false),
        ] {
            let (t, host, _) = booted(&rc);
            let said = printed(&host, || {
                for word in runs {
                    run_complete_hooks(&t, &host, &format!("{word} "), word.len() + 1);
                }
            });
            let overran = said
                .iter()
                .filter(|line| line.contains("timed out"))
                .count();
            let overruns = runs.iter().filter(|&&word| word == "overrun").count();
            assert_eq!(overran, overruns, "{said:?}");
            let left = host.plugins().on(CommandAt::EVENT).count();
            assert_eq!(left == 1, on, "{runs:?}");
        }
    }

    /// One plugin listed twice, at two keys, is two hooks: each key runs its
    /// own handler.
    #[test]
    fn a_plugin_listed_twice_on_two_keys_binds_both() {
        let rc = ral_core::test_helper::rc_source(&[("plugins", "[!{$p ctrl-t}, !{$p alt-c}]")]);
        let (t, host, sink) = booted(&format!(
            "let p = {{ |k| return [name: p, adds: \
             [`key [key: $k, guard: `always, handler: {{ |_| record $k }}]]] }}\n{rc}"
        ));
        for key in ["ctrl-t", "alt-c"] {
            let chords = parse_key_notation(key).unwrap();
            let (hook, binding) = host.plugins().claimant(&chords, "", 0).expect("bound");
            let pending = PendingKeybinding {
                hook,
                key: binding.key.clone(),
                cursor_byte: 0,
                mode: "insert",
            };
            dispatch_keybinding(&pending, "", &t, &host, Keymap::Emacs);
        }
        assert_eq!(
            *sink.lock().unwrap(),
            [Value::string("ctrl-t"), Value::string("alt-c")]
        );
    }
}
