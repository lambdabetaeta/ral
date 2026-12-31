//! Policy loading failure facts.

use super::escaped;
use ral_core::process::CancelCause;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum PolicyFailure {
    #[error(
        "could not pin exarch's own binary at startup (is it missing or unreadable?), so cannot exclude it from exec"
    )]
    OwnBinaryUnpinned,
    /// Why there is no folder of the exarchates' sockets, or of the credentials, to exclude.
    #[error(
        "could not keep from the agents the folders of your keys, of your config files and \
         of the sockets that exarchates listen on: {0}"
    )]
    HiddenUnmade(String),
    /// What exarch hides from its agents, reached through a link that they may move.
    #[error(
        "exarch hides '{target}' from the agent, but reaches it through '{link}', which the \
         agent could change. Name the file as '{target}', or start exarch so that the agent \
         cannot write there"
    )]
    HiddenThroughLink { link: String, target: String },
    #[error("{}", unknown_profile(name, offered))]
    UnknownProfile { name: String, offered: Vec<String> },
    #[error("policy load for {flag} {cause}")]
    EscapedLoad { flag: String, cause: EscapedLoad },
    #[error("a text of exarch's own did not load: {0}")]
    Unloaded(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum EscapedLoad {
    #[error("exited with status {0}")]
    Exit(u8),
    #[error("stopped: {}", <&str>::from(*.0))]
    Stopped(CancelCause),
}

fn unknown_profile(name: &str, offered: &[String]) -> String {
    let name = name.escape_debug();
    if offered.is_empty() {
        format!("unknown profile '{name}'; no profiles were offered")
    } else {
        format!(
            "unknown profile '{name}'; expected one of: {}",
            escaped(offered)
        )
    }
}
