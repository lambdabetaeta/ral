//! The window before a run: it has no agent, and its first message begins one.

use super::app::{CommandCtx, Overlay};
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

/// How a window before its run was left.
pub(crate) enum Went<T, K> {
    /// With what the first message began.
    Begun(Screen, T),
    /// For one that was there.
    Taken(K),
    Left,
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
        let before = self.before();
        before.choice = Ok(pick.choice);
        before.tuning = pick.tuning;
        let waited = std::mem::take(&mut before.waiting);
        self.give_back(waited);
    }

    fn give_back(&mut self, words: Vec<String>) {
        self.prompt_state.restore_stopped_prompts(words);
        self.before().given = self.prompt_state.prompt_text();
    }

    /// Have `text` wait for a model.
    fn wait(&mut self, text: String) {
        self.before().waiting.push(text);
        let missing = self.before().missing();
        self.tell(missing);
    }

    fn before(&mut self) -> &mut Before {
        self.before.as_mut().expect("no run has begun")
    }

    fn tell(&mut self, why: Option<String>) {
        if let Some(why) = why {
            self.push_error(AgentId::new(0), &why);
        }
    }
}

/// Hold `screen` until `start` has begun a run with the first message, which is `words` if there
/// are any, or `take` has another by its name; `reaching` says what the start waits for, where
/// that takes a while.
///
/// # Errors
/// The terminal fails.
pub(crate) fn before<T: Send, K>(
    screen: Screen,
    window: Window,
    (ctx, vi): (&CommandCtx<'_>, bool),
    before: Before,
    mut words: Option<String>,
    (reaching, start): (
        Option<&str>,
        impl Fn(&Choice, &Tuning, String, &Scope) -> Result<T, String> + Sync,
    ),
    take: impl Fn(&str) -> Result<K, String>,
) -> Result<Went<T, K>, String> {
    let root = AgentId::new(0);
    let (mut app, inbox) = open(window, false, root, vi);
    app.tell(before.missing());
    app.before = Some(before);
    let mut tui = Tui {
        guard: screen.guard,
        app,
    };
    let mut paste = PasteBurst::default();
    let went = loop {
        let text = match words.take() {
            Some(words) => words,
            None => match ui_loop(&mut tui, &mut paste, &inbox, ctx, &|| false) {
                Err(Exit::Begin(text)) => text,
                Err(Exit::Take(name)) => match take(&name) {
                    Ok(another) => break Ok(Went::Taken(another)),
                    Err(why) => {
                        if let Some(Overlay::Runs(menu)) = &mut tui.app.overlay {
                            menu.refuse(&why);
                        }
                        continue;
                    }
                },
                ended => break left(ended),
            },
        };
        let (choice, tuning) = (
            tui.app.before().choice.clone(),
            tui.app.before().tuning.clone(),
        );
        let Ok(choice) = choice else {
            tui.app.wait(text);
            continue;
        };
        if let Some(reaching) = reaching {
            tui.app.push_note(root, reaching);
        }
        let (stop, _signals) = crate::signals::stop();
        tui.app.before().starting = Some(stop.clone());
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
        tui.app.before().starting = None;
        let why = match begun {
            Ok(run) => {
                let _ = deliver(&mut tui, paste.finish(), ctx);
                let typed = tui.app.prompt_state.prompt_text();
                let guard = tui.guard;
                return Ok(Went::Begun(Screen { guard, typed }, run));
            }
            Err(_) if stop.is_cancelled() => "stopped".into(),
            Err(why) => why,
        };
        if choice.account.is_available() {
            tui.app.tell(Some(why));
            tui.app.give_back(vec![text]);
        } else {
            tui.app.before().choice = Err(Some(why));
            tui.app.wait(text);
        }
        if ended.is_err() {
            break left(ended);
        }
    };
    // What was typed last may still wait to be told from a paste.
    let _ = deliver(&mut tui, paste.finish(), ctx);
    let waited = std::mem::take(&mut tui.app.before().waiting);
    tui.app.give_back(waited);
    drop(tui.guard);
    if let Err(e) = tui.app.prompt_state.keep_draft() {
        ral_core::errln!("{e}");
    }
    went
}

fn left<T, K>(ended: Result<(), Exit>) -> Result<Went<T, K>, String> {
    match ended {
        Err(Exit::Io(e)) => Err(e.to_string()),
        _ => Ok(Went::Left),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
