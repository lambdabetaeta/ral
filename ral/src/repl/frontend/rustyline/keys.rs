//! The rustyline frontend's key bindings: the [`KeyChord`] vocabulary in
//! rustyline's own event and key types.  Precedence is decided in the plugins'
//! table.

use std::sync::{Arc, Mutex};

use ral_core::shell::runtime::{InputMode, Line};
use ral_core::sync::LockExt as _;
use rustyline::history::MemHistory;
use rustyline::{
    Cmd, ConditionalEventHandler, Editor, Event, EventContext, EventHandler, KeyCode, KeyEvent,
    Modifiers, Movement, RepeatCount,
};

use crate::protocol::keys::{FRONTEND_KEYS, FrontendKeyAction, KeyChord, KeyName};
use crate::repl::complete::{RalHelper, split_at};
use crate::repl::host::ReplHost;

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

/// A key that ended the read, for [`super::RustylineFrontend`] to answer, and
/// the line split at the cursor where it was pressed.
pub(super) struct Pressed {
    pub(super) line: Line,
    pub(super) key: Key,
}

pub(super) enum Key {
    ExternalEditor,
    /// The hook at place `hook` in the plugins' table, and the editor's input
    /// mode.
    Plugin {
        hook: usize,
        mode: InputMode,
    },
}

fn press(pressed: &Mutex<Option<Pressed>>, key: Key, ctx: &EventContext) -> Cmd {
    let line = split_at(ctx.line(), ctx.pos());
    *pressed.lock_ignore_poison() = Some(Pressed { line, key });
    Cmd::AcceptLine
}

struct ExternalEditorKey(Arc<Mutex<Option<Pressed>>>);

impl ConditionalEventHandler for ExternalEditorKey {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext) -> Option<Cmd> {
        Some(press(&self.0, Key::ExternalEditor, ctx))
    }
}

/// The one rustyline handler of a bound sequence.  The plugins' table decides
/// who claims the key, and `None` runs rustyline's own action.  A claimed key
/// ends the read, and its handler runs after: the evaluator never runs here.
struct PluginKeyHandler {
    host: Arc<ReplHost>,
    chords: Vec<KeyChord>,
    pressed: Arc<Mutex<Option<Pressed>>>,
}

impl ConditionalEventHandler for PluginKeyHandler {
    fn handle(
        &self,
        _evt: &Event,
        _n: RepeatCount,
        _positive: bool,
        ctx: &EventContext,
    ) -> Option<Cmd> {
        let left = &ctx.line()[..ctx.pos()];
        let hook = self.host.plugins().claimant(&self.chords, left)?;
        let mode = match ctx.input_mode() {
            rustyline::InputMode::Insert => InputMode::Insert,
            rustyline::InputMode::Command => InputMode::Command,
            rustyline::InputMode::Replace => InputMode::Replace,
        };
        Some(press(&self.pressed, Key::Plugin { hook, mode }, ctx))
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
/// rustyline owns its binding table but the plugins' table owns precedence, so a
/// sequence that plugins bind has one [`PluginKeyHandler`].
pub(super) fn bind(
    rl: &mut Editor<RalHelper, MemHistory>,
    host: &Arc<ReplHost>,
    pressed: &Arc<Mutex<Option<Pressed>>>,
) {
    rl.bind_sequence(KeyEvent::ctrl('d'), conditional(CtrlDHandler));
    for chords in host.plugins().bound_keys() {
        rl.bind_sequence(
            key_seq(chords),
            conditional(PluginKeyHandler {
                host: host.clone(),
                chords: chords.to_vec(),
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
