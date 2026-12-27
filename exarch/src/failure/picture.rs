//! Why a picture is not shown.

use ral_core::fact::Count;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PictureFailure {
    Kind,
    Broken(String),
    Heavy(Count),
    Wide(Count),
    Small { side: Count, pixels: Count },
    Many(Count),
    Blind(String),
}

impl PictureFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Kind => "the file's bytes are neither PNG nor JPEG".into(),
            Self::Broken(why) => format!("the file does not decode: {why}"),
            Self::Heavy(limit) => format!("the file has more than {limit} bytes"),
            Self::Wide(limit) => format!("the picture has a side of more than {limit} pixels"),
            Self::Small { side, pixels } => format!(
                "the picture has a side of fewer than {side} pixels, or fewer than {pixels} in all"
            ),
            Self::Many(limit) => format!("this turn has looked at {limit} pictures already"),
            Self::Blind(model) => format!("{model} cannot see pictures"),
        }
    }

    pub(super) fn advice(&self) -> Vec<String> {
        let advice = match self {
            Self::Kind => "convert it to PNG, or draw it as one",
            Self::Broken(_) => "write the whole file before you call exarch-look",
            Self::Heavy(_) | Self::Wide(_) => "draw it smaller, or cut out the part that matters",
            Self::Small { .. } => "draw it larger",
            Self::Many(_) => {
                "call exarch-look on the others in your next turn, once you have seen these"
            }
            Self::Blind(_) => "ask the user to choose another with /model, or read the data itself",
        };
        vec![advice.into()]
    }
}
