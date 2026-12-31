//! Why a picture is not shown.

use ral_core::fact::Count;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum PictureFailure {
    #[error("the file's bytes are neither PNG nor JPEG")]
    Kind,
    #[error("the file does not decode: {0}")]
    Broken(String),
    #[error(
        "the picture has more than 40 million pixels: copy a screenshot of the part that matters"
    )]
    Vast,
    #[error("the file has more than {0} bytes")]
    Heavy(Count),
    #[error("the picture has a side of more than {0} pixels")]
    Wide(Count),
    #[error(
        "as sent, the picture has a side of fewer than {side} pixels, or fewer than {pixels} in all"
    )]
    Small { side: Count, pixels: Count },
    #[error("this turn has looked at {0} pictures already")]
    Many(Count),
    #[error("{0} cannot see pictures")]
    Blind(String),
}

impl From<image::ImageError> for PictureFailure {
    fn from(why: image::ImageError) -> Self {
        Self::Broken(why.to_string())
    }
}

impl PictureFailure {
    pub(super) fn advice(&self) -> Vec<String> {
        let advice = match self {
            Self::Kind => "convert it to PNG, or draw it as one",
            Self::Broken(_) => "write the whole file before you call exarch-look",
            Self::Vast | Self::Heavy(_) | Self::Wide(_) => {
                "draw it smaller, or cut out the part that matters"
            }
            Self::Small { .. } => "draw it larger",
            Self::Many(_) => {
                "call exarch-look on the others in your next turn, once you have seen these"
            }
            Self::Blind(_) => "ask the user to choose another with /model, or read the data itself",
        };
        vec![advice.into()]
    }
}
