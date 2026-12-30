//! Rustyline adapter over the shared completion engine, plus the
//! syntax-highlighting and ghost-text hooks.
//!
//! [`RalHelper`] implements rustyline's `Completer`, `Hinter`, and
//! `Highlighter`.  Completion itself is the frontend-neutral
//! [`super::completion`] engine, unless a plugin's `complete` hook claims the
//! word first; this type hands rustyline the one text to insert, or lists the
//! winning [`Candidate`]s above the prompt.
//! Highlighting and ghost text come from plugin buffer-change hooks, which it
//! dispatches through the engine it holds.
//!
//! `Completer` alone may walk `PATH`: `Hinter` and `Highlighter` run on every
//! keystroke.

use ral_core::carrier::Transport;
use ral_core::io::ansi;
use ral_core::process::{ScopeNode, until_a_signal};
use ral_core::shell::runtime::{BufferChange, Candidate, Keymap, Line, Mark, Paint};
use ral_core::syntax::is_hidden;
use ral_core::syntax::lexer::lex_open;
use rustyline::completion::{Completer, longest_common_prefix};
use rustyline::highlight::{CmdKind, Highlighter};
use rustyline::hint::Hinter;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{Context, Helper};
use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::Arc;

use super::above_prompt::listed;
use super::completion::{self, PathScan};
use super::cursor;
use super::highlight_style::escape;
use super::host::ReplHost;
use super::plugin::{candidates, marks};

// ── RalHelper ────────────────────────────────────────────────────────────

/// What rustyline calls back into while it reads.
pub(super) struct RalHelper {
    scan: PathScan,
    engine: Arc<dyn Transport>,
    host: Arc<ReplHost>,
    terminal: ral_core::io::terminal::TerminalState,
    keymap: Keymap,
    drawn: RefCell<HookMarks>,
    /// Made at each Enter and hook key: what the line entered then runs within.
    pub(super) entered: RefCell<ScopeNode>,
}

/// The last line the `buffer-change` hooks saw, and what they drew on it.
#[derive(Default)]
struct HookMarks {
    line: Line,
    marks: Vec<Mark>,
}

/// `line` split at the byte `pos`.
pub(super) fn split_at(line: &str, pos: usize) -> Line {
    let (left, right) = line.split_at(pos);
    Line {
        left: left.into(),
        right: right.into(),
    }
}

impl RalHelper {
    pub(super) fn new(
        engine: Arc<dyn Transport>,
        host: Arc<ReplHost>,
        terminal: ral_core::io::terminal::TerminalState,
        keymap: Keymap,
    ) -> Self {
        Self {
            scan: PathScan::default(),
            engine,
            host,
            terminal,
            keymap,
            drawn: RefCell::default(),
            entered: RefCell::new(until_a_signal()),
        }
    }

    /// Have the `buffer-change` hooks draw on `line`, the cursor at byte `pos`,
    /// if they haven't.  Both callbacks ask: a cursor that moves alone takes no
    /// hint.
    fn draw(&self, line: &str, pos: usize) {
        let line = split_at(line, pos);
        // Not borrowed across the dispatch.
        let old = {
            let drawn = self.drawn.borrow();
            (drawn.line != line).then(|| drawn.line.clone())
        };
        if let Some(old) = old {
            let change = BufferChange {
                line: line.clone(),
                old,
                keymap: self.keymap,
            };
            let marks = marks(&*self.engine, &self.host, &change);
            *self.drawn.borrow_mut() = HookMarks { line, marks };
        }
    }

    /// Before a read: the hooks see its first line anew, and no scope is the
    /// last read's.
    pub(super) fn forget(&mut self) {
        *self.drawn.get_mut() = HookMarks::default();
        *self.entered.get_mut() = until_a_signal();
    }
}

/// rustyline hears of one completion at most, and so asks and lists nothing:
/// while it does either it hears no signal, and past 65,535 entries it panics.
impl Completer for RalHelper {
    type Candidate = String;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        let at = split_at(line, pos);
        let (start, found) = candidates(&*self.engine, &self.host, &at, self.keymap)
            .unwrap_or_else(|| completion::complete(line, pos, &*self.engine, &self.scan));
        let (shown, texts): (Vec<_>, Vec<_>) = found
            .into_iter()
            .map(
                |Candidate {
                     display,
                     replacement,
                 }| (display, replacement),
            )
            .unzip();
        let common = longest_common_prefix(&texts).unwrap_or_default();
        // A cut spelling may be no atom yet: `#`, or half an escape.
        let atom = lex_open(common).is_some_and(|(tokens, _)| tokens.len() > 1);
        if texts.len() == 1 || (atom && common.len() > pos - start) {
            return Ok((start, vec![common.to_owned()]));
        }
        if !shown.is_empty() {
            let screen = cursor::size().unwrap_or((80, 24));
            let _ = self
                .host
                .above
                .print(&until_a_signal(), listed(&shown, screen));
        }
        Ok((start, Vec::new()))
    }
}

// ── Hinter / Highlighter / Validator / Helper ────────────────────────────

impl Hinter for RalHelper {
    /// The ghost text, which right-arrow inserts at the end of the line.
    type Hint = String;

    fn hint(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> Option<String> {
        self.draw(line, pos);
        self.drawn
            .borrow()
            .marks
            .iter()
            .rev()
            .find_map(|mark| match mark {
                Mark::Ghost(text) if !text.is_empty() => Some(text.clone()),
                _ => None,
            })
    }
}

/// `line` as the terminal is sent it: painted, a later paint over an earlier,
/// without its hidden characters.  rustyline still measures those, so the
/// cursor may be off.
pub(super) fn painted<'p>(line: &str, paints: impl IntoIterator<Item = &'p Paint>) -> String {
    let len = line.chars().count();
    let clamp = |n: i64| usize::try_from(n.max(0)).map_or(len, |n| n.min(len));
    let mut escapes: Vec<&str> = vec![""; len];
    for paint in paints {
        let (start, end) = (clamp(paint.start), clamp(paint.end));
        escapes[start.min(end)..start.max(end)].fill(escape(paint.style));
    }
    let mut out = String::with_capacity(line.len());
    let mut current = "";
    for (c, escape) in line.chars().zip(escapes).filter(|&(c, _)| !is_hidden(c)) {
        if escape != current {
            if !current.is_empty() {
                out.push_str(ansi::RESET);
            }
            out.push_str(escape);
            current = escape;
        }
        out.push(c);
    }
    if !current.is_empty() {
        out.push_str(ansi::RESET);
    }
    out
}

impl Highlighter for RalHelper {
    fn highlight<'l>(&self, line: &'l str, pos: usize) -> Cow<'l, str> {
        self.draw(line, pos);
        let drawn = self.drawn.borrow();
        let ansi_ok = self.terminal.ui_ansi_ok();
        let paints: Vec<&Paint> = drawn
            .marks
            .iter()
            .filter_map(|mark| match mark {
                Mark::Paint(paint) if ansi_ok => Some(paint),
                Mark::Paint(_) | Mark::Ghost(_) => None,
            })
            .collect();
        if paints.is_empty() && !line.contains(is_hidden) {
            return Cow::Borrowed(line);
        }
        Cow::Owned(painted(line, paints))
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        let shown = painted(hint, []);
        Cow::Owned(if self.terminal.ui_ansi_ok() {
            format!("{}{shown}{}", ansi::DIM, ansi::RESET)
        } else {
            shown
        })
    }

    /// Every key redraws the line: rustyline otherwise writes a typed
    /// character as it is, and plugin paints may have moved.
    fn highlight_char(&self, _line: &str, _pos: usize, _kind: CmdKind) -> bool {
        true
    }
}

/// An incomplete buffer gets a newline in place of a submit.
impl Validator for RalHelper {
    fn validate(&self, ctx: &mut ValidationContext) -> rustyline::Result<ValidationResult> {
        // The terminal is still raw, so no key's Ctrl-C comes before the read ends.
        *self.entered.borrow_mut() = until_a_signal();
        Ok(if super::frontend::continues(ctx.input()) {
            ValidationResult::Incomplete
        } else {
            ValidationResult::Valid(None)
        })
    }
}
impl Helper for RalHelper {}
