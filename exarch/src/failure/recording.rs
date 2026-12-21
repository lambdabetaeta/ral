//! Durable recording failure facts.

use ral_core::fact::{Count, IoCause};
use ral_core::{label, variant};
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingFailure {
    Recording {
        record: Option<String>,
        stage: RecordingStage,
        cause: IoCause,
    },
    CellPoisoned(Count),
    Refused(String),
    Ended,
}
variant!(RecordingFailure {
    Recording { record: "record", stage: "stage", cause: "cause" }: "recording",
    CellPoisoned(Count): "cell-poisoned",
    Refused(String): "refused",
    Ended: "ended",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RecordingStage {
    Append,
    Sync,
    InterruptedCallEvidenceRead,
}
label!(RecordingStage);

impl RecordingFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Recording {
                record,
                stage,
                cause,
            } => {
                let subject = match record {
                    Some(path) => format!("record '{}'", path.escape_debug()),
                    None => "recording".into(),
                };
                format!(
                    "run ended because {subject} {} failed: {}",
                    <&str>::from(*stage),
                    cause.describe()
                )
            }
            Self::CellPoisoned(agent) => {
                format!("agent tree ended because agent {agent}'s state cell is poisoned")
            }
            Self::Refused(reason) => reason.clone(),
            Self::Ended => "the agent has ended; recording is no longer permitted".into(),
        }
    }

    pub(crate) fn advice(&self) -> Vec<String> {
        match self {
            Self::Recording { .. } => vec![
                "this session can record nothing more; its record keeps everything before the failure, so the run can be resumed once the cause is fixed".into(),
            ],
            Self::Ended => Vec::new(),
            Self::Refused(_) => vec!["this is a bug in the live decision; no line was appended".into()],
            Self::CellPoisoned(_) => vec![
                "a thread panicked inside the agent's transaction, so its state may no longer match its log".into(),
                "resuming the run rebuilds its state from the log".into(),
            ],
        }
    }
}
