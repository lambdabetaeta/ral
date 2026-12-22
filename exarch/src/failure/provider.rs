//! A service's failure, and an upstream routing refusal.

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ViaFailure {
    Empty,
    EmptyTag,
    DuplicateTag(String),
}

impl ViaFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Empty => "a via names at least one upstream".into(),
            Self::EmptyTag => "an upstream tag is empty".into(),
            Self::DuplicateTag(tag) => format!("upstream {tag:?} is given twice"),
        }
    }
}
