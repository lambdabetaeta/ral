//! File editing builtin failure facts.

use super::joined;
use ral_core::fact::Count;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum EditFailure {
    #[error("no edits given")]
    NoEdits,
    #[error("no line in {path:?} hashes to {hash:?}")]
    HashAbsent { path: String, hash: String },
    #[error(
        "hash {hash:?} matches multiple lines in {path:?}: {}",
        joined(lines, ", ")
    )]
    HashAmbiguous {
        path: String,
        hash: String,
        lines: Vec<Count>,
    },
    #[error("two edits name line {line} in {path:?}")]
    DuplicateTargetLine { path: String, line: Count },
    #[error("FROM must be non-empty")]
    EmptyFrom,
    #[error(
        "FROM matches {matches} times in {path:?}, first on {}; must match exactly once",
        on_lines(lines)
    )]
    MultipleLiteralMatches {
        path: String,
        matches: Count,
        /// Of the first few.
        lines: Vec<Count>,
    },
    #[error("FROM was not found in {path:?}{evidence}")]
    NoLiteralMatch { path: String, evidence: LiteralMiss },
}

/// Each ends the sentence that FROM was not found.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum LiteralMiss {
    #[error(", and FROM carries a literal backslash escape")]
    Escapes,
    #[error(
        ", but line {0} matches FROM's first non-empty line apart from the white space around it"
    )]
    Indentation(Count),
    #[error("")]
    Absent,
}

impl EditFailure {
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
                    "single-quoted ral strings are verbatim: write real newlines inside a raw #'…'# string, not literal backslash escapes"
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

fn on_lines(lines: &[Count]) -> String {
    let noun = if lines.len() == 1 { "line" } else { "lines" };
    format!("{noun} {}", joined(lines, ", "))
}
