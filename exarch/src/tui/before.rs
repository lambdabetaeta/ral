//! The window before a run: it has no agent, and its first message begins one.

use super::app::CommandCtx;
use super::paste_burst::PasteBurst;
use super::tui_loop::{Exit, Tui, deliver, open, ui_loop};
use super::{App, Screen};
use crate::provider::{Choice, Pick, Tuning};
use crate::record::AgentId;
use crate::window::Window;
use ral_core::process::{RootCause, Scope, SessionScope};
use std::panic::resume_unwind;
use std::thread;

pub(super) const NO_RUN: &str = "no exarchate yet: your first message founds one";

/// What the first message finds.
pub(crate) struct Before {
    /// Or why there is none, where that is news.
    pub(super) choice: Result<Choice, Option<String>>,
    pub(super) tuning: Tuning,
    /// What was said while there was no model.
    waiting: Vec<String>,
    /// The box as it was when words were given back to it: words still, though they begin with `/`.
    given: String,
    /// Stops the run that is being begun.
    pub(super) starting: Option<SessionScope>,
}

impl Before {
    pub(crate) fn new(choice: Result<Choice, Option<String>>, tuning: Tuning) -> Self {
        Self {
            choice,
            tuning,
            waiting: Vec::new(),
            given: String::new(),
            starting: None,
        }
    }

    pub(super) fn gave(&self, text: &str) -> bool {
        self.given == text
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

impl App {
    /// Take `pick` for the first message, which is back in the box if it waited.
    pub(super) fn choose(&mut self, pick: Pick) {
        let waited = self.of_before(|before| {
            before.choice = Ok(pick.choice);
            before.tuning = pick.tuning;
            std::mem::take(&mut before.waiting)
        });
        self.give_back(waited);
    }

    fn give_back(&mut self, words: Vec<String>) {
        self.prompt_state.restore_stopped_prompts(words);
        let given = self.prompt_state.prompt_text();
        self.of_before(|before| before.given = given);
    }

    fn of_before<R>(&mut self, f: impl FnOnce(&mut Before) -> R) -> R {
        f(self.before.as_mut().expect("no run has begun"))
    }

    fn tell(&mut self, why: Option<String>) {
        if let Some(why) = why {
            self.push_error(AgentId::new(0), &why);
        }
    }
}

/// Hold `screen` until `start` has begun a run with the first message, which is `words` if there
/// are any; `reaching` says what it waits for, where that takes a while. `None` if he left.
///
/// # Errors
/// The terminal fails.
pub(crate) fn before<T: Send>(
    screen: Screen,
    window: Window,
    (ctx, vi): (&CommandCtx<'_>, bool),
    before: Before,
    mut words: Option<String>,
    reaching: Option<&str>,
    start: impl Fn(&Choice, &Tuning, String, &Scope) -> Result<T, String> + Sync,
) -> Result<Option<(Screen, T)>, String> {
    let root = AgentId::new(0);
    let (mut app, inbox) = open(window, false, root, vi);
    app.tell(before.missing());
    app.before = Some(before);
    let mut tui = Tui {
        guard: screen.guard,
        app,
    };
    let mut paste = PasteBurst::default();
    let ended = loop {
        let text = match words.take() {
            Some(words) => words,
            None => match ui_loop(&mut tui, &mut paste, &inbox, ctx, &|| false) {
                Err(Exit::Begin(text)) => text,
                ended => break ended,
            },
        };
        let (choice, tuning) = tui.app.of_before(|b| (b.choice.clone(), b.tuning.clone()));
        let Ok(choice) = choice else {
            tui.app.of_before(|before| before.waiting.push(text));
            let missing = tui.app.of_before(|before| before.missing());
            tui.app.tell(missing);
            continue;
        };
        if let Some(reaching) = reaching {
            tui.app.push_note(root, reaching);
        }
        let stop = SessionScope::default();
        tui.app
            .of_before(|before| before.starting = Some(stop.clone()));
        let (ended, begun) = thread::scope(|scope| {
            let starting = scope.spawn(|| start(&choice, &tuning, text.clone(), &stop));
            let over = || starting.is_finished();
            let ended = ui_loop(&mut tui, &mut paste, &inbox, ctx, &over);
            if ended.is_err() {
                stop.cancel(RootCause::Cancelled);
            }
            let begun = starting.join();
            (ended, begun.unwrap_or_else(|panic| resume_unwind(panic)))
        });
        tui.app.of_before(|before| before.starting = None);
        let why = match begun {
            Ok(run) => {
                let _ = deliver(&mut tui, paste.finish(), ctx);
                let typed = tui.app.prompt_state.prompt_text();
                let guard = tui.guard;
                return Ok(Some((Screen { guard, typed }, run)));
            }
            Err(_) if stop.is_cancelled() => "stopped".into(),
            Err(why) => why,
        };
        if choice.account.is_available() {
            tui.app.tell(Some(why));
            tui.app.give_back(vec![text]);
        } else {
            tui.app.of_before(|before| {
                before.choice = Err(Some(why));
                before.waiting.push(text);
            });
            let missing = tui.app.of_before(|before| before.missing());
            tui.app.tell(missing);
        }
        if ended.is_err() {
            break ended;
        }
    };
    // What was typed last may still wait to be told from a paste.
    let _ = deliver(&mut tui, paste.finish(), ctx);
    drop(tui.guard);
    if let Err(e) = tui.app.prompt_state.keep_draft() {
        ral_core::errln!("{e}");
    }
    match ended {
        Err(Exit::Io(e)) => Err(e.to_string()),
        Ok(()) | Err(Exit::Begin(_) | Exit::Quit | Exit::Detach) => Ok(None),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
