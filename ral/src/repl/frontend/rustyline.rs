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
use ral_core::shell::runtime::HookName;
use ral_core::sync::LockExt as _;
use ral_core::text::char_to_byte;
use rustyline::Editor;
use rustyline::config::{BellStyle, Builder, ColorMode, CompletionType, Configurer as _, EditMode};
use rustyline::error::ReadlineError;
use rustyline::history::MemHistory;
use std::sync::{Arc, Mutex};

use super::super::complete::{RalHelper, painted};
use super::super::cursor::{erase_drawn, partial_line_marker};
use super::super::host::{Outcome, ReplHost};
use super::super::keybinding::{KeybindingOutcome, dispatch_keybinding};
use super::super::plugin::{lock, reset_editor_hooks};
use super::super::prompt::PromptText;
use super::{EditBuffer, Frontend, Read, failed};
use crate::protocol::EDITOR_HOOK;
use crate::protocol::rc::Keymap;
use keys::Pressed;

impl From<Keymap> for EditMode {
    fn from(keymap: Keymap) -> Self {
        match keymap {
            Keymap::Vi => Self::Vi,
            Keymap::Emacs => Self::Emacs,
        }
    }
}

pub(in crate::repl) struct RustylineFrontend {
    rl: Editor<RalHelper, MemHistory>,
    engine: Arc<dyn Transport>,
    host: Arc<ReplHost>,
    keymap: Keymap,
    color: bool,
    /// The key that ended the read in flight, if one did.
    pressed: Arc<Mutex<Option<Pressed>>>,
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
            .edit_mode(keymap.into())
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
        keys::bind(&mut rl, &host.runtime, &pressed);
        rl.set_helper(Some(RalHelper::new(engine.clone(), host.clone(), terminal)));
        for entry in host.history.lock_ignore_poison().entries() {
            rl.add_history_entry(entry)?;
        }

        Ok(Self {
            rl,
            engine,
            host,
            keymap,
            color: terminal.ui_ansi_ok(),
            pressed,
            #[cfg(unix)]
            wake: wake::Wake::new(),
        })
    }

    fn shown<'p>(&self, prompt: &'p PromptText) -> &'p str {
        if self.color {
            prompt.styled()
        } else {
            prompt.raw()
        }
    }

    /// One read, of the buffer on top of the stack if there is one.
    fn edit(&mut self, prompt: &PromptText) -> rustyline::Result<String> {
        // Cheap engine state only: the `PATH` enumeration waits for the first Tab.
        if let Some(h) = self.rl.helper_mut() {
            h.refresh();
        }
        reset_editor_hooks(&self.host.runtime, self.keymap);
        let buffer = lock(&self.host.runtime)
            .keybindings
            .buffers
            .pop()
            .unwrap_or_default();
        // `EditBuffer.cursor` counts characters; rustyline splits by byte.
        let split = char_to_byte(&buffer.text, buffer.cursor);
        let initial = buffer.text.split_at(split);
        let prompt = (prompt.raw(), self.shown(prompt));
        let read = || self.rl.readline_with_initial(&prompt, initial);
        #[cfg(unix)]
        let read = || self.wake.reading(read);
        self.host.above.reading(read)
    }

    /// `text` as the external editor leaves it; as it was, if that fails.
    fn edit_outside(&self, text: String, cursor: usize) -> EditBuffer {
        let hook = HookName::session(EDITOR_HOOK);
        let args = vec![FOValue::String {
            value: text.clone(),
        }];
        let result = self.host.run_hook(&*self.engine, hook, args, None, None);
        let reason = match result.outcome {
            Outcome::Settled(FOValue::String { mut value }) => {
                // The newline an editor ends its file with.
                value.truncate(without_terminator(value.as_bytes()).len());
                return EditBuffer {
                    cursor: value.chars().count(),
                    text: value,
                };
            }
            Outcome::Faulted(why) | Outcome::Walled(why) | Outcome::Stopped(why) => why,
            Outcome::Exited => "the editor hook exited without returning a buffer".into(),
            Outcome::Settled(_) => "the editor hook did not return text".into(),
        };
        terminal::cmd_error("external editor", &reason);
        EditBuffer {
            cursor: text[..cursor].chars().count(),
            text,
        }
    }

    /// Prompt again, with `buffer` to edit.
    fn edit_on(&self, buffer: EditBuffer) -> Read {
        lock(&self.host.runtime).keybindings.buffers.push(buffer);
        Read::Again
    }
}

impl Frontend for RustylineFrontend {
    fn read(&mut self, prompt: &PromptText) -> Read {
        partial_line_marker();
        let read = self.edit(prompt);
        let pressed = self.pressed.lock_ignore_poison().take();
        let text = match read {
            Ok(text) => text,
            Err(ReadlineError::Eof) => return Read::End(0),
            // A signal that cuts a second key short comes as a `Signal`.
            Err(ReadlineError::Interrupted | ReadlineError::Signal(_)) => return Read::Again,
            Err(ReadlineError::Io(e)) => return failed(&e),
            #[cfg(unix)]
            Err(ReadlineError::Errno(e)) => return failed(&e.into()),
            Err(e) => return failed(&std::io::Error::other(e)),
        };
        // A key submits via `AcceptLine`, so it sees the full buffer.
        let line = match pressed {
            None => text,
            Some(Pressed::ExternalEditor { cursor }) => {
                // Before the editor runs, which may print.
                erase_drawn(prompt.raw(), &text, self.rl.config_mut());
                return self.edit_on(self.edit_outside(text, cursor));
            }
            Some(Pressed::Plugin(key)) => {
                let outcome =
                    dispatch_keybinding(&key, &text, &*self.engine, &self.host, self.keymap);
                erase_drawn(prompt.raw(), &text, self.rl.config_mut());
                match outcome {
                    KeybindingOutcome::Accept(line) => {
                        // What runs is what stands on the screen.
                        outln!("{}{}", self.shown(prompt), painted(&line, &[]));
                        line
                    }
                    KeybindingOutcome::Edit(text, cursor) => {
                        return self.edit_on(EditBuffer { text, cursor });
                    }
                }
            }
        };
        let _ = self.rl.add_history_entry(line.trim());
        Read::Line(line)
    }
}
