//! Log reading and line decoding failure facts.

use ral_core::data::datum::Datum;
use ral_core::fact::{Count, DecodeFailure, IoCause, JsonSyntaxFailure};
use thiserror::Error;

const INTACT: &str = "the lines before it are intact, and nothing from it on can be read.";

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum RecordReadFailure {
    #[error("{0}")]
    Io(IoCause),
    #[error(
        "a pointer named a non-transcript record: a turn's address no longer names the records it was measured over"
    )]
    NonTranscriptRecord,
    #[error(
        "a locus named record {index} of line {commit}, which holds fewer: the log at this path is no longer the file those byte ranges were measured in; it may be a copied session directory or an edited log"
    )]
    MissingLocusRecord { commit: Count, index: Count },
    #[error(
        "line {0} did not hash to the locus that named it: the log at this path is no longer the file those byte ranges were measured in; it may be a copied session directory or an edited log"
    )]
    LocusSealMismatch(Count),
    #[error("a transcript pointer for agent {expected} names a record belonging to agent {found}")]
    LocusAgentMismatch { expected: Count, found: Count },
    #[error("line {commit} {cause}")]
    Line {
        commit: Count,
        cause: RecordLineFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum RecordLineFailure {
    #[error(
        "is corrupt: it is not JSON ({0}), so the file was damaged or edited after it was written; {intact}",
        intact = INTACT
    )]
    JsonSyntax(JsonSyntaxFailure),
    #[error(
        "is not a commit this exarch writes ({0}): the file was damaged, or another version of exarch wrote it. This one can neither resume nor export this session."
    )]
    InvalidEnvelope(DecodeFailure),
    #[error(
        "is corrupt: its commit hashes to {actual:?} but was sealed as {sealed:?}, so the file changed after it was written (edited by hand, or damaged on disk); {intact}",
        intact = INTACT
    )]
    SealMismatch { sealed: String, actual: String },
    /// Its seal holds, so an exarch wrote it as it is.
    #[error(
        "was written by another version of exarch, and only that version can resume or export this session. This one does not read its records: {0}"
    )]
    InvalidRecords(DecodeFailure),
}
