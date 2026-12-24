//! An engine at a place, as the run's log names it.

use ral_core::data::datum::Datum;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// 128 random bits in hexadecimal, which no shell on the way need quote: the name of a run, of
/// an engine at a place or of a window, or the secret an engine's keeper shares with the agent.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Token(String);

impl Token {
    pub(crate) const LEN: usize = 32;

    #[cfg_attr(
        not(unix),
        expect(dead_code, reason = "a window is to mint its name on every platform")
    )]
    pub(crate) fn mint() -> std::io::Result<Self> {
        crate::app::random_stem().map(Self)
    }

    #[cfg(unix)]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Token {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if crate::app::valid_stem(text) {
            Ok(Self(text.to_owned()))
        } else {
            Err(format!(
                "expected {} lowercase hexadecimal digits",
                Self::LEN
            ))
        }
    }
}

impl TryFrom<String> for Token {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

/// Which machine answers, and which life of it: a boot of its kernel, and in a container a
/// start of process 1, where that can be seen. No process outlives a life.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Datum)]
#[serde(deny_unknown_fields)]
pub(crate) struct Here {
    pub(crate) machine: String,
    pub(crate) boot: String,
    #[datum(optional)]
    pub(crate) init: Option<String>,
}

#[cfg(unix)]
impl Here {
    /// Whether this is the machine of `then` in another life, for certain.
    pub(crate) fn is_reborn(&self, then: &Self) -> bool {
        let init = |here: &Self| here.init.clone();
        self.machine == then.machine
            && (self.boot != then.boot
                || init(self)
                    .zip(init(then))
                    .is_some_and(|(now, then)| now != then))
    }
}

/// An engine at a place, as the run's log names it before it is sent a command: by this a resume
/// has it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FarEngine {
    pub(crate) run: Token,
    pub(crate) id: Token,
    /// The digest of the secret that its keeper writes as its last act.
    pub(crate) proof: String,
    pub(crate) here: Here,
}

impl FarEngine {
    #[cfg(any(test, all(unix, feature = "test-util")))]
    pub(crate) fn for_test() -> Self {
        Self {
            run: Token("a".repeat(Token::LEN)),
            id: Token("b".repeat(Token::LEN)),
            proof: "proof".into(),
            here: Here {
                machine: "box".into(),
                boot: "boot".into(),
                init: None,
            },
        }
    }

    /// Whether the two were made by one process, whose engines share a scratch.
    pub(crate) fn is_beside(&self, other: &Self) -> bool {
        self.run == other.run
    }
}
