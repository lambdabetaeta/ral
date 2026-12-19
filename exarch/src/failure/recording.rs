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
}
variant!(RecordingFailure {
    Recording { record: "record", stage: "stage", cause: "cause" }: "recording",
    CellPoisoned(Count): "cell-poisoned",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RecordingStage {
    Append,
    Sync,
    ReadEvidence,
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
                let operation = match stage {
                    RecordingStage::ReadEvidence => "interrupted-call evidence read",
                    _ => <&str>::from(*stage),
                };
                format!(
                    "session ended because {subject} {operation} failed: {}",
                    cause.describe()
                )
            }
            Self::CellPoisoned(agent) => {
                format!("session ended because agent {agent}'s state cell is poisoned")
            }
        }
    }

    pub(super) fn advice(&self) -> Vec<String> {
        match self {
            Self::Recording { stage: RecordingStage::ReadEvidence, .. } => vec![
                "no repair was recorded; fix the evidence read failure before resuming".into(),
            ],
            Self::Recording { .. } => vec![
                "this session can record nothing more; its record keeps everything before the failure, so the run can be resumed once the cause is fixed".into(),
            ],
            Self::CellPoisoned(_) => vec![
                "a thread panicked inside the agent's transaction, so its state may no longer match its log".into(),
                "resuming the run rebuilds its state from the log".into(),
            ],
        }
    }
}
