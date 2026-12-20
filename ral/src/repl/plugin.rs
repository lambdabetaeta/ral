//! Plugin runtime: the host-side state threaded between the REPL loop,
//! rustyline callbacks, and plugin hook dispatches.
//!
//! The `Arc<Mutex<PluginRuntime>>` lives across rustyline's `Hinter` and
//! `Highlighter` (which require `Send + Sync`) and the REPL's own
//! keybinding dispatch.  It holds the canonical plugin list (`plugins`) and
//! the key `router` directly, and partitions the rest into three named
//! substructs so each call site reaches for only the slice it owns:
//!
//! - [`EditorHooks`] — prev-buffer change-detection state, the most recent
//!   hook outputs (ghost text, highlights), the keymap, and the history
//!   snapshot.  Touched by Hinter/Highlighter callbacks.
//! - [`Keybindings`] — pending keybinding flagged by rustyline's event
//!   handler and the buffer stack populated by `_ed-push`.
//! - [`DeferredDiagnostics`] — plugin error/warning messages buffered
//!   during readline for later flushing past line-erase escapes.
//!
//! One invariant is load-bearing: the lock is never held across a dispatch,
//! since the host answers the dispatch's enquiries from this very state.

pub(super) mod editor;
pub(super) mod router;

pub(super) use self::router::KeyRouter;

use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::errln;
use ral_core::error::Error;
use ral_core::io::ansi::{self, BOLD_YELLOW, RESET};
use ral_core::io::terminal;
use ral_core::shell::runtime::{BufferChange, Candidate, CommandAt, HookEvent, HookPayload};
use ral_core::sync::LockExt as _;
use std::collections::HashMap;
use std::time::Duration;

use self::editor::{EditorState, HighlightSpan, PluginContext};
use super::completion::parse_at;
use super::frontend::EditBuffer;
use super::host::{HookResult, Outcome, ReplHost};
use crate::protocol::failure::PluginFailure;
use crate::protocol::manifest::{KeySpec, Manifest, keybinding_refusal, refusal};
use crate::protocol::rc::Keymap;
use ral_core::text::{byte_to_char, char_to_byte};
use std::sync::{Arc, Mutex, MutexGuard};

// ── Lock helper ─────────────────────────────────────────────────────────

pub(crate) fn lock(m: &Arc<Mutex<PluginRuntime>>) -> MutexGuard<'_, PluginRuntime> {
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
    /// History snapshot for `_ed-history`, most recent first.
    pub(super) history: Arc<[String]>,
}

/// Keybinding-side state.  `pending` is the keybinding rustyline flagged
/// inside its event handler; the REPL drains it after readline returns.
/// `buffers` is the stack populated by `_ed-push`.
#[derive(Default)]
pub(super) struct Keybindings {
    pub(super) pending: Option<PendingKeybinding>,
    pub(super) buffers: Vec<EditBuffer>,
}

/// Plugin diagnostics buffered during a readline session so the REPL can
/// flush them past the `\x1b[A\r\x1b[K` line-erase that follows
/// `Cmd::AcceptLine` — printing them immediately would land on a line
/// that the escape clobbers.
#[derive(Default)]
pub(super) struct DeferredDiagnostics {
    pub(super) messages: Vec<String>,
}

/// Aggregated plugin runtime.  Wrapped in `Arc<Mutex<>>` because
/// rustyline requires `ConditionalEventHandler: Send + Sync`; the
/// substructs themselves are owned by value here.
///
/// `plugins` is the canonical list, told by the plugin installer; `router`
/// holds their keybindings, appended by [`Self::admit`].
#[derive(Default)]
pub(crate) struct PluginRuntime {
    pub(crate) plugins: Vec<LoadedPlugin>,
    pub(super) router: KeyRouter,
    pub(super) hooks: EditorHooks,
    pub(super) keybindings: Keybindings,
    pub(super) diagnostics: DeferredDiagnostics,
}

/// A loaded plugin, as the host keeps it.  Hooks fire from the editor loop;
/// its keybindings live in the router and bind once, when the line editor is
/// built.  `state_cell` is the plugin's persistent state, read and updated via
/// `_ed-state`.
///
/// Plugins run with host authority — the manifest cannot narrow it.  A
/// `capabilities:` key is rejected statically rather than accepted and
/// ignored, so a plugin author cannot mistake the declaration for
/// confinement; to confine a plugin invocation, wrap it in `grant { ... }`.
#[derive(Debug, Clone)]
pub(crate) struct LoadedPlugin {
    pub(crate) name: String,
    /// The hook events this plugin registered.  The handler values
    /// themselves live only in the engine's hook table.
    pub(crate) hooks: Vec<HookEvent>,
    pub(crate) state_cell: Option<FOValue>,
    /// Circuit-breaker state of this plugin's braked hooks, by event.
    pub(crate) health: HashMap<HookEvent, HookHealth>,
}

// ── Deferred diagnostics ────────────────────────────────────────────────

/// Buffer an already-rendered plugin diagnostic for the REPL loop to flush
/// after readline returns.
pub(super) fn defer_plugin_message(runtime: &Arc<Mutex<PluginRuntime>>, message: String) {
    lock(runtime).diagnostics.messages.push(message);
}

/// Drain and write any buffered plugin diagnostics to stderr.
///
/// Called by the editor at points where the terminal is in a stable
/// state (after any line-erase escape, before the next prompt) so each
/// message lands on its own durable line above the prompt.
pub(crate) fn flush_pending_messages(runtime: &Arc<Mutex<PluginRuntime>>) {
    let msgs: Vec<String> = std::mem::take(&mut lock(runtime).diagnostics.messages);
    for m in msgs {
        errln!("{m}");
    }
}

/// Drain one entry from the plugin buffer stack (`_ed-push`).  Both editor
/// backends pop a pushed buffer when the session hands them no pending one,
/// so the pop lives here rather than being duplicated per frontend.
pub(super) fn pop_buffer_stack(runtime: &Arc<Mutex<PluginRuntime>>) -> Option<EditBuffer> {
    lock(runtime).keybindings.buffers.pop()
}

/// Format the circuit-breaker's disable notice: `plugin '<name>': hook
/// '<kind>' disabled for this session (<reason>)`.  Returned as a string (no
/// trailing newline) so the readline loop can defer it past line-erase
/// escapes alongside the other plugin diagnostics.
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

/// A keybinding flagged by rustyline: the router entry that claimed the key,
/// by its plugin's name and its index within that plugin's keybindings, and
/// the notation it is bound under.
pub(super) struct PendingKeybinding {
    pub(super) plugin: String,
    pub(super) binding_idx: usize,
    pub(super) key: String,
    /// Cursor position as a byte offset into the line at the moment the key fired.
    pub(super) cursor_byte: usize,
    /// The editor's input mode at the press: `insert`, `command` or `replace`.
    pub(super) mode: &'static str,
}

// ── Circuit breaker ─────────────────────────────────────────────────────

/// Per-session health of one plugin hook, the circuit-breaker's state.
///
/// A braked hook fires on every keystroke (`buffer-change`) or every Tab
/// (`complete`), so a slow or always-faulting one must not run unbraked.
/// Consecutive faults accumulate; a fault run that reaches [`FAULT_LIMIT`], or
/// any run that overruns its budget ([`BUFFER_CHANGE`], [`COMPLETE`]), trips
/// the breaker — the hook is skipped for the rest of the session. A run that
/// ends otherwise resets the fault count.
#[derive(Debug, Clone, Default)]
pub(crate) struct HookHealth {
    consecutive_faults: u32,
    disabled: bool,
}

impl HookHealth {
    pub(super) fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Fold one hook outcome into the health state, returning `true` exactly on
    /// the call that trips the breaker (so the caller emits the single disable
    /// diagnostic once). A wall trips immediately; otherwise faults accumulate
    /// to [`FAULT_LIMIT`] and any other ending, a stop included, clears the count.
    pub(super) fn record_outcome<T>(&mut self, outcome: &Outcome<T>) -> bool {
        if self.disabled {
            return false;
        }
        self.consecutive_faults = match outcome {
            Outcome::Faulted(_) => self.consecutive_faults + 1,
            _ => 0,
        };
        self.disabled =
            matches!(outcome, Outcome::Walled(_)) || self.consecutive_faults >= FAULT_LIMIT;
        self.disabled
    }
}

/// Foreground wall for a single buffer-change hook run: a hook that runs this
/// long on one keystroke has overrun its keystroke budget and trips the
/// breaker. The wall is cooperative — the machine polls cancellation at
/// every step, so any handler doing ordinary work (iteration, command
/// spawns, recursion) is preempted at the next step.
const BUFFER_CHANGE: Duration = Duration::from_millis(100);

/// The same wall, longer, for a `complete` hook, which runs on a Tab press and
/// may consult the disk or a command.
const COMPLETE: Duration = Duration::from_millis(500);

/// Consecutive faults that trip the breaker.
const FAULT_LIMIT: u32 = 3;

/// Run `name`'s hook for `payload`'s event within `budget`, against the buffer
/// `line`, the cursor at char `pos`: the plugin's state cell goes in and back
/// out, a fault is deferred, and the outcome is folded into the breaker, which
/// defers its one disable notice.
fn run_braked<P: HookPayload>(
    t: &dyn Transport,
    host: &Arc<ReplHost>,
    name: &str,
    budget: Duration,
    payload: P,
    line: &str,
    pos: usize,
) -> HookResult<P::Result> {
    let (state_cell, history, keymap) = {
        let rt = lock(&host.runtime);
        (
            rt.state_cell(name),
            rt.hooks.history.clone(),
            rt.hooks.keymap,
        )
    };
    let ctx = PluginContext {
        editor_state: EditorState::new(line.to_owned(), pos, keymap),
        history,
        state_cell,
        ..PluginContext::default()
    };
    let mut hr = host.run_plugin_hook(t, name, payload, Some(budget), Some(ctx));
    let mut rt = lock(&host.runtime);
    if let Some(ctx) = &mut hr.ctx {
        rt.write_back_state_cell(name, ctx.state_cell.take());
    }
    if let Outcome::Faulted(fault) | Outcome::Walled(fault) | Outcome::Stopped(fault) = &hr.outcome
    {
        rt.diagnostics.messages.push(fault.clone());
    }
    if let Some(p) = rt.plugins.iter_mut().find(|p| p.name == name)
        && p.health
            .entry(P::EVENT)
            .or_default()
            .record_outcome(&hr.outcome)
    {
        let why = if matches!(hr.outcome, Outcome::Walled(_)) {
            format!("overran its {}ms budget", budget.as_millis())
        } else {
            format!("failed {FAULT_LIMIT} times in a row")
        };
        let msg = format_plugin_disabled(name, P::EVENT.into(), &why);
        rt.diagnostics.messages.push(msg);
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
    let (old, handlers) = {
        let mut rt = lock(&host.runtime);
        if line == rt.hooks.previous.text && pos == rt.hooks.previous.cursor {
            return;
        }
        let old = std::mem::replace(&mut rt.hooks.previous.text, line.to_string());
        rt.hooks.previous.cursor = pos;
        (old, rt.with_hook(BufferChange::EVENT))
    };
    let payload = BufferChange { old };
    let mut ghost: Option<String> = None;
    let mut spans: Vec<HighlightSpan> = Vec::new();
    for name in handlers {
        let hr = run_braked(t, host, &name, BUFFER_CHANGE, payload.clone(), line, pos);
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
    let handlers = lock(&host.runtime).with_hook(CommandAt::EVENT);
    if handlers.is_empty() {
        return None;
    }
    let pos = byte_to_char(line, pos);
    let at = parse_at(line, pos)?;
    let start = char_to_byte(line, at.offset);
    handlers.into_iter().find_map(|name| {
        match run_braked(t, host, &name, COMPLETE, at.clone(), line, pos).outcome {
            Outcome::Settled(found) if !found.is_empty() => Some((start, found)),
            _ => None,
        }
    })
}

// ── Plugin lifecycle helpers ─────────────────────────────────────────────

/// Reset the per-read editor state before a read begins.
pub(super) fn reset_editor_hooks(runtime: &Arc<Mutex<PluginRuntime>>, keymap: Keymap) {
    let mut rt = lock(runtime);
    rt.hooks.keymap = keymap;
    rt.hooks.previous = EditBuffer::default();
    rt.hooks.ghost = None;
    rt.hooks.highlights.clear();
}

impl PluginRuntime {
    /// The plugins registering `event` whose breaker for it has not tripped,
    /// by name.
    pub(super) fn with_hook(&self, event: HookEvent) -> Vec<String> {
        self.plugins
            .iter()
            .filter(|p| {
                p.hooks.contains(&event)
                    && !p.health.get(&event).is_some_and(HookHealth::is_disabled)
            })
            .map(|p| p.name.clone())
            .collect()
    }

    /// Fetch a plugin's persistent state cell by name.
    pub(super) fn state_cell(&self, name: &str) -> Option<FOValue> {
        self.plugins
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.state_cell.clone())
    }

    /// Save a handler's state cell back into the named plugin's record.
    pub(super) fn write_back_state_cell(&mut self, name: &str, state_cell: Option<FOValue>) {
        if let Some(p) = self.plugins.iter_mut().find(|p| p.name == name) {
            p.state_cell = state_cell;
        }
    }

    /// Re-validate and admit a startup manifest reported by the engine: its
    /// keybindings go into the router, the rest into the plugin list.
    pub(crate) fn admit(&mut self, manifest: Manifest) -> Result<(), Error> {
        if self.plugins.iter().any(|p| p.name == manifest.name) {
            return Err(refusal(PluginFailure::AlreadyLoaded(manifest.name)));
        }
        let Manifest {
            name,
            hooks,
            keybindings,
        } = manifest;
        let bindings = keybindings
            .iter()
            .map(KeySpec::bind)
            .collect::<Result<Vec<_>, _>>()
            .map_err(keybinding_refusal)?;
        self.plugins.push(LoadedPlugin {
            name: name.clone(),
            hooks,
            state_cell: None,
            health: HashMap::new(),
        });
        self.router.admit(&name, bindings);
        // Shadow lint: this load may kill its own bindings or, with an unguarded
        // prefix, an earlier plugin's sequence, so report a dead entry when
        // either it or its blocker is this plugin's.
        for (dead, blocker) in self.router.dead_entries() {
            if dead.plugin == name || blocker.plugin == name {
                errln!(
                    "{}",
                    format_plugin_warning(
                        &name,
                        &format!(
                            "keybinding '{}' of plugin '{}' will never fire: an unguarded '{}' \
                             binding of plugin '{}' claims it first",
                            dead.binding.key, dead.plugin, blocker.binding.key, blocker.plugin
                        ),
                    )
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::testkit::{booted, dressed, listing};
    use ral_core::Value;

    /// A `complete` hook claims the word: it sees the command at the cursor,
    /// and its candidates replace from the word's start, each shown by its
    /// display.
    #[test]
    fn a_complete_hook_claims_the_word() {
        let (t, host, sink) = dressed(&[(
            "p",
            HookEvent::Complete,
            "{ |at| record $at[current] $at[offset] $at[prefix] $at[end] ...$at[words]; return [\
             [replacement: 'main', display: 'main (current)'], \
             [replacement: 'feature', display: 'feature']] }",
        )]);
        let claim = run_complete_hooks(&t, &host, "git checkout ma", 15);
        assert_eq!(
            claim,
            Some((
                13,
                vec![
                    Candidate {
                        replacement: "main".into(),
                        display: "main (current)".into(),
                    },
                    Candidate {
                        replacement: "feature".into(),
                        display: "feature".into(),
                    },
                ]
            ))
        );
        assert_eq!(
            *sink.lock().unwrap(),
            vec![
                Value::int(2),
                Value::int(13),
                Value::string("ma"),
                Value::int(15),
                Value::string("git"),
                Value::string("checkout"),
                Value::string("ma"),
            ]
        );
    }

    #[test]
    fn a_full_buffer_lexical_fault_skips_the_complete_hook() {
        let (t, host, sink) = dressed(&[(
            "p",
            HookEvent::Complete,
            "{ |_at| record invoked; return [[replacement: x, display: x]] }",
        )]);
        let line = r#"ls ma "bad\q**"#;
        assert_eq!(run_complete_hooks(&t, &host, line, 5), None);
        assert!(sink.lock().unwrap().is_empty());
        assert!(run_complete_hooks(&t, &host, "ls ma", 5).is_some());
    }

    /// Each event fixes its hook's result, so two plugins' `complete` hooks
    /// share a list, and each claims, in list order, where the first passes.
    #[test]
    fn two_plugins_complete_hooks_claim_in_list_order() {
        let dir = tempfile::tempdir().unwrap();
        let module = |name: &str, hook: &str| {
            let path = dir.path().join(format!("{name}.ral"));
            let manifest = format!(
                "[name: {name}, handlers: [:], hooks: [`complete {hook}], keybindings: []]"
            );
            std::fs::write(&path, format!("let plugin = {{ |_| {manifest} }}")).unwrap();
            path
        };
        let branches = module(
            "branches",
            "{ |at| if $[!{nth 0 $at[words]} == git] { return [[replacement: main, \
             display: 'main (branch)']] } else { return [] } }",
        );
        let words = module(
            "words",
            "{ |at| map { |w| return [replacement: $w, display: $w] } $at[words] }",
        );
        let (t, host, _) = booted(&listing(&[(&branches, "[:]"), (&words, "[:]")]));
        let installed = lock(&host.runtime)
            .plugins
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>();
        assert_eq!(installed, ["branches", "words"]);
        let candidate = |word: &str, display: &str| Candidate {
            replacement: word.into(),
            display: display.into(),
        };
        assert_eq!(
            run_complete_hooks(&t, &host, "git ", 4),
            Some((4, vec![candidate("main", "main (branch)")]))
        );
        assert_eq!(
            run_complete_hooks(&t, &host, "cd x", 4),
            Some((3, vec![candidate("cd", "cd"), candidate("x", "x")]))
        );
    }

    /// An empty list claims nothing, silently: the engine answers.
    #[test]
    fn an_empty_complete_return_passes_silently() {
        let (t, host, _) = dressed(&[("p", HookEvent::Complete, "{ |_at| return [] }")]);
        assert_eq!(run_complete_hooks(&t, &host, "git ", 4), None);
        assert_eq!(
            lock(&host.runtime).diagnostics.messages,
            Vec::<String>::new()
        );
    }

    /// A `complete` hook that always fails is disabled on its third Tab, with
    /// one notice, and is not run on the fourth.
    #[test]
    fn a_failing_complete_hook_trips_the_breaker_on_the_third_tab() {
        let (t, host, _) = dressed(&[("p", HookEvent::Complete, "{ |_at| fail 'boom' }")]);
        for _ in 0..3 {
            assert_eq!(run_complete_hooks(&t, &host, "git ", 4), None);
        }
        let seen = lock(&host.runtime).diagnostics.messages.clone();
        assert_eq!(seen.len(), 4, "three faults, then the notice: {seen:?}");
        assert!(
            seen[3].contains("hook 'complete' disabled for this session"),
            "{}",
            seen[3]
        );
        assert_eq!(run_complete_hooks(&t, &host, "git ", 4), None);
        assert_eq!(lock(&host.runtime).diagnostics.messages, seen);
    }
}
