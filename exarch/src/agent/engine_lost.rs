//! The sentences every edge and tool notice says about a disconnected engine.

use crate::record::{LocalTranscript, Voice};
use ral_core::carrier::Disconnect;
use ral_core::own::OwnDir;
use std::time::Duration;

/// When the engine disconnected: before the session started, mid-session and being
/// replaced, or terminally ending the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnginePhase {
    /// Before the session took a turn: the attach was refused, or the engine
    /// died before answering it.
    Starting,
    /// Mid-session loss being replaced with a fresh engine.
    Replacing,
    /// Terminal mid-session death: the session cannot continue.
    Running,
}

/// A short fixed sentence for the window, plus the run directory to read.
///
/// The engine's own words and [`Disconnect::code`] go to the log through
/// [`Self::logged`]. An [`Error`](std::error::Error), so `Fleet::prepare` can
/// carry it whole inside an [`io::Error`](std::io::Error) for a front-end to
/// downcast.
#[derive(Debug)]
pub struct EngineLost {
    phase: EnginePhase,
    cause: Disconnect,
    run_dir: OwnDir,
}

impl EngineLost {
    pub fn starting(cause: &Disconnect, run_dir: &OwnDir) -> Self {
        Self::new(EnginePhase::Starting, cause, run_dir)
    }

    pub fn replacing(cause: &Disconnect, run_dir: &OwnDir) -> Self {
        Self::new(EnginePhase::Replacing, cause, run_dir)
    }

    pub fn running(cause: &Disconnect, run_dir: &OwnDir) -> Self {
        Self::new(EnginePhase::Running, cause, run_dir)
    }

    fn new(phase: EnginePhase, cause: &Disconnect, run_dir: &OwnDir) -> Self {
        Self {
            phase,
            cause: cause.clone(),
            run_dir: run_dir.clone(),
        }
    }

    #[must_use]
    pub fn run_dir(&self) -> &OwnDir {
        &self.run_dir
    }

    #[must_use]
    pub const fn phase(&self) -> EnginePhase {
        self.phase
    }

    #[must_use]
    pub fn cause(&self) -> &Disconnect {
        &self.cause
    }

    /// The sentence, then the code and the engine's own account: for a log.
    #[must_use]
    pub fn logged(&self) -> String {
        format!("{self}\n\n({}) {}", self.cause.code(), self.cause)
    }

    pub(crate) fn replaced_before_run(cause: &Disconnect, successor: Successor) -> String {
        replaced(
            "before this command ran",
            cause,
            "This command did not run. ",
            successor,
        )
    }

    pub(crate) fn replaced_mid_run(cause: &Disconnect, successor: Successor) -> String {
        replaced(
            "while this command was running",
            cause,
            "Partial effects on files are unknown; inspect state before retrying. ",
            successor,
        )
    }

    pub(crate) fn replaced_at_rest(cause: &Disconnect, successor: Successor) -> String {
        replaced("between commands", cause, "", successor)
    }

    /// A stop came while the command waited, unsent, for an engine that was silent, or busy.
    pub(crate) fn stopped_before_run(unanswered: Duration) -> String {
        format!(
            "[EXARCH // This command did not run: the ral engine has not answered for {} s, and a \
             stop ended the wait for it. {SAME_SHELL}]",
            unanswered.as_secs()
        )
    }

    /// A stop came, and the engine, which may have the command, did not answer.
    pub(crate) fn stopped_mid_run(unanswered: Duration) -> String {
        format!(
            "[EXARCH // The ral engine has not answered for {} s, and a stop ended the wait for this \
             command. The engine was asked to stop it, but it may run on until its time limit. Its \
             effects are unknown and its output is lost; inspect state before retrying. \
             {SAME_SHELL}]",
            unanswered.as_secs()
        )
    }

    /// The rows telling of an engine replaced at rest. The cause's words may be
    /// a guest's, so they are relayed apart from the notice.
    pub(crate) fn told_at_rest(cause: &Disconnect) -> [LocalTranscript; 2] {
        [
            LocalTranscript::Notice {
                text: format!(
                    "The ral engine was lost between commands ({}). {}",
                    cause.code(),
                    Successor::Here.words()
                ),
            },
            LocalTranscript::Steering {
                text: format!("[EXARCH // The engine's failure: {cause}]"),
                voice: Voice::Relay,
                preface: None,
            },
        ]
    }

    pub(crate) const UNRUN_AFTER_REPLACEMENT: &str = "[EXARCH // This tool call did not run \
        because an earlier call in this batch lost and replaced the ral engine. Re-issue against \
        the fresh shell after re-establishing any needed bindings or working directory.]";
}

/// Whether a lost engine's successor is in its place.
#[derive(Clone, Copy)]
pub(crate) enum Successor {
    Here,
    /// A stop came first, and the next exchange begins with it.
    Due,
    /// There will be none, so the agent has ended.
    None,
}

impl Successor {
    fn words(self) -> String {
        let comes = match self {
            Self::Here => "A fresh shell has replaced it under your grants",
            Self::Due => {
                "A stop came before a fresh shell had replaced it; one will before your next \
                 command, under your grants"
            }
            Self::None => "No fresh shell could replace it, so the agent ended here",
        };
        // Only a successor proves that nothing is left of the old one.
        let gone = match self {
            Self::Here => "shell bindings, workers, and cwd/env changes from before are gone",
            Self::Due | Self::None => {
                "shell bindings and cwd/env changes from before are gone, and its workers may \
                 still run"
            }
        };
        format!("{comes}: {gone}; pins, schedules, sub-agents, and files on disk stand.")
    }
}

const SAME_SHELL: &str = "The shell is the same one, bindings and all, and your next command \
    waits until it has answered.";

/// The model's notice of an engine lost `when`, and of its successor.
fn replaced(when: &str, cause: &Disconnect, aftermath: &str, successor: Successor) -> String {
    format!(
        "[EXARCH // The ral engine was lost {when} ({}): {cause}. {aftermath}{}]",
        cause.code(),
        successor.words()
    )
}

impl std::error::Error for EngineLost {}

/// No dash and no code: what happened, what to do, then the path.
impl std::fmt::Display for EngineLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sentence = match (self.phase, &self.cause) {
            // A refusal is deterministic: trying again meets it again.
            (EnginePhase::Starting, Disconnect::Refused(_)) => {
                "The assistant could not be started."
            }
            (EnginePhase::Starting, _) => "The assistant could not be started. Try again.",
            (EnginePhase::Replacing, _) => "The assistant's shell stopped and is being replaced.",
            (EnginePhase::Running, _) => {
                "The assistant stopped, so this conversation cannot go on. Start a new one."
            }
        };
        f.write_str(sentence)?;
        write!(f, " (details in {})", self.run_dir)
    }
}

#[cfg(test)]
mod tests;
