//! Log reading and line decoding failure facts.

use ral_core::fact::{Count, DecodeFailure, IoCause, JsonSyntaxFailure};
use ral_core::variant;

#[derive(Debug, Clone, PartialEq, Eq)]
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
variant!(RecordReadFailure {
    Io(IoCause): "io",
    NonTranscriptRecord: "non-transcript-record",
    MissingLocusRecord { commit: "commit", index: "index" }: "missing-locus-record",
    LocusSealMismatch(Count): "locus-seal-mismatch",
    LocusAgentMismatch { expected: "expected", found: "found" }: "locus-agent-mismatch",
    Line { commit: "commit", cause: "cause" }: "line",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordLineFailure {
    JsonSyntax(JsonSyntaxFailure),
    InvalidEnvelope(DecodeFailure),
    SealMismatch { sealed: String, actual: String },
    InvalidRecords(DecodeFailure),
}
variant!(RecordLineFailure {
    JsonSyntax(JsonSyntaxFailure): "json-syntax",
    InvalidEnvelope(DecodeFailure): "invalid-envelope",
    SealMismatch { sealed: "sealed", actual: "actual" }: "seal-mismatch",
    InvalidRecords(DecodeFailure): "invalid-records",
});

impl RecordReadFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Io(value) => value.describe(),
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
        const OLDER: &str = "was this session recorded by an older exarch? Older sessions can be neither resumed nor exported.";
        match self {
            Self::JsonSyntax(value) => format!(
                "is corrupt: it is not JSON ({}), so the file was damaged or edited after it was written; {INTACT}",
                value.describe()
            ),
            Self::InvalidEnvelope(value) => format!(
                "is not a commit this exarch writes ({}); {OLDER}",
                value.describe()
            ),
            Self::SealMismatch { sealed, actual } => format!(
                "is corrupt: its commit hashes to {actual:?} but was sealed as {sealed:?}, so the file changed after it was written (edited by hand, or damaged on disk); {INTACT}"
            ),
            Self::InvalidRecords(value) => format!(
                "holds records this exarch does not read ({}); {OLDER}",
                value.describe()
            ),
        }
    }
}
