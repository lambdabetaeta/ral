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
    /// `plugin` is the unique name the plugin was loaded under.
    Plugin {
        plugin: String,
        hook: String,
    },
}
variant!(HookName {
    Session(String): "session",
    Plugin { plugin: "plugin", hook: "hook" }: "plugin",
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

    pub fn plugin(plugin: impl Into<String>, hook: impl Into<String>) -> Self {
        Self::Plugin {
            plugin: plugin.into(),
            hook: hook.into(),
        }
    }

    /// How a fault in this hook's run is attributed.
    pub(crate) fn fault_label(&self) -> String {
        match self {
            Self::Session(hook) => hook.clone(),
            Self::Plugin { plugin, hook } => format!("plugin '{plugin}' hook '{hook}'"),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Session(value) => format!("{value:?}"),
            Self::Plugin { plugin, hook } => format!("{hook:?} from plugin {plugin:?}"),
        }
    }
}

impl fmt::Display for HookName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(hook) => f.write_str(hook),
            Self::Plugin { plugin, hook } => write!(f, "{plugin}/{hook}"),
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
            Self::WorkerClaimed(operation) => {
                format!("{operation}: worker was already claimed")
            }
            Self::EmptyWait(operation) => {
                format!("{operation}: cannot wait on an empty set of workers")
            }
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
            Self::WorkerCap(_) => vec!["wait for one to end (`workers` lists them), or cancel work you no longer need".into()],
            Self::GatherClosed => vec!["no worker was started".into()],
            Self::HookRegistration(HookRegistrationFailure::NoSession) => vec!["did you mean to register it from the rc or the prompt itself?".into()],
            Self::Depth { kind: DepthKind::EvalStack, .. } => vec!["usually a runaway recursive function: raise via rc recursion-limit: or --recursion-limit".into()],
            Self::Depth { kind: DepthKind::NativeReentry, .. } => vec!["a callback re-entered `fold-lines` or a host builtin too deeply: move the recursion into a separate ral function".into()],
            Self::CaptureLimit(_) => vec!["did you mean to write this to a file? `cmd > out.txt` keeps every byte".into()],
            Self::NoByteInput(_) => vec!["pipe bytes or redirect a file".into()],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::Datum;

    fn projection(failure: &StateFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.describe(), description);
        assert_eq!(failure.advice(), advice);
        let decoded = StateFailure::decode(&failure.clone().encode()).unwrap();
        assert_eq!(&decoded, failure);
        assert_eq!(decoded.describe(), description);
        assert_eq!(decoded.advice(), advice);
    }

    #[test]
    fn a_host_without_an_enquiry_handler_names_that_state() {
        assert_eq!(
            StateFailure::NoEnquiryHandler.encode(),
            crate::data::datum::tag("no-enquiry-handler", None)
        );
    }

    #[test]
    fn depth_and_capture_use_the_actual_limit_without_losing_bytes() {
        for (kind, description, advice) in [
            (
                DepthKind::EvalStack,
                "recursion limit exceeded (1 frame)",
                vec![
                    "usually a runaway recursive function: raise via rc recursion-limit: or --recursion-limit",
                ],
            ),
            (
                DepthKind::NativeReentry,
                "native re-entry depth exceeded (1)",
                vec![
                    "a callback re-entered `fold-lines` or a host builtin too deeply: move the recursion into a separate ral function",
                ],
            ),
        ] {
            projection(
                &StateFailure::Depth {
                    kind,
                    limit: Count::from_u64(1),
                },
                description,
                &advice,
            );
        }
        for bytes in [0, 1, 1_048_577, 9_223_372_036_854_775_809] {
            projection(
                &StateFailure::CaptureLimit(Count::from_u64(bytes)),
                &format!(
                    "capture exceeded {bytes} {} and nothing was kept: a prefix is not what the command wrote",
                    if bytes == 1 { "byte" } else { "bytes" }
                ),
                &["did you mean to write this to a file? `cmd > out.txt` keeps every byte"],
            );
        }
    }

    #[test]
    fn hook_arity_keeps_the_parameter_noun_and_hook_kind() {
        for (expected, signature, description) in [
            (
                1,
                HookSignature::Hook("post-exec".into()),
                "cannot register \"after\" as a post-exec hook: expected 1 parameter, got 2",
            ),
            (
                0,
                HookSignature::Block,
                "cannot register \"after\" as a block: expected 0 parameters, got 2",
            ),
            (
                9_223_372_036_854_775_809,
                HookSignature::Block,
                "cannot register \"after\" as a block: expected 9223372036854775809 parameters, got 2",
            ),
        ] {
            projection(
                &StateFailure::HookRegistration(HookRegistrationFailure::Arity {
                    name: HookName::Session("after".into()),
                    expected: Count::from_u64(expected),
                    actual: Count::from_u64(2),
                    signature,
                }),
                description,
                &[],
            );
        }
    }
}
