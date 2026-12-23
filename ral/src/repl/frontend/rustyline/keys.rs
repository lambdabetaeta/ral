//! The rustyline frontend's key bindings: where the [`KeyChord`] vocabulary
//! and the plugin runtime's mutex meet rustyline's own event and key types.
//!
//! Everything in the plugin runtime (the hook primitive, the circuit breaker,
//! the buffer-change driver) is frontend-neutral. Precedence and dispatch stay
//! decided once, in the router; this module does only the translation.

use std::sync::{Arc, Mutex};

use ral_core::sync::LockExt as _;
use rustyline::history::MemHistory;
use rustyline::{
    Cmd, ConditionalEventHandler, Editor, Event, EventContext, EventHandler, InputMode, KeyCode,
    KeyEvent, Modifiers, Movement, RepeatCount,
};

use crate::protocol::keys::{FRONTEND_KEYS, FrontendKeyAction, KeyChord, KeyName};
use crate::repl::complete::RalHelper;
use crate::repl::plugin::{PendingKeybinding, PluginRuntime, lock};

/// Ctrl-D: EOF on an empty line; delete-char otherwise.
/// Overrides rustyline's Vi-mode default of submitting the line, matching
/// the bash/zsh convention in every edit mode.
struct CtrlDHandler;

impl ConditionalEventHandler for CtrlDHandler {
    fn handle(
        &self,
        _evt: &Event,
        n: RepeatCount,
        positive: bool,
        ctx: &EventContext,
    ) -> Option<Cmd> {
        if ctx.line().is_empty() {
            Some(Cmd::EndOfFile)
        } else {
            Some(Cmd::Kill(if positive {
                Movement::ForwardChar(n)
            } else {
                Movement::BackwardChar(n)
            }))
        }
    }
}

/// A key that ends the read, for [`super::RustylineFrontend`] to answer.
pub(super) enum Pressed {
    Plugin(PendingKeybinding),
    /// `cursor` in bytes.
    ExternalEditor {
        cursor: usize,
    },
}

struct ExternalEditorKey(Arc<Mutex<Option<Pressed>>>);

impl ConditionalEventHandler for ExternalEditorKey {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext) -> Option<Cmd> {
        *self.0.lock_ignore_poison() = Some(Pressed::ExternalEditor { cursor: ctx.pos() });
        Some(Cmd::AcceptLine)
    }
}

/// The one rustyline handler per distinct bound sequence.  It consults the
/// router, so several entries on one sequence resolve in table order; `None`,
/// when no entry claims the key, runs rustyline's own action for it.
/// Resolution is pure — the evaluator never runs here; a claimed
/// binding is stashed as pending and dispatched after readline returns.
struct RouterKeyHandler {
    runtime: Arc<Mutex<PluginRuntime>>,
    chords: Vec<KeyChord>,
    pressed: Arc<Mutex<Option<Pressed>>>,
}

impl ConditionalEventHandler for RouterKeyHandler {
    fn handle(
        &self,
        _evt: &Event,
        _n: RepeatCount,
        _positive: bool,
        ctx: &EventContext,
    ) -> Option<Cmd> {
        let rt = lock(&self.runtime);
        let entry = rt.router.resolve(&self.chords, ctx.line(), ctx.pos())?;
        let pending = PendingKeybinding {
            plugin: entry.plugin.clone(),
            binding_idx: entry.binding_idx,
            key: entry.binding.key.clone(),
            cursor_byte: ctx.pos(),
            mode: match ctx.input_mode() {
                InputMode::Insert => "insert",
                InputMode::Command => "command",
                InputMode::Replace => "replace",
            },
        };
        drop(rt);
        *self.pressed.lock_ignore_poison() = Some(Pressed::Plugin(pending));
        Some(Cmd::AcceptLine)
    }
}

/// The rustyline event for a chord sequence, as both the plugins' keys and the
/// frontend's own keys bind it.
fn key_seq(chords: &[KeyChord]) -> Event {
    Event::KeySeq(chords.iter().copied().map(chord_to_key_event).collect())
}

/// Adapt a [`KeyChord`] to the `KeyEvent` rustyline binds against.
fn chord_to_key_event(chord: KeyChord) -> KeyEvent {
    let code = match chord.name {
        KeyName::Char(c) => KeyCode::Char(c),
        KeyName::Tab => KeyCode::Tab,
        KeyName::Enter => KeyCode::Enter,
        KeyName::Escape => KeyCode::Esc,
        KeyName::Up => KeyCode::Up,
        KeyName::Down => KeyCode::Down,
        KeyName::Left => KeyCode::Left,
        KeyName::Right => KeyCode::Right,
        KeyName::Home => KeyCode::Home,
        KeyName::End => KeyCode::End,
        KeyName::Delete => KeyCode::Delete,
        KeyName::Backspace => KeyCode::Backspace,
        KeyName::F(n) => KeyCode::F(n),
    };
    let mods = [
        (chord.ctrl, Modifiers::CTRL),
        (chord.alt, Modifiers::ALT),
        (chord.shift, Modifiers::SHIFT),
    ]
    .into_iter()
    .filter_map(|(on, m)| on.then_some(m))
    .collect();
    KeyEvent(code, mods)
}

/// Bind Ctrl-D, the plugins' keys and then the frontend's own.
///
/// rustyline owns its binding table but the router owns precedence, so a
/// sequence that plugins bind has one [`RouterKeyHandler`].
pub(super) fn bind(
    rl: &mut Editor<RalHelper, MemHistory>,
    runtime: &Arc<Mutex<PluginRuntime>>,
    pressed: &Arc<Mutex<Option<Pressed>>>,
) {
    rl.bind_sequence(KeyEvent::ctrl('d'), conditional(CtrlDHandler));
    let bound = lock(runtime).router.bound_keys();
    for chords in bound {
        rl.bind_sequence(
            key_seq(&chords),
            conditional(RouterKeyHandler {
                runtime: runtime.clone(),
                chords,
                pressed: pressed.clone(),
            }),
        );
    }
    for (chords, action) in FRONTEND_KEYS {
        let handler = match action {
            FrontendKeyAction::Newline => EventHandler::Simple(Cmd::Newline),
            FrontendKeyAction::ExternalEditor => conditional(ExternalEditorKey(pressed.clone())),
        };
        rl.bind_sequence(key_seq(chords), handler);
    }
}

fn conditional(handler: impl ConditionalEventHandler + 'static) -> EventHandler {
    EventHandler::Conditional(Box::new(handler))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::protocol::keys::FRONTEND_KEYS;

    #[test]
    fn frontend_keys_reach_rustyline_as_the_events_it_reads() {
        let bound: Vec<Vec<KeyEvent>> = FRONTEND_KEYS
            .iter()
            .map(|(chords, _)| {
                (chords.iter())
                    .map(|&c| KeyEvent::normalize(chord_to_key_event(c)))
                    .collect()
            })
            .collect();
        let expected = [
            vec![KeyEvent::ctrl('j')],
            vec![KeyEvent(KeyCode::Enter, Modifiers::SHIFT)],
            vec![KeyEvent(KeyCode::Enter, Modifiers::ALT)],
            vec![KeyEvent::ctrl('g')],
            vec![KeyEvent::ctrl('x'), KeyEvent::ctrl('e')],
        ]
        .map(|keys| keys.into_iter().map(KeyEvent::normalize).collect());
        assert_eq!(bound, expected as [Vec<_>; 5]);
    }
}
