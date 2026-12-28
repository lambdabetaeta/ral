//! Why an MCP request failed, and whether a tool may have run.

use thiserror::Error;

/// The server's words in it are already struck of the token, and cut.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum McpFailure {
    #[error("{0}; no tool ran")]
    Unrun(String),
    #[error("{0}; the tool may have run: look before you repeat it")]
    Unsure(String),
    /// The tool's own words.
    #[error("{0}")]
    Tool(String),
}

impl McpFailure {
    /// This failure, of a request that runs no tool.
    pub(crate) fn unrun(self) -> Self {
        let (Self::Unrun(why) | Self::Unsure(why) | Self::Tool(why)) = self;
        Self::Unrun(why)
    }
}
