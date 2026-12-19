//! The sentences every edge and tool notice says about a disconnected engine.

use ral_core::carrier::Disconnect;
use ral_core::own::OwnDir;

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
/// [`Self::logged`].  An [`Error`](std::error::Error), so `Fleet::start` can
/// carry it whole inside an [`io::Error`](std::io::Error) for a front-end to
/// downcast.
#[derive(Debug)]
pub struct EngineLost {
    phase: EnginePhase,
    cause: Disconnect,
    /// The run's directory, not the session's: a start failure has no session.
    log_dir: OwnDir,
}

impl EngineLost {
    pub fn starting(cause: &Disconnect, log_dir: &OwnDir) -> Self {
        Self::new(EnginePhase::Starting, cause, log_dir)
    }

    pub fn replacing(cause: &Disconnect, log_dir: &OwnDir) -> Self {
        Self::new(EnginePhase::Replacing, cause, log_dir)
    }

    pub fn running(cause: &Disconnect, log_dir: &OwnDir) -> Self {
        Self::new(EnginePhase::Running, cause, log_dir)
    }

    fn new(phase: EnginePhase, cause: &Disconnect, log_dir: &OwnDir) -> Self {
        Self {
            phase,
            cause: cause.clone(),
            log_dir: log_dir.clone(),
        }
    }

    #[must_use]
    pub fn log_dir(&self) -> &OwnDir {
        &self.log_dir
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

    pub(crate) fn replaced_before_run(cause: &Disconnect) -> String {
        replaced(
            "before this command ran",
            cause,
            "This command did not run. ",
        )
    }

    pub(crate) fn replaced_mid_run(cause: &Disconnect) -> String {
        replaced(
            "while this command was running",
            cause,
            "Partial effects on files are unknown; inspect state before retrying. ",
        )
    }

    pub(crate) fn replaced_at_rest(cause: &Disconnect) -> String {
        replaced("between commands", cause, "")
    }

    pub(crate) const UNRUN_AFTER_REPLACEMENT: &str = "[EXARCH // This tool call did not run \
        because an earlier call in this batch lost and replaced the ral engine. Re-issue against \
        the fresh shell after re-establishing any needed bindings or working directory.]";
}

/// The model's notice of an engine lost `when` and replaced in place.
fn replaced(when: &str, cause: &Disconnect, aftermath: &str) -> String {
    format!(
        "[EXARCH // The ral engine was lost {when} ({}): {cause}. {aftermath}\
         A fresh shell has replaced it under your grants: \
         shell bindings, workers, and cwd/env changes from before are gone; \
         pins, schedules, sub-agents, and files on disk stand.]",
        cause.code()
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
        write!(f, " (details in {})", self.log_dir)
    }
}

#[cfg(test)]
mod tests;
