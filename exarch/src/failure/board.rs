//! Why the board refuses a call.

use super::escaped;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[expect(dead_code, reason = "no agent posts or reads yet")]
pub(crate) enum BoardFailure {
    #[error("the board cannot be used: {0}")]
    Unusable(String),
    #[error("a post's text and value have more than 1 MiB together")]
    TooLong,
    #[error("there is no post {0} that you may read")]
    NoPost(u64),
    #[error("a private post that tags nobody would be read by nobody but you")]
    ToNobody,
    #[error(
        "nobody whom you can tag is called '{}'; there are {}",
        name.escape_debug(),
        escaped(others)
    )]
    NotTaggable { name: String, others: Vec<String> },
}

impl BoardFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::Unusable(_) | Self::NoPost(_) => Vec::new(),
            Self::TooLong => vec!["write a file and post its path".into()],
            Self::ToNobody => {
                vec!["tag whom it is for with @name, or post it with as: `public".into()]
            }
            Self::NotTaggable { name, .. } => vec![format!(
                "To tag nobody, write `@{name}` in backticks or \\@{name}; send code as the value of `post-value`."
            )],
        }
    }
}
