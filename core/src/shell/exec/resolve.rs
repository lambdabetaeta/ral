//! Resolve a bare command head in the lexical environment, then the handler
//! stack, then as a program. `^V` and paths are always programs.

use crate::fact::{InvalidCause, InvalidFailure};
use crate::ir::{CommandWord, Val};
use crate::shell::runtime::{Env, Error, HandlerLookup, Shell, Signature, Value, lookup};

pub(crate) enum Resolution {
    Env(Value),
    Handler(HandlerLookup),
    /// A program by its text, not yet looked up.
    Program(String),
}

impl Resolution {
    /// `env` is the lexical environment at dispatch.
    pub(crate) fn of(word: &CommandWord, env: &Env, shell: &Shell) -> Result<Self, Error> {
        let name = match word {
            CommandWord::Name(name) => name,
            CommandWord::Program { text, .. } => {
                return program_text(&text.item, env, shell.sig()).map(Self::Program);
            }
        };
        if let Some(value) = lookup(name, env, shell.sig()) {
            return Ok(Self::Env(value.clone()));
        }
        Ok(shell
            .lookup_handler(name)
            .map_or_else(|| Self::Program(name.to_string()), Self::Handler))
    }
}

/// The program that the operand of `^` names.
pub(crate) fn program_text(text: &Val, env: &Env, sig: &Signature) -> Result<String, Error> {
    let value = Value::close(text, env, sig)?;
    let name = value.as_str("`^`")?;
    if name.is_empty() {
        let empty = InvalidFailure::new("`^`".into(), InvalidCause::Empty);
        return Err(Error::new(empty));
    }
    Ok(name.to_owned())
}
