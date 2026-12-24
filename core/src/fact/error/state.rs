//! Portable state failure facts.

use super::shared::{Count, ValueShape};
use crate::{label, variant};
use std::fmt;
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum AmbientSetting {
    Home,
    User,
}
label!(AmbientSetting);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DepthKind {
    EvalStack,
    NativeReentry,
}
label!(DepthKind);

/// Fully-qualified name of a registered hook.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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
variant!(HookName {
    Session(String): "session",
    Plugin { plugin: "plugin", hook: "hook", at: "at" }: "plugin",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookSignature {
    Block,
    Hook(String),
}
variant!(HookSignature {
    Block: "block",
    Hook(String): "hook",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookRegistrationFailure {
    NotFunction {
        name: HookName,
        actual: ValueShape,
    },
    Arity {
        name: HookName,
        expected: Count,
        actual: Count,
        signature: HookSignature,
    },
    AlreadyRegistered(HookName),
    NoSession,
}
variant!(HookRegistrationFailure {
    NotFunction { name: "name", actual: "actual" }: "not-function",
    Arity {
        name: "name",
        expected: "expected",
        actual: "actual",
        signature: "signature",
    }: "arity",
    AlreadyRegistered(HookName): "already-registered",
    NoSession: "no-session",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateFailure {
    WorkerClaimed(String),
    EmptyWait(String),
    WorkerCap(Count),
    GatherClosed,
    MissingAmbient(AmbientSetting),
    Depth { kind: DepthKind, limit: Count },
    CaptureLimit(Count),
    NoByteInput(String),
    TerminalEof,
    TerminalDenied,
    MissingHook(HookName),
    HookRegistration(HookRegistrationFailure),
    HandlerConflict(String),
    NoEnquiryHandler,
    NoChildEngines,
}
variant!(StateFailure {
    WorkerClaimed(String): "worker-claimed",
    EmptyWait(String): "empty-wait",
    WorkerCap(Count): "worker-cap",
    GatherClosed: "gather-closed",
    MissingAmbient(AmbientSetting): "missing-ambient",
    Depth { kind: "kind", limit: "limit" }: "depth",
    CaptureLimit(Count): "capture-limit",
    NoByteInput(String): "no-byte-input",
    TerminalEof: "terminal-eof",
    TerminalDenied: "terminal-denied",
    MissingHook(HookName): "missing-hook",
    HookRegistration(HookRegistrationFailure): "hook-registration",
    HandlerConflict(String): "handler-conflict",
    NoEnquiryHandler: "no-enquiry-handler",
    NoChildEngines: "no-child-engines",
});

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

    /// How a fault in this hook's run is attributed.
    pub fn fault_label(&self) -> String {
        match self {
            Self::Session(hook) => hook.clone(),
            Self::Plugin { plugin, hook, .. } => format!("plugin '{plugin}' hook '{hook}'"),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Session(value) => format!("{value:?}"),
            Self::Plugin { plugin, hook, .. } => format!("{hook:?} from plugin {plugin:?}"),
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

impl HookSignature {
    fn describe(&self) -> String {
        match self {
            Self::Block => "block".to_owned(),
            Self::Hook(value) => format!("{value} hook"),
        }
    }
}

impl HookRegistrationFailure {
    fn describe(&self) -> String {
        match self {
            Self::NotFunction { name, actual } => format!(
                "hook {} must be a function, got {}",
                name.describe(),
                actual.describe()
            ),
            Self::Arity {
                name,
                expected,
                actual,
                signature,
            } => format!(
                "cannot register {} as a {}: expected {} parameter{}, got {}",
                name.describe(),
                signature.describe(),
                expected,
                if expected.to_u64() == 1 { "" } else { "s" },
                actual
            ),
            Self::AlreadyRegistered(value) => format!("hook {} is already registered", value.describe()),
            Self::NoSession => "hooks and plugins belong to the session, but this shell runs beside it (an aside hook, a spawned worker, a pipeline stage)".to_owned(),
        }
    }
}

impl StateFailure {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::WorkerClaimed(operation) => format!(
                "{operation}: already claimed: a worker's result can be claimed once, by \
                 `await`, `race`, `cancel` or its `gather`"
            ),
            Self::EmptyWait(operation) => {
                format!("{operation}: cannot wait on an empty set of workers")
            }
            Self::WorkerCap(limit) if limit.to_u64() == 0 => "this run may start no worker".into(),
            Self::WorkerCap(limit) => {
                format!(
                    "{} {} still executing or stopping",
                    crate::text::plural(limit.to_u64(), "worker"),
                    if limit.to_u64() == 1 { "is" } else { "are" }
                )
            }
            Self::GatherClosed => "the gather scope is closed".into(),
            Self::MissingAmbient(AmbientSetting::Home) => {
                "HOME is not set: `~` and `home` need a home directory".into()
            }
            Self::MissingAmbient(AmbientSetting::User) => {
                "`user` needs USER (or USERNAME on Windows), and neither is set".into()
            }
            Self::Depth {
                kind: DepthKind::EvalStack,
                limit,
            } => format!(
                "recursion limit exceeded ({})",
                crate::text::plural(limit.to_u64(), "frame")
            ),
            Self::Depth {
                kind: DepthKind::NativeReentry,
                limit,
            } => format!("native re-entry depth exceeded ({limit})"),
            Self::CaptureLimit(bytes) => format!(
                "capture exceeded {} and nothing was kept: a prefix is not what the command wrote",
                crate::text::plural(bytes.to_u64(), "byte")
            ),
            Self::NoByteInput(operation) => {
                format!("{operation}: no byte input; standard input is a terminal")
            }
            Self::TerminalEof => "the terminal reached end of input".into(),
            Self::TerminalDenied => "this run may not use the terminal".into(),
            Self::MissingHook(hook) => format!("hook {} is not installed", hook.describe()),
            Self::HookRegistration(cause) => cause.describe(),
            Self::HandlerConflict(name) => format!("handler {name:?} is already installed"),
            Self::NoEnquiryHandler => "this host answers no enquiries".into(),
            Self::NoChildEngines => "this host provides no child engines".into(),
        }
    }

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
                "for a worker, redirect inside its block: `spawn { cmd > out.log }`".into(),
            ],
            Self::NoByteInput(_) => vec!["pipe bytes or redirect a file".into()],
            Self::TerminalDenied => vec!["ask in the foreground, before the pipeline or worker that needs the answer, or take the answer from an argument or from stdin (`from-line`, `from-string`)".into()],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(failure: &StateFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.describe(), description);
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
                    "for a worker, redirect inside its block: `spawn { cmd > out.log }`",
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
