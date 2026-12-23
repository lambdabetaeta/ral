//! Rustyline adapter over the shared completion engine, plus the
//! syntax-highlighting and ghost-text hooks.
//!
//! [`RalHelper`] implements rustyline's `Completer`, `Hinter`, and
//! `Highlighter`.  Completion itself is the frontend-neutral
//! [`super::completion`] engine, unless a plugin's `complete` hook claims the
//! word first; this type only holds the [`SourceCache`] the engine ranks
//! against, and either hands rustyline the one text to insert or lists the
//! winning [`Candidate`]s above the prompt.
//! Highlighting and ghost text come from plugin buffer-change hooks, which it
//! dispatches through the engine it holds and records in
//! [`super::plugin::PluginRuntime`].
//!
//! Of the traits this helper implements, only `Completer` reads the cache, and
//! that is load-bearing: the cache enumerates `PATH` on first use, while
//! `Hinter` and `Highlighter` run on every keystroke.  A future hint or
//! highlight rule wanting a command list must not reach for `sources()`, or it
//! puts a disk walk between a keypress and the character appearing.

use ral_core::carrier::Transport;
use ral_core::io::ansi;
use ral_core::shell::runtime::Candidate;
use ral_core::syntax::is_hidden;
use ral_core::syntax::parser::needs_continuation;
use rustyline::completion::{Completer, longest_common_prefix};
use rustyline::highlight::{CmdKind, Highlighter};
use rustyline::hint::Hinter;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{Context, Helper};
use std::borrow::Cow;
use std::sync::Arc;

use super::above::listed;
use super::completion::{self, SourceCache};
use super::cursor;
use super::host::ReplHost;
use super::plugin::editor::HighlightSpan;
use super::plugin::{lock, run_buffer_change_hooks, run_complete_hooks};

// ── RalHelper ────────────────────────────────────────────────────────────

/// rustyline calls back into this outside any `read` argument list, so it
/// holds its own handle on the engine.
pub(super) struct RalHelper {
    /// The command/variable names and cwd the completion engine ranks
    /// against, kept across prompts and aged by [`RalHelper::refresh`].
    sources: SourceCache,
    engine: Arc<dyn Transport>,
    host: Arc<ReplHost>,
    terminal: ral_core::io::terminal::TerminalState,
}

impl RalHelper {
    /// Starts with a cold cache, so constructing the line editor reads no
    /// directories; the first Tab pays for what it needs.
    pub(super) fn new(
        engine: Arc<dyn Transport>,
        host: Arc<ReplHost>,
        terminal: ral_core::io::terminal::TerminalState,
    ) -> Self {
        Self {
            sources: SourceCache::new(),
            engine,
            host,
            terminal,
        }
    }

    /// Refresh completion state from the engine.  Called once per prompt so
    /// new `let` bindings, `within [shell: PATH=…]` overrides, and
    /// `cd`-tracked cwd changes appear immediately — and cheaply enough that
    /// the prompt is not held up by it.
    pub(super) fn refresh(&mut self) {
        self.sources.refresh(&*self.engine);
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
        let (start, candidates) = run_complete_hooks(&*self.engine, &self.host, line, pos)
            .unwrap_or_else(|| {
                completion::complete(line, pos, &self.sources.sources(&*self.engine))
            });
        let (shown, texts): (Vec<_>, Vec<_>) = candidates
            .into_iter()
            .map(
                |Candidate {
                     display,
                     replacement,
                 }| (display, replacement),
            )
            .unzip();
        let common = longest_common_prefix(&texts).unwrap_or_default();
        if texts.len() == 1 || common.len() > pos - start {
            return Ok((start, vec![common.to_owned()]));
        }
        if !shown.is_empty() {
            let screen = cursor::size().unwrap_or((80, 24));
            self.host.above.print(listed(&shown, screen));
        }
        Ok((start, Vec::new()))
    }
}

// ── Hinter / Highlighter / Validator / Helper ────────────────────────────

/// Ghost-text hint returned by `Hinter`.
///
/// Wraps the suggestion suffix so that `completion()` returns the text,
/// enabling rustyline to insert it on right-arrow at end-of-line.
pub(super) struct GhostHint(String);

impl rustyline::hint::Hint for GhostHint {
    fn display(&self) -> &str {
        &self.0
    }
    fn completion(&self) -> Option<&str> {
        Some(&self.0)
    }
}

impl Hinter for RalHelper {
    type Hint = GhostHint;

    fn hint(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> Option<GhostHint> {
        run_buffer_change_hooks(&*self.engine, &self.host, line, pos);
        lock(&self.host.runtime).hooks.ghost.clone().map(GhostHint)
    }
}

/// `line` as the terminal is sent it: painted by `spans`, a later over an
/// earlier, without its hidden characters.  rustyline still measures those, so
/// the cursor may be off.
pub(super) fn painted(line: &str, spans: &[HighlightSpan]) -> String {
    let len = line.chars().count();
    let mut escapes: Vec<&str> = vec![""; len];
    for span in spans {
        escapes[span.span.clamp_to(len).range()].fill(span.ansi);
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
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        let rt = lock(&self.host.runtime);
        let spans: &[_] = if self.terminal.ui_ansi_ok() {
            &rt.hooks.highlights
        } else {
            &[]
        };
        if spans.is_empty() && !line.contains(is_hidden) {
            return Cow::Borrowed(line);
        }
        Cow::Owned(painted(line, spans))
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        let shown = painted(hint, &[]);
        Cow::Owned(if self.terminal.ui_ansi_ok() {
            format!("{}{shown}{}", ansi::DIM, ansi::RESET)
        } else {
            shown
        })
    }

    /// Every key redraws the line: rustyline otherwise writes a typed
    /// character as it is, and plugin spans may have moved.
    fn highlight_char(&self, _line: &str, _pos: usize, _kind: CmdKind) -> bool {
        true
    }
}

/// An incomplete buffer gets a newline in place of a submit.
impl Validator for RalHelper {
    fn validate(&self, ctx: &mut ValidationContext) -> rustyline::Result<ValidationResult> {
        Ok(if needs_continuation(ctx.input()) {
            ValidationResult::Incomplete
        } else {
            ValidationResult::Valid(None)
        })
    }
}
impl Helper for RalHelper {}
