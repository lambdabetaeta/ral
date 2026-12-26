//! Rustyline-backed frontend with completion, plugin keys, ghost text,
//! highlights, and history.  The real editor for interactive sessions
//! on TTYs that support raw mode and ANSI.

mod keys;
#[cfg(unix)]
mod wake;

use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::io::terminal::{self, TerminalState};
use ral_core::io::without_terminator;
use ral_core::outln;
use ral_core::shell::runtime::{HookName, InputMode, KeyPress, Keymap, Line, Next};
use ral_core::sync::LockExt as _;
use rustyline::Editor;
use rustyline::config::{BellStyle, Builder, ColorMode, CompletionType, Configurer as _, EditMode};
use rustyline::error::ReadlineError;
use rustyline::history::MemHistory;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::super::complete::{RalHelper, painted};
use super::super::cursor::{erase_drawn, partial_line_marker};
use super::super::host::ReplHost;
use super::super::prompt::PromptText;
use super::{Frontend, Read, failed};
use crate::protocol::EDITOR_HOOK;
use keys::{Key, Pressed};

pub(in crate::repl) struct RustylineFrontend {
    rl: Editor<RalHelper, MemHistory>,
    engine: Arc<dyn Transport>,
    host: Arc<ReplHost>,
    keymap: Keymap,
    /// The key that ended the read in flight, if one did.
    pressed: Arc<Mutex<Option<Pressed>>>,
    /// What the keys pressed so far have asked for, soonest first.
    queue: VecDeque<Next>,
    #[cfg(unix)]
    wake: wake::Wake,
}

impl RustylineFrontend {
    pub(in crate::repl) fn new(
        engine: Arc<dyn Transport>,
        host: Arc<ReplHost>,
        terminal: TerminalState,
        keymap: Keymap,
        bell: BellStyle,
    ) -> Result<Self, ReadlineError> {
        let config = Builder::new()
            .edit_mode(match keymap {
                Keymap::Vi => EditMode::Vi,
                Keymap::Emacs => EditMode::Emacs,
            })
            .bell_style(bell)
            .completion_type(CompletionType::List)
            // The highlighter keeps hidden characters off the screen, colour or none.
            .color_mode(ColorMode::Forced)
            .max_history_size(usize::MAX)
            .expect("a history of any size")
            .build();

        let history = MemHistory::with_config(&config);
        let mut rl: Editor<RalHelper, MemHistory> = Editor::with_history(config, history)?;
        // Unix's printer requires the TTY path whose reader handles SIGINT.
        #[cfg(unix)]
        host.above.attach(rl.create_external_printer()?);
        #[cfg(windows)]
        if let Ok(printer) = rl.create_external_printer() {
            host.above.attach(printer);
        }
        // Plugins install at boot, before any frontend exists, so their keys
        // bind once.
        let pressed = Arc::default();
        keys::bind(&mut rl, &host, &pressed);
        rl.set_helper(Some(RalHelper::new(
            engine.clone(),
            host.clone(),
            terminal,
            keymap,
        )));
        for entry in host.history.lock_ignore_poison().entries() {
            rl.add_history_entry(entry)?;
        }

        Ok(Self {
            rl,
            engine,
            host,
            keymap,
            pressed,
            queue: VecDeque::new(),
            #[cfg(unix)]
            wake: wake::Wake::new(),
        })
    }

    /// Print what the queue says before anything else.
    fn say(&mut self) {
        while let Some(Next::Say(text)) = self.queue.front() {
            outln!("{text}");
            self.queue.pop_front();
        }
    }

    /// Edit `line`, then act on the key that ended the read, if one did.
    fn edit(&mut self, prompt: &PromptText, line: &Line) -> Read {
        if let Some(helper) = self.rl.helper_mut() {
            helper.forget();
        }
        let config = self.rl.config_mut().clone();
        let shown = (prompt.raw(), prompt.shown());
        let begun = terminal::UNENDED
            .lock_ignore_poison()
            .as_mut()
            .map(std::mem::take);
        let left = line.left.clone() + &begun.unwrap_or_default();
        let initial = (left.as_str(), line.right.as_str());
        let read = || self.rl.readline_with_initial(&shown, initial);
        #[cfg(unix)]
        let read = || self.wake.reading(read);
        self.host.above.reading(read, |read| {
            let pressed = self.pressed.lock_ignore_poison().take();
            let text = match read {
                Ok(text) => text,
                Err(ReadlineError::Eof) => return Read::End(0),
                // A signal that cuts a second key short comes as a `Signal`.
                Err(ReadlineError::Interrupted | ReadlineError::Signal(_)) => {
                    drop_runs(&mut self.queue);
                    *terminal::UNENDED.lock_ignore_poison() = Some(String::new());
                    return Read::Again;
                }
                Err(ReadlineError::Io(e)) => return failed(&e),
                #[cfg(unix)]
                Err(ReadlineError::Errno(e)) => return failed(&e.into()),
                Err(e) => return failed(&std::io::Error::other(e)),
            };
            // A key submits via `AcceptLine`, so `text` is what stands drawn.
            let Some(Pressed { line, key }) = pressed else {
                return Read::Line(text);
            };
            let next = match key {
                Key::ExternalEditor => {
                    // Before the editor runs, which may print.
                    erase_drawn(prompt.raw(), &text, &config);
                    vec![Next::Edit(edit_outside(&*self.engine, &self.host, line))]
                }
                Key::Plugin { hook, mode } => {
                    let next =
                        dispatch_key(&*self.engine, &self.host, hook, mode, self.keymap, &line);
                    // After the handler, whose TUI stands under the line.
                    erase_drawn(prompt.raw(), &text, &config);
                    let next = next.unwrap_or_else(|fault| {
                        // A Ctrl-C, perhaps.
                        drop_runs(&mut self.queue);
                        self.host.above.print(fault + "\n");
                        Vec::new()
                    });
                    kept(next, line)
                }
            };
            for next in next.into_iter().rev() {
                self.queue.push_front(next);
            }
            Read::Again
        })
    }
}

/// After a Ctrl-C: what was to be edited or said stays.
fn drop_runs(queue: &mut VecDeque<Next>) {
    queue.retain(|next| !matches!(next, Next::Run(_)));
}

/// The handler of the key at `hook`, on `line`.
fn dispatch_key(
    t: &dyn Transport,
    host: &ReplHost,
    hook: usize,
    mode: InputMode,
    keymap: Keymap,
    line: &Line,
) -> Result<Vec<Next>, String> {
    let hook = host.plugins().at(hook);
    let press = KeyPress {
        line: line.clone(),
        key: hook.key().expect("a key claimed it").key.clone(),
        mode,
        keymap,
    };
    host.fire(t, hook, press, None)
}

/// What a key asked for; a list that asks for no line gives `line` back.
fn kept(mut next: Vec<Next>, line: Line) -> Vec<Next> {
    if !next
        .iter()
        .any(|next| matches!(next, Next::Run(_) | Next::Edit(_)))
    {
        next.push(Next::Edit(line));
    }
    next
}

/// `line` as the external editor leaves it; as it was, if that fails.
fn edit_outside(t: &dyn Transport, host: &ReplHost, line: Line) -> Line {
    let hook = HookName::session(EDITOR_HOOK);
    let args = vec![FOValue::String {
        value: format!("{}{}", line.left, line.right),
    }];
    let reason = match host.run_hook(t, &hook, args) {
        Ok(FOValue::String { mut value }) => {
            // The newline an editor ends its file with.
            value.truncate(without_terminator(value.as_bytes()).len());
            return Line {
                left: value,
                right: String::new(),
            };
        }
        Ok(_) => "the editor hook did not return text".into(),
        Err(why) => why,
    };
    terminal::cmd_error("external editor", &reason);
    line
}

impl Frontend for RustylineFrontend {
    fn read(&mut self, prompt: &PromptText, interrupted: bool) -> Read {
        if interrupted {
            drop_runs(&mut self.queue);
        }
        partial_line_marker();
        self.say();
        let read = match self.queue.pop_front() {
            Some(Next::Run(line)) => {
                // What runs is what stands on the screen.
                outln!("{}{}", prompt.shown(), painted(&line, []));
                Read::Line(line)
            }
            next => {
                // What is said behind an edit stands above the line it opens.
                self.say();
                let line = match next {
                    Some(Next::Edit(line)) => line,
                    _ => Line::default(),
                };
                self.edit(prompt, &line)
            }
        };
        if let Read::Line(line) = &read {
            let _ = self.rl.add_history_entry(line.trim());
        }
        read
    }
}
