//! A service's failure.

use serde::{Deserialize, Serialize};

/// What a service did wrong, and the response it did it with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceFailure {
    /// The whole sentence; a request payload or token never reaches it.
    pub message: String,
    pub status: Option<u16>,
    pub body: Option<String>,
}

impl ServiceFailure {
    /// A sentence with no response behind it.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            body: None,
        }
    }
}
