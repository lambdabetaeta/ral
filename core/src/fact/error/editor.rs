//! Shared external-editor contract failures for `ral` and `exarch`.

use super::io::IoCause;
use super::shared::{Count, Utf8Failure};
use crate::{label, record, variant};
use std::fmt;
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum EditorVariable {
    Visual,
    Editor,
}
label!(EditorVariable);

impl EditorVariable {
    pub fn describe(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for EditorVariable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Visual => "VISUAL",
            Self::Editor => "EDITOR",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum EditorCommandCause {
    Nul,
    Unbalanced,
    NoProgram,
}
label!(EditorCommandCause);

impl EditorCommandCause {
    pub fn describe(&self) -> String {
        <&str>::from(*self).replace('-', " ")
    }
}

/// Why the variable chosen for an external editor names no runnable command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorCommandFailure {
    pub variable: EditorVariable,
    pub cause: EditorCommandCause,
}
record!(EditorCommandFailure {
    variable: "variable",
    cause: "cause",
});

impl EditorCommandFailure {
    pub fn describe(&self) -> String {
        let variable = self.variable;
        match self.cause {
            EditorCommandCause::Nul => format!("{variable} contains a NUL byte; remove it"),
            EditorCommandCause::Unbalanced => format!(
                "{variable} has an unmatched quote or a trailing backslash; \
                 it is split into words as a POSIX shell would, with nothing expanded"
            ),
            EditorCommandCause::NoProgram => {
                format!("{variable} names no program: its first word is empty")
            }
        }
    }

    pub fn advice(&self) -> Vec<String> {
        match self.cause {
            EditorCommandCause::Nul => vec!["remove it".into()],
            EditorCommandCause::Unbalanced => {
                vec!["it is split into words as a POSIX shell would, with nothing expanded".into()]
            }
            EditorCommandCause::NoProgram => Vec::new(),
        }
    }
}

impl fmt::Display for EditorCommandFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

impl std::error::Error for EditorCommandFailure {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DraftOperation {
    Write,
    Read,
}
label!(DraftOperation);

impl DraftOperation {
    pub fn describe(&self) -> String {
        <&str>::from(*self).replace('-', " ")
    }
}

/// Why a draft cannot cross the external editor's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftFailure {
    /// Over the draft byte limit: refused whole, never truncated.
    TooLarge {
        limit: Count,
    },
    Read(IoCause),
    Utf8(Utf8Failure),
}

variant!(DraftFailure {
    TooLarge { limit: "limit" }: "too-large",
    Read(IoCause): "read",
    Utf8(Utf8Failure): "utf8",
});

impl DraftFailure {
    pub fn describe(&self) -> String {
        match self {
            Self::TooLarge { limit } => {
                let bytes = limit.to_u64();
                let limit = if bytes.is_multiple_of(1 << 20) {
                    format!("{} MiB", bytes >> 20)
                } else {
                    format!("{bytes} bytes")
                };
                format!("the draft exceeds the {limit} limit")
            }
            Self::Read(value) => format!("could not read the draft: {}", value.describe()),
            Self::Utf8(value) => format!("the draft is not UTF-8: {}", value.describe()),
        }
    }
}

impl fmt::Display for DraftFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

impl std::error::Error for DraftFailure {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::FOValue;
    use crate::data::datum::{Datum as _, tag};
    use crate::fact::IoLeaf;

    #[test]
    fn editor_command_failure_round_trips_and_formats_full_sentences() {
        let cases = [
            (
                EditorVariable::Visual,
                EditorCommandCause::Nul,
                "VISUAL contains a NUL byte; remove it",
                vec!["remove it".to_owned()],
            ),
            (
                EditorVariable::Editor,
                EditorCommandCause::Unbalanced,
                "EDITOR has an unmatched quote or a trailing backslash; it is split into words as a POSIX shell would, with nothing expanded",
                vec![
                    "it is split into words as a POSIX shell would, with nothing expanded"
                        .to_owned(),
                ],
            ),
            (
                EditorVariable::Editor,
                EditorCommandCause::NoProgram,
                "EDITOR names no program: its first word is empty",
                Vec::new(),
            ),
        ];

        for (variable, cause, expected, advice) in cases {
            let failure = EditorCommandFailure { variable, cause };
            assert_eq!(failure.describe(), expected);
            assert_eq!(failure.to_string(), expected);
            assert_eq!(failure.advice(), advice);
            assert_eq!(
                EditorCommandFailure::decode(&failure.clone().encode()),
                Ok(failure)
            );
        }
    }

    #[test]
    fn draft_failure_too_large_uses_inline_struct_wire_shape_and_formats_limits() {
        let mib = DraftFailure::TooLarge {
            limit: (16_u64 << 20).into(),
        };
        let encoded = mib.clone().encode();
        assert_eq!(
            encoded,
            tag(
                "too-large",
                Some(FOValue::Map {
                    entries: vec![("limit".into(), Count::from_u64(16 << 20).encode())].into(),
                }),
            )
        );
        assert_eq!(DraftFailure::decode(&encoded), Ok(mib.clone()));
        assert_eq!(mib.describe(), "the draft exceeds the 16 MiB limit");
        assert_eq!(mib.to_string(), "the draft exceeds the 16 MiB limit");

        let exact_bytes = DraftFailure::TooLarge {
            limit: 42_u64.into(),
        };
        assert_eq!(
            exact_bytes.describe(),
            "the draft exceeds the 42 bytes limit"
        );

        for failure in [
            DraftFailure::Read(IoCause::new(IoLeaf::Torn)),
            DraftFailure::Utf8(Utf8Failure {
                valid_up_to: 3_u64.into(),
                error_len: Some(1_u64.into()),
            }),
        ] {
            assert_eq!(failure.to_string(), failure.describe());
            assert_eq!(DraftFailure::decode(&failure.clone().encode()), Ok(failure));
        }
    }
}
