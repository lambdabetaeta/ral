//! Policy loading failure facts.

use ral_core::process::CancelCause;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PolicyFailure {
    OwnBinaryUnpinned,
    /// Why there is no folder of the runs' sockets to exclude.
    WindowsUnmade(String),
    /// What exarch hides from its agents, reached through a link that they may move.
    HiddenThroughLink {
        link: String,
        target: String,
    },
    UnknownProfile {
        name: String,
        offered: Vec<String>,
    },
    EscapedLoad {
        flag: String,
        cause: EscapedLoad,
    },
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
            Self::WindowsUnmade(why) => format!(
                "could not exclude the folder that runs listen in, through which a command could \
                 speak as you to an agent: {why}"
            ),
            Self::HiddenThroughLink { link, target } => format!(
                "exarch hides '{target}' from its agents but reaches it through '{link}', which an \
                 agent that works in this folder may move. Name the file by '{target}', or start \
                 exarch in another folder"
            ),
            Self::UnknownProfile { name, offered } => {
                let name = name.escape_debug();
                if offered.is_empty() {
                    format!("unknown profile '{name}'; no profiles were offered")
                } else {
                    format!(
                        "unknown profile '{name}'; expected one of: {}",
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
