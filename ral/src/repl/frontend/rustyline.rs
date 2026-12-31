//! Rustyline-backed frontend with completion, plugin keys, ghost text,
//! highlights, and history.  The real editor for interactive sessions
//! on TTYs that support raw mode and ANSI.

mod keys;

use ral_core::carrier::Transport;
use ral_core::data::FOValue;
use ral_core::io::terminal::{self, TerminalState};
use ral_core::io::without_terminator;
use ral_core::outln;
#[cfg(unix)]
use ral_core::process::Ambient;
use ral_core::process::{Scope, ScopeNode, until_a_signal};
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
#[cfg(unix)]
use super::super::session::in_its_first_group;
#[cfg(unix)]
use super::wake::Wake;
use super::{Frontend, ReadOutcome, entered, failed};
use crate::protocol::EDITOR_HOOK;
use keys::{Key, Pressed};

pub(in crate::repl) struct RustylineFrontend {
    rl: Editor<RalHelper, MemHistory>,
    engine: Arc<dyn Transport>,
    host: Arc<ReplHost>,
    keymap: Keymap,
    /// The key that ended the read in flight, if one did.
    pressed: Arc<Mutex<Option<Pressed>>>,
    /// Pending actions in execution order.
    queue: VecDeque<Next>,
    #[cfg(unix)]
    wake: Wake,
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
        host.above.attach(rl.create_external_printer()?)?;
        #[cfg(windows)]
        if let Ok(printer) = rl.create_external_printer() {
            host.above.attach(printer)?;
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
            // A SIGINT ends rustyline's read by itself; a root cause does not.
            wake: Wake::new(|a| matches!(a, Ambient::Root(_)), libc::SIGINT)?,
        })
    }

    /// Print the queue's leading `Next::Print` texts.
    fn print_queued(&mut self) {
        while let Some(Next::Print(text)) = self.queue.front() {
            outln!("{text}");
            self.queue.pop_front();
        }
    }

    /// Edit `line`, then act on the key that ended the read, if one did.
    fn edit(&mut self, prompt: &PromptText, line: &Line) -> (ReadOutcome, ScopeNode) {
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
        let read = || self.wake.reading(|| stopping_in_background(read));
        let read = self.host.above.reading(read, |read| {
            let pressed = self.pressed.lock_ignore_poison().take();
            let text = match read {
                Ok(text) => text,
                Err(ReadlineError::Eof) => return ReadOutcome::End(0),
                // A signal that cuts a second key short comes as a `Signal`.
                Err(ReadlineError::Interrupted | ReadlineError::Signal(_)) => {
                    drop_runs(&mut self.queue);
                    return failed(&std::io::ErrorKind::Interrupted.into());
                }
                Err(ReadlineError::Io(e)) => return failed(&e),
                #[cfg(unix)]
                Err(ReadlineError::Errno(e)) => return failed(&e.into()),
                Err(e) => return failed(&std::io::Error::other(e)),
            };
            // A key submits via `AcceptLine`, so `text` is what stands drawn.
            let Some(Pressed { line, key }) = pressed else {
                return entered(text);
            };
            let next = match key {
                Key::ExternalEditor => {
                    // Before the editor runs, which may print.
                    erase_drawn(prompt.raw(), &text, &config);
                    let edited = edit_outside(&*self.engine, &self.host, &line);
                    vec![Next::Edit(edited.unwrap_or_else(|reason| {
                        terminal::cmd_error("external editor", &reason);
                        drop_runs(&mut self.queue);
                        line
                    }))]
                }
                Key::Plugin { hook, mode } => {
                    let next =
                        dispatch_key(&*self.engine, &self.host, hook, mode, self.keymap, &line);
                    // After the handler, whose TUI stands under the line.
                    erase_drawn(prompt.raw(), &text, &config);
                    let next = next.unwrap_or_else(|fault| {
                        // A Ctrl-C, perhaps.
                        drop_runs(&mut self.queue);
                        let _ = self.host.above.print(&until_a_signal(), fault + "\n");
                        Vec::new()
                    });
                    kept(next, line)
                }
            };
            for next in next.into_iter().rev() {
                self.queue.push_front(next);
            }
            ReadOutcome::Again
        });
        let helper = self.rl.helper().expect("set at construction");
        let entered = helper.entered.borrow().clone();
        (read, entered)
    }
}

/// Run `read` with SIGTTOU at its default, so that the editor, from the
/// background, stops before it sets the terminal's modes: not where only
/// `claim_terminal` stops the group that the shell above knows.
#[cfg(unix)]
fn stopping_in_background<T>(read: impl FnOnce() -> T) -> T {
    use ral_core::process::{Disposition, install};
    if !in_its_first_group() {
        return read();
    }
    let sigttou = |to| install(libc::SIGTTOU, to).expect("SIGTTOU is catchable");
    sigttou(Disposition::Default);
    let read = read();
    sigttou(Disposition::Ignore);
    read
}

/// After a stop: what was to be edited or said stays.
fn drop_runs(queue: &mut VecDeque<Next>) {
    queue.retain(|next| !matches!(next, Next::Run(_)));
}

/// The handler of the key at `hook`, on `line`.
fn dispatch_key(
    t: &dyn Transport,
    host: &Arc<ReplHost>,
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
    host.fire(t, hook, press, None, &until_a_signal())
}

/// Keep `line` if the key neither runs nor edits a line.
fn kept(mut next: Vec<Next>, line: Line) -> Vec<Next> {
    if !next
        .iter()
        .any(|next| matches!(next, Next::Run(_) | Next::Edit(_)))
    {
        next.push(Next::Edit(line));
    }
    next
}

/// `line` as the external editor leaves it.
fn edit_outside(t: &dyn Transport, host: &Arc<ReplHost>, line: &Line) -> Result<Line, String> {
    let hook = HookName::session(EDITOR_HOOK);
    let args = vec![FOValue::String {
        value: format!("{}{}", line.left, line.right),
    }];
    let FOValue::String { mut value } = host.run_hook(t, &hook, args, &until_a_signal())? else {
        return Err("the editor hook did not return text".into());
    };
    // The newline an editor ends its file with.
    value.truncate(without_terminator(value.as_bytes()).len());
    Ok(Line {
        left: value,
        right: String::new(),
    })
}

impl Frontend for RustylineFrontend {
    fn read(&mut self, prompt: &PromptText, last: &Scope) -> (ReadOutcome, ScopeNode) {
        let queued = until_a_signal();
        if last.is_cancelled() {
            drop_runs(&mut self.queue);
        }
        partial_line_marker();
        self.print_queued();
        let (read, scope) = match self.queue.pop_front() {
            Some(Next::Run(line)) => {
                // Echo the command before running it.
                outln!("{}{}", prompt.shown(), painted(&line, []));
                (ReadOutcome::Line(line), queued)
            }
            next => {
                // Print queued text above the new edit line.
                self.print_queued();
                let line = match next {
                    Some(Next::Edit(line)) => line,
                    _ => Line::default(),
                };
                self.edit(prompt, &line)
            }
        };
        if let ReadOutcome::Line(line) = &read {
            let _ = self.rl.add_history_entry(line.trim());
        }
        (read, scope)
    }
}
