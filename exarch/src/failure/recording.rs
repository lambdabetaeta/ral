//! Durable recording failure facts.

use ral_core::data::datum::Datum;
use ral_core::fact::IoCause;
use strum::IntoStaticStr;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum RecordingFailure {
    #[error(
        "the exarchate ended because record '{}' {} failed: {cause}",
        .record.escape_debug(),
        <&str>::from(*.stage)
    )]
    Recording {
        record: String,
        stage: RecordingStage,
        cause: IoCause,
    },
    #[error("{0}")]
    Refused(String),
    #[error("the agent has ended; recording is no longer permitted")]
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum RecordingStage {
    Append,
    Sync,
    InterruptedCallEvidenceRead,
}

impl RecordingFailure {
    pub(crate) fn advice(&self) -> Vec<String> {
        match self {
            Self::Recording { .. } => vec![
                "this session can record nothing more; its record keeps everything before the failure, so the exarchate can be resumed once the cause is fixed".into(),
            ],
            Self::Ended => Vec::new(),
            Self::Refused(_) => vec!["this is a bug in the live decision; no line was appended".into()],
        }
    }
}
