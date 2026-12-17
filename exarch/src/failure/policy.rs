//! Policy loading failure facts.

use ral_core::process::CancelCause;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PolicyFailure {
    OwnBinaryUnpinned,
    UnknownBase { name: String, offered: Vec<String> },
    EscapedLoad { flag: String, cause: EscapedLoad },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EscapedLoad {
    Exit(u8),
    Stopped(CancelCause),
}

impl PolicyFailure {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::OwnBinaryUnpinned => "could not pin exarch's own binary at startup (is it missing or unreadable?), so cannot exclude it from exec".into(),
            Self::UnknownBase { name, offered } => {
                let name = name.escape_debug();
                if offered.is_empty() {
                    format!("unknown base '{name}'; no bases were offered")
                } else {
                    format!(
                        "unknown base '{name}'; expected one of: {}",
                        offered
                            .iter()
                            .map(|name| name.escape_debug().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            }
            Self::EscapedLoad { flag, cause } => match cause {
                EscapedLoad::Exit(status) => {
                    format!("policy load for {flag} exited with status {status}")
                }
                EscapedLoad::Stopped(cause) => {
                    format!("policy load for {flag} stopped: {}", <&str>::from(*cause))
                }
            },
        }
    }
}
