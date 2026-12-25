//! The window before a run: it has no agent, and its first message begins one.

use super::App;
use super::app::CommandCtx;
use super::paste_burst::PasteBurst;
use super::terminal::TerminalGuard;
use super::tui_loop::{Exit, Tui, deliver, last_frame, open, ui_loop};
use crate::provider::{Choice, Pick, Provider, Tuning};
use crate::record::AgentId;
use crate::window::Window;
use std::sync::Arc;

pub(super) const NO_SESSION: &str = "no session yet: your first message begins one";

/// What the first message finds.
pub(crate) struct Draft {
    /// Or why there is none, where that is news.
    choice: Result<Choice, Option<String>>,
    tuning: Tuning,
    /// What was said while there was no model.
    waiting: Vec<String>,
}

/// How a window before its run was left.
pub(crate) enum Drafted<T> {
    /// With the first message, the model that it goes to, and what its agent runs on.
    Said(TerminalGuard, String, Arc<Provider>, T),
    Left,
}

impl Draft {
    pub(crate) fn new(
        choice: Result<Choice, Option<String>>,
        tuning: Tuning,
        said: Option<String>,
    ) -> Self {
        Self {
            choice,
            tuning,
            waiting: Vec::from_iter(said),
        }
    }

    pub(super) fn choice(&self) -> Option<&Choice> {
        self.choice.as_ref().ok()
    }

    pub(super) fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    /// Take `pick`, and give back what waited for one.
    pub(super) fn choose(&mut self, pick: Pick) -> Vec<String> {
        self.choice = Ok(pick.choice);
        self.tuning = pick.tuning;
        std::mem::take(&mut self.waiting)
    }

    /// What to say of a model that is not there.
    fn missing(&self) -> Option<String> {
        let why = self.choice.as_ref().err()?;
        if self.waiting.is_empty() {
            return why.clone();
        }
        let why = why.as_deref().unwrap_or("No model is chosen");
        Some(format!(
            "{why}, so your message waits: /model picks one, /login signs in to a plan, \
             /providers takes a key."
        ))
    }
}

/// Hold `screen` until the first message has a model from `build` and what `reach` gets; `reaching`
/// says what for, where that takes a while.
///
/// # Errors
/// The terminal fails.
pub(crate) fn draft<T>(
    screen: TerminalGuard,
    window: Window,
    (ctx, vi): (&CommandCtx<'_>, bool),
    draft: Draft,
    build: impl Fn(&Choice, &Tuning) -> Result<Arc<Provider>, String>,
    (reaching, reach): (Option<String>, impl Fn() -> Result<T, String>),
) -> Result<Drafted<T>, String> {
    let (mut app, inbox) = open(window, false, AgentId::new(0), vi);
    tell(&mut app, draft.missing());
    app.draft = Some(draft);
    let mut tui = Tui { guard: screen, app };
    let mut paste = PasteBurst::default();
    let left = loop {
        let text = match ui_loop(&mut tui, &mut paste, &inbox, ctx) {
            Err(Exit::Begin(text)) => text,
            Ok(()) | Err(Exit::Quit | Exit::Detach) => break Ok(Drafted::Left),
            Err(Exit::Io(e)) => break Err(e.to_string()),
        };
        let draft = tui.app.draft.as_mut().expect("no run has begun");
        let built = (draft.choice.as_ref().map_err(Clone::clone))
            .and_then(|choice| build(choice, &draft.tuning).map_err(Some));
        let provider = match built {
            Ok(provider) => provider,
            Err(why) => {
                draft.choice = Err(why);
                draft.waiting.push(text);
                let missing = draft.missing();
                tell(&mut tui.app, missing);
                continue;
            }
        };
        if let Some(reaching) = &reaching {
            tui.app.push_note(AgentId::new(0), reaching);
            last_frame(&mut tui).map_err(|e| e.to_string())?;
        }
        match reach() {
            Ok(reached) => return Ok(Drafted::Said(tui.guard, text, provider, reached)),
            Err(why) => {
                tell(&mut tui.app, Some(why));
                tui.app.prompt_state.restore_stopped_prompts(vec![text]);
            }
        }
    };
    // What was typed last may still wait to be told from a paste.
    let _ = deliver(&mut tui, paste.finish(), ctx);
    drop(tui.guard);
    if let Err(e) = tui.app.prompt_state.keep_draft() {
        ral_core::errln!("{e}");
    }
    left
}

fn tell(app: &mut App, why: Option<String>) {
    if let Some(why) = why {
        app.push_error(AgentId::new(0), &why);
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
