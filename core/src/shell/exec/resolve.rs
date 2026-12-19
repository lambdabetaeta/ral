//! Resolve a bare command head in the lexical environment, then the handler
//! stack, then as an external. `^name` and paths are always external.

use super::command::{Command, Request};
use crate::ir::{CommandName, CommandWord};
use crate::shell::runtime::{Env, HandlerLookup, Shell, Value, lookup};

pub(crate) enum Resolution {
    Env(Value),
    Handler(HandlerLookup),
    /// A program, not yet looked up.
    External(Command<Request>),
}

impl Resolution {
    /// `env` is the lexical environment at dispatch.
    pub(crate) fn of(word: &CommandWord, env: &Env, shell: &Shell) -> Self {
        let external = |name| Self::External(Command::from_name(name, &shell.dynamic_env));
        let CommandWord::Name(name @ CommandName::Bare(bare)) = word else {
            return external(word.name());
        };
        if let Some(value) = lookup(bare, env, shell.sig()) {
            return Self::Env(value.clone());
        }
        shell
            .lookup_handler(bare)
            .map_or_else(|| external(name), Self::Handler)
    }
}
