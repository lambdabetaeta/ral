//! Log reading and line decoding failure facts.

use ral_core::data::datum::Datum;
use ral_core::fact::{Count, DecodeFailure, IoCause, JsonSyntaxFailure};

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum RecordReadFailure {
    Io(IoCause),
    NonTranscriptRecord,
    MissingLocusRecord {
        commit: Count,
        index: Count,
    },
    LocusSealMismatch(Count),
    LocusAgentMismatch {
        expected: Count,
        found: Count,
    },
    Line {
        commit: Count,
        cause: RecordLineFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum RecordLineFailure {
    JsonSyntax(JsonSyntaxFailure),
    InvalidEnvelope(DecodeFailure),
    SealMismatch { sealed: String, actual: String },
    InvalidRecords(DecodeFailure),
}

impl RecordReadFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Io(value) => value.to_string(),
            Self::NonTranscriptRecord => "a pointer named a non-transcript record: a turn's address no longer names the records it was measured over".into(),
            Self::MissingLocusRecord { commit, index } => format!(
                "a locus named record {index} of line {commit}, which holds fewer: the log at this path is no longer the file those byte ranges were measured in; it may be a copied session directory or an edited log"
            ),
            Self::LocusSealMismatch(commit) => format!(
                "line {commit} did not hash to the locus that named it: the log at this path is no longer the file those byte ranges were measured in; it may be a copied session directory or an edited log"
            ),
            Self::LocusAgentMismatch { expected, found } => format!(
                "a transcript pointer for agent {expected} names a record belonging to agent {found}"
            ),
            Self::Line { commit, cause } => format!("line {commit} {}", cause.describe()),
        }
    }
}

impl RecordLineFailure {
    pub(crate) fn describe(&self) -> String {
        const INTACT: &str = "the lines before it are intact, and nothing from it on can be read.";
        match self {
            Self::JsonSyntax(value) => format!(
                "is corrupt: it is not JSON ({value}), so the file was damaged or edited after it was written; {INTACT}"
            ),
            Self::InvalidEnvelope(value) => {
                format!(
                    "is not a commit this exarch writes ({value}): the file was damaged, or another version of exarch wrote it. This one can neither resume nor export this session."
                )
            }
            Self::SealMismatch { sealed, actual } => format!(
                "is corrupt: its commit hashes to {actual:?} but was sealed as {sealed:?}, so the file changed after it was written (edited by hand, or damaged on disk); {INTACT}"
            ),
            // Its seal holds, so an exarch wrote it as it is.
            Self::InvalidRecords(value) => format!(
                "was written by another version of exarch, and only that version can resume or export this session. This one does not read its records: {value}"
            ),
        }
    }
}
