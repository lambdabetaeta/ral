//! File editing builtin failure facts.

use ral_core::fact::Count;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditFailure {
    NoEdits,
    HashAbsent {
        path: String,
        hash: String,
    },
    HashAmbiguous {
        path: String,
        hash: String,
        lines: Vec<Count>,
    },
    DuplicateTargetLine {
        path: String,
        line: Count,
    },
    EmptyFrom,
    MultipleLiteralMatches {
        path: String,
        matches: Count,
        /// Of the first few.
        lines: Vec<Count>,
    },
    NoLiteralMatch {
        path: String,
        evidence: LiteralMiss,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LiteralMiss {
    Escapes,
    Indentation(Count),
    Absent,
}

impl EditFailure {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::NoEdits => "no edits given".into(),
            Self::HashAbsent { path, hash } => format!("no line in {path:?} hashes to {hash:?}"),
            Self::HashAmbiguous { path, hash, lines } => format!(
                "hash {hash:?} matches multiple lines in {path:?}: {}",
                lines
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::DuplicateTargetLine { path, line } => {
                format!("two edits name line {line} in {path:?}")
            }
            Self::EmptyFrom => "FROM must be non-empty".into(),
            Self::MultipleLiteralMatches {
                path,
                matches,
                lines,
            } => format!(
                "FROM matches {matches} times in {path:?}, first on {} {}; must match exactly once",
                if lines.len() == 1 { "line" } else { "lines" },
                lines
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::NoLiteralMatch { path, evidence } => match evidence {
                LiteralMiss::Escapes => {
                    format!(
                        "FROM was not found in {path:?}, and FROM carries a literal backslash escape"
                    )
                }
                LiteralMiss::Indentation(line) => format!(
                    "FROM was not found in {path:?}, but line {line} matches FROM's first non-empty line apart from leading whitespace"
                ),
                LiteralMiss::Absent => format!("FROM was not found in {path:?}"),
            },
        }
    }

    pub(super) fn advice(&self) -> Vec<String> {
        let advice = match self {
            Self::HashAbsent { .. } | Self::HashAmbiguous { .. } => {
                "re-read with view-hash/view-hash-around before editing; the witness may be stale"
            }
            Self::MultipleLiteralMatches { .. } => {
                "widen FROM with a neighbouring line to make it unique; to replace every match, use re-replace-all between from-string and to-string, noting that its pattern is a regex"
            }
            Self::NoLiteralMatch { evidence, .. } => match evidence {
                LiteralMiss::Escapes => {
                    "ral strings are verbatim: write real newlines inside a raw #'…'# string, not literal backslash escapes"
                }
                LiteralMiss::Indentation(_) => {
                    "copy the exact text, indentation included, from view-text-around"
                }
                LiteralMiss::Absent => {
                    "re-read the file with view-text-around before editing; it may already contain the intended text"
                }
            },
            Self::NoEdits => "pass a list of [hash: …, line: …] records",
            Self::DuplicateTargetLine { .. } | Self::EmptyFrom => return Vec::new(),
        };
        vec![advice.into()]
    }
}
