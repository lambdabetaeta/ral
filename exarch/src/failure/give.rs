//! Why a file is not given to the user.

use std::io::ErrorKind;

/// No variant holds a path of the host or a name that was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GiveFailure {
    /// Why the name is not good on every system.
    Name(&'static str),
    Helper,
    Heavy,
    Full,
    Unkept(ErrorKind),
}

impl GiveFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Name(why) => format!("the file's name is not good on every system: {why}"),
            Self::Helper => "only the agent that the user speaks to may give a file".into(),
            Self::Heavy => "the file is larger than 64 MiB".into(),
            Self::Full => "with this file, those given would come to more than 1 GiB".into(),
            Self::Unkept(why) => format!("the file could not be kept: {why}"),
        }
    }

    pub(super) fn advice(&self) -> Vec<String> {
        let advice = match self {
            Self::Name(_) => "rename the file, then give it again",
            Self::Helper => "name the file in your reply, so that your parent can give it",
            Self::Heavy => "make it smaller, or ask the user to share a folder and write it there",
            Self::Full => "ask the user to share a folder, and write the file there",
            Self::Unkept(_) => "tell the user, whose disk may be full",
        };
        vec![advice.into()]
    }
}
