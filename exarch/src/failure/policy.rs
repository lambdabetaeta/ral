//! Policy loading failure facts.

use ral_core::process::CancelCause;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PolicyFailure {
    OwnBinaryUnpinned,
    /// Why there is no folder of the runs' sockets, or of the credentials, to exclude.
    HiddenUnmade(String),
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
            Self::HiddenUnmade(why) => format!(
                "could not keep from the agents the folders of your keys, of your config files and \
                 of the sockets that runs listen on: {why}"
            ),
            Self::HiddenThroughLink { link, target } => format!(
                "exarch hides '{target}' from the agent, but reaches it through '{link}', which the \
                 agent could change. Name the file as '{target}', or start exarch so that the agent \
                 cannot write there"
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
