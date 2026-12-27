//! Portable state failure facts.

use super::io::StandardStream;
use super::shared::{Count, ValueShape};
use crate::data::datum::Datum;
use crate::text::plural;
use std::fmt;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum AmbientSetting {
    #[error("HOME is not set: `~` and `home` need a home directory")]
    Home,
    #[error("`user` needs USER (or USERNAME on Windows), and neither is set")]
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum DepthKind {
    EvalStack,
    NativeReentry,
}

/// Fully-qualified name of a registered hook.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Datum)]
pub enum HookName {
    Session(String),
    /// `at` is the hook's place among all the plugins' hooks; the names are for
    /// messages.
    Plugin {
        plugin: String,
        hook: String,
        at: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum HookSignature {
    #[error("block")]
    Block,
    #[error("{0} hook")]
    Hook(String),
}

impl HookSignature {
    /// Parameters a hook under this signature takes.
    pub(crate) fn arity(&self) -> usize {
        match self {
            Self::Block => 0,
            Self::Hook(_) => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum HookRegistrationFailure {
    #[error("hook {} must be a function, got {actual}", name.quoted())]
    NotFunction { name: HookName, actual: ValueShape },
    #[error(
        "cannot register {} as a {signature}: expected {}, got {actual}",
        name.quoted(), plural(.expected.to_u64(), "parameter")
    )]
    Arity {
        name: HookName,
        expected: Count,
        actual: Count,
        signature: HookSignature,
    },
    #[error("hook {} is already registered", .0.quoted())]
    AlreadyRegistered(HookName),
    #[error(
        "hooks and plugins belong to the session, but this shell runs beside it (an aside hook, a spawned worker, a pipeline stage)"
    )]
    NoSession,
}

impl From<HookRegistrationFailure> for crate::error::Error {
    fn from(failure: HookRegistrationFailure) -> Self {
        let failure = StateFailure::HookRegistration(failure);
        Self::new(crate::fact::Reason::State(Box::new(failure)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum StateFailure {
    #[error(
        "{0}: already claimed: a worker's result can be claimed once, by \
                 `await`, `race`, `cancel` or its `gather`"
    )]
    WorkerClaimed(String),
    #[error("{0}: cannot wait on an empty set of workers")]
    EmptyWait(String),
    #[error("{}", capped(.0.to_u64()))]
    WorkerCap(Count),
    #[error("the gather scope is closed")]
    GatherClosed,
    #[error("{0}")]
    MissingAmbient(AmbientSetting),
    #[error("{}", too_deep(*.kind, .limit.to_u64()))]
    Depth { kind: DepthKind, limit: Count },
    #[error("capture exceeded {} and nothing was kept: a prefix is not what the command wrote", plural(.0.to_u64(), "byte"))]
    CaptureLimit(Count),
    #[error("worker '{title}' wrote {} to {stream}, of which only the first {kept} were kept", plural(.written.to_u64(), "byte"))]
    WorkerCut {
        title: String,
        stream: StandardStream,
        written: Count,
        kept: Count,
    },
    #[error("{0}: no byte input; standard input is a terminal")]
    NoByteInput(String),
    #[error("the terminal reached end of input")]
    TerminalEof,
    #[error("this run may not use the terminal")]
    TerminalDenied,
    #[error("this run holds no terminal to lend")]
    NoTerminalToLend,
    #[error("hook {} is not installed", .0.quoted())]
    MissingHook(HookName),
    #[error("{0}")]
    HookRegistration(HookRegistrationFailure),
    #[error("handler {0:?} is already installed")]
    HandlerConflict(String),
    #[error("this host answers no enquiries")]
    NoEnquiryHandler,
    #[error("this host provides no child engines")]
    NoChildEngines,
}

impl HookName {
    pub fn session(name: impl Into<String>) -> Self {
        Self::Session(name.into())
    }

    pub fn plugin(plugin: impl Into<String>, hook: impl Into<String>, at: u64) -> Self {
        Self::Plugin {
            plugin: plugin.into(),
            hook: hook.into(),
            at,
        }
    }

    /// The hook, and the plugin it comes from, each in quotes.
    fn quoted(&self) -> String {
        match self {
            Self::Session(hook) => format!("{hook:?}"),
            Self::Plugin { plugin, hook, .. } => format!("{hook:?} from plugin {plugin:?}"),
        }
    }

    /// How a fault in this hook's run is attributed.
    pub fn fault_label(&self) -> String {
        match self {
            Self::Session(hook) => hook.clone(),
            Self::Plugin { plugin, hook, .. } => format!("plugin '{plugin}' hook '{hook}'"),
        }
    }
}

impl fmt::Display for HookName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(hook) => f.write_str(hook),
            Self::Plugin { plugin, hook, .. } => write!(f, "{plugin}/{hook}"),
        }
    }
}

fn capped(limit: u64) -> String {
    match limit {
        0 => "this run may start no worker".into(),
        1 => "1 worker is still executing or stopping".into(),
        n => format!("{n} workers are still executing or stopping"),
    }
}

fn too_deep(kind: DepthKind, limit: u64) -> String {
    match kind {
        DepthKind::EvalStack => format!("recursion limit exceeded ({})", plural(limit, "frame")),
        DepthKind::NativeReentry => format!("native re-entry depth exceeded ({limit})"),
    }
}

impl StateFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::NoEnquiryHandler => vec!["host enquiries need an enquiry handler in the foreground; call this outside `spawn` and pipelines".into()],
            Self::MissingAmbient(AmbientSetting::User) => vec!["set USER, e.g. `within [env: [:, USER: me]] { … }`".into()],
            Self::MissingAmbient(AmbientSetting::Home) => vec!["set HOME, or spell out an explicit path".into()],
            Self::WorkerCap(limit) if limit.to_u64() > 0 => vec!["wait for one to end (`workers` lists them), or cancel work you no longer need".into()],
            Self::GatherClosed => vec!["no worker was started".into()],
            Self::HookRegistration(HookRegistrationFailure::NoSession) => vec!["did you mean to register it from the rc or the prompt itself?".into()],
            Self::Depth { kind: DepthKind::EvalStack, .. } => vec!["usually a runaway recursive function: raise via rc recursion-limit: or --recursion-limit".into()],
            Self::Depth { kind: DepthKind::NativeReentry, .. } => vec!["a callback re-entered `fold-lines` or a host builtin too deeply: move the recursion into a separate ral function".into()],
            Self::CaptureLimit(_) => vec![
                "did you mean to write this to a file? `cmd > out.txt` keeps every byte".into(),
                "for a worker, redirect inside its block: `spawn { cmd >~ out.log }`".into(),
            ],
            Self::WorkerCut { stream, .. } => {
                let redirect = if *stream == StandardStream::Stderr { "2> err.log" } else { ">~ out.log" };
                vec![format!("redirect {stream} inside the block to keep all of it: `cmd {redirect}`")]
            }
            Self::NoByteInput(_) => vec!["pipe bytes or redirect a file".into()],
            Self::TerminalDenied => vec!["ask in the foreground, before the pipeline or worker that needs the answer, or take the answer from an argument or from stdin (`from-line`, `from-string`)".into()],
            Self::NoTerminalToLend => vec!["a full-screen program opens from a key's handler or an input line".into()],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(failure: &StateFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.to_string(), description);
        assert_eq!(failure.advice(), advice);
    }

    #[test]
    fn depth_and_capture_name_the_limit_they_met() {
        for (kind, description, advice) in [
            (
                DepthKind::EvalStack,
                "recursion limit exceeded (1 frame)",
                "usually a runaway recursive function: raise via rc recursion-limit: or --recursion-limit",
            ),
            (
                DepthKind::NativeReentry,
                "native re-entry depth exceeded (1)",
                "a callback re-entered `fold-lines` or a host builtin too deeply: move the recursion into a separate ral function",
            ),
        ] {
            let limit = Count::from_u64(1);
            check(&StateFailure::Depth { kind, limit }, description, &[advice]);
        }
        for (bytes, written) in [(1, "1 byte"), (u64::MAX, "18446744073709551615 bytes")] {
            check(
                &StateFailure::CaptureLimit(bytes.into()),
                &format!(
                    "capture exceeded {written} and nothing was kept: a prefix is not what the command wrote"
                ),
                &[
                    "did you mean to write this to a file? `cmd > out.txt` keeps every byte",
                    "for a worker, redirect inside its block: `spawn { cmd >~ out.log }`",
                ],
            );
        }
    }

    #[test]
    fn hook_arity_keeps_the_parameter_noun_and_hook_kind() {
        for (expected, signature, description) in [
            (
                1u64,
                HookSignature::Hook("post-exec".into()),
                "cannot register \"after\" as a post-exec hook: expected 1 parameter, got 2",
            ),
            (
                0,
                HookSignature::Block,
                "cannot register \"after\" as a block: expected 0 parameters, got 2",
            ),
        ] {
            let failure = HookRegistrationFailure::Arity {
                name: HookName::Session("after".into()),
                expected: expected.into(),
                actual: 2u64.into(),
                signature,
            };
            check(&StateFailure::HookRegistration(failure), description, &[]);
        }
    }
}
