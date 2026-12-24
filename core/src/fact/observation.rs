//! Audit records. The surface channel carries them under the `observed` tag.

use super::WorkerId;
use crate::data::datum::{Datum, UnsignedInt, exact_keys, field, record_map, tag, untag};
use crate::data::{Bytes, FOValue};
use crate::fact::{DecodeCause, DecodeFailure};
use crate::io::{Retained, Streams};
use crate::source::CallSite;
use crate::syntax::WriteMode;
use crate::ty::{Ty, Typed, closed_record};
use crate::{label, memoized_ty, record, variant};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use strum::{IntoStaticStr, VariantArray};

/// One fact observed as an effect happens: a command settled, a write committed, a
/// redirect read opened, a capability check decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub site: CallSite,
    /// Microseconds since the Unix epoch; equal to `end` at an instantaneous
    /// observation.
    pub start: i64,
    pub end: i64,
    /// The working directory in force when the effect began: what its relative
    /// arguments and paths are read against.
    pub dir: String,
    /// `USER` at the time of observing; `None` where nothing named one.
    pub principal: Option<String>,
    pub what: Observed,
}

record!(typed Observation {
    site: "site",
    start: "start",
    end: "end",
    dir: "dir",
    principal: "principal",
    what: "what",
});

/// The effect observed. A command's `origin` distinguishes foreground and detached spawns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    Command(Command),
    Write(Write),
    Read(Read),
    Grep(Grep),
    Check(Check),
    Worker(Worker),
    Act(Act),
}

variant!(typed Observed {
    Command(Command): "command",
    Write(Write): "write",
    Read(Read): "read",
    Grep(Grep): "grep",
    Check(Check): "check",
    Worker(Worker): "worker",
    Act(Act): "act",
});

/// Bytes captured for one command under `CapturePolicy::Bytes`, and the totals
/// written; empty and zero otherwise.
pub type AuditIo = Streams<Retained>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// Shown name first, then its arguments.
    pub argv: Vec<String>,
    pub status: u8,
    pub origin: CommandOrigin,
    /// Retained prefix and total bytes written; empty and 0 without byte capture.
    pub stdout: Bytes,
    pub stdout_total: u64,
    pub stderr: Bytes,
    pub stderr_total: u64,
    /// `Some` iff the outcome was a runtime error. The streams contain child output.
    pub error: Option<String>,
}

impl Command {
    pub fn new(
        shown: &str,
        args: impl IntoIterator<Item = String>,
        status: u8,
        origin: CommandOrigin,
        io: AuditIo,
        error: Option<String>,
    ) -> Self {
        Self {
            argv: std::iter::once(shown.to_string()).chain(args).collect(),
            status,
            origin,
            stdout: io.stdout.bytes.into(),
            stdout_total: io.stdout.total,
            stderr: io.stderr.bytes.into(),
            stderr_total: io.stderr.total,
            error,
        }
    }
}

impl Datum for Command {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("argv".into(), self.argv.encode()),
            ("status".into(), self.status.encode()),
            ("origin".into(), self.origin.encode()),
            ("stdout".into(), self.stdout.encode()),
            (
                "stdout-total".into(),
                UnsignedInt(self.stdout_total).encode(),
            ),
            ("stderr".into(), self.stderr.encode()),
            (
                "stderr-total".into(),
                UnsignedInt(self.stderr_total).encode(),
            ),
            ("error".into(), self.error.encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(
            v,
            &[
                "argv",
                "status",
                "origin",
                "stdout",
                "stdout-total",
                "stderr",
                "stderr-total",
                "error",
            ],
        )?;
        Ok(Self {
            argv: field(v, "argv")?,
            status: field(v, "status")?,
            origin: field(v, "origin")?,
            stdout: field(v, "stdout")?,
            stdout_total: field::<UnsignedInt<u64>>(v, "stdout-total")?.0,
            stderr: field(v, "stderr")?,
            stderr_total: field::<UnsignedInt<u64>>(v, "stderr-total")?.0,
            error: field(v, "error")?,
        })
    }
}

impl Typed for Command {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("argv", Vec::<String>::ty()),
            ("status", u8::ty()),
            ("origin", CommandOrigin::ty()),
            ("stdout", Bytes::ty()),
            ("stdout-total", UnsignedInt::<u64>::ty()),
            ("stderr", Bytes::ty()),
            ("stderr-total", UnsignedInt::<u64>::ty()),
            ("error", Option::<String>::ty()),
        ]))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    pub path: String,
    pub mode: WriteMode,
    pub outcome: WriteOutcome,
    /// What ral wrote: the target's whole content as the write left it, read
    /// through the handle it wrote to, never from the name, which a commit
    /// cannot assert on Unix.  Never a prefix: a card reads a write as the
    /// change it made, and half a side is not a change.
    pub new_bytes: Option<Bytes>,
    /// The target's whole content before the write, empty for a file that
    /// did not yet exist.  `None` means the before-image is *unknown* (a
    /// target too large to read whole), which is not the same fact and must
    /// not read as a creation.
    pub old_bytes: Option<Bytes>,
}

record!(typed Write {
    path: "path",
    mode: "mode",
    outcome: "outcome",
    new_bytes: "new-bytes",
    old_bytes: "old-bytes",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub path: String,
}

record!(typed Read { path: "path" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grep {
    pub scope: String,
    pub pattern: String,
}

record!(typed Grep {
    scope: "scope",
    pattern: "pattern",
});

/// A recorded capability check: the resource class judged and its detail.  The
/// decision is the resource's own, so no `Denied` deputy exists to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub resource: Resource,
    /// Per-resource detail, a nested map beside `resource` and `decision`.
    pub fields: BTreeMap<String, String>,
}

impl Check {
    pub fn new(resource: Resource, fields: BTreeMap<String, String>) -> Self {
        Self { resource, fields }
    }

    pub fn decision(&self) -> Decision {
        self.resource.decision()
    }
}

/// Resource, decision and detail, sorted; a record whose decision is not the
/// resource's own is refused.
impl Datum for Check {
    fn encode(self) -> FOValue {
        let decision = self.decision().encode();
        FOValue::Map {
            entries: vec![
                ("decision".into(), decision),
                ("fields".into(), self.fields.encode()),
                ("resource".into(), self.resource.encode()),
            ]
            .into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        crate::data::datum::exact_keys(v, &["resource", "decision", "fields"])?;
        let resource: Resource = field(v, "resource")?;
        let decision: Decision = field(v, "decision")?;
        if decision != resource.decision() {
            return Err(DecodeFailure::new(DecodeCause::CheckDecision {
                resource,
                decision,
            }));
        }
        Ok(Self::new(resource, field(v, "fields")?))
    }
}

impl Typed for Check {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("resource", Resource::ty()),
            ("decision", Decision::ty()),
            ("fields", BTreeMap::<String, String>::ty()),
        ]))
    }
}

/// The resource class a check judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Resource {
    Exec,
    Fs,
    Shell,
    Editor,
    Deputy,
}

label!(typed Resource);

impl Resource {
    /// An admitted check is never recorded; only a deputy is reported without
    /// being refused.
    pub fn decision(self) -> Decision {
        match self {
            Self::Exec | Self::Fs | Self::Shell | Self::Editor => Decision::Denied,
            Self::Deputy => Decision::Flagged,
        }
    }
}

/// Outcomes recorded for capability checks; admitted checks are omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum Decision {
    Denied,
    /// Reported, not enforced: `authority::policy::deputy_prefixes` names a confused
    /// deputy without refusing it, so the run continues either way.
    Flagged,
}

label!(typed Decision);

/// An admitted worker's birth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    pub id: WorkerId,
    pub title: String,
}

impl Datum for Worker {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("id".into(), UnsignedInt(self.id.0).encode()),
            ("title".into(), self.title.encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["id", "title"])?;
        Ok(Self {
            id: WorkerId(field::<UnsignedInt<u64>>(v, "id")?.0),
            title: field(v, "title")?,
        })
    }
}

impl Typed for Worker {
    fn ty() -> Ty {
        memoized_ty!(closed_record(&[
            ("id", UnsignedInt::<u64>::ty()),
            ("title", String::ty()),
        ]))
    }
}

/// A harness act, authored host-side at the arm where its outcome is known,
/// never by the engine.  `subject` is the agent name or schedule label a spawn
/// or nudge names; `None` for a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Act {
    pub verb: String,
    pub subject: Option<String>,
    pub payload: String,
    pub refused: bool,
}

record!(typed Act {
    verb: "verb",
    subject: "subject",
    payload: "payload",
    refused: "refused",
});

/// How a command was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum CommandOrigin {
    External,
    /// A background spawn: a born child's status is 0 by construction, not
    /// by observation, since nothing waits for it.
    Detached,
}

label!(typed CommandOrigin);

/// How a write settled, ordered from best to worst.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    IntoStaticStr,
    VariantArray,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "kebab-case")]
pub enum WriteOutcome {
    Committed,
    /// The body broke before an atomic `>` committed: its staged temp is
    /// discarded and the target left as it was.  A stream cannot abort.
    Aborted,
    /// The open never succeeded, or the atomic rename failed at commit.
    Failed,
}

label!(typed WriteOutcome);

impl Observation {
    /// The tag an observation carries on the surface channel.
    pub const SURFACE_TAG: &str = "observed";

    /// The record tagged for the surface channel, so a host dispatches on the
    /// tag alone.
    pub fn to_surface(self) -> FOValue {
        tag(Self::SURFACE_TAG, Some(self.encode()))
    }

    /// Inverse of [`Self::to_surface`]; `None` for any other surface event.
    pub fn from_surface(v: &FOValue) -> Option<Self> {
        match untag(v)? {
            (Self::SURFACE_TAG, Some(record)) => Self::decode(record).ok(),
            _ => None,
        }
    }
}
