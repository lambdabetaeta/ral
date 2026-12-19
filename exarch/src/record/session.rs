//! `AgentLog`: one session's handle onto `sessions/<n>/record.jsonl`.
//!
//! It sits over [`Context`], the model fold's authoritative in-memory
//! structure.  Mutations are this log's — each appends the record and
//! advances the fold on what was witnessed; queries are the [`Context`]'s
//! own, reached through [`AgentLog::context`].
//!
//! `tui::scrollback` folds the same log's `Display`/`Forensic` classes into the
//! scrollback.

use super::context::{
    Context, ContextStepFailure, Eviction, ItemKind, Linked, Span, checked_call_ids,
};
use super::inflight::{UNRUN_TOOL_CALL, check_dispatch, in_flight_answer};
use super::{
    AgentId, BlockId, Commit, Control, Cursor, Display, EditAuthority, Folds, Forensic, Locus,
    Mail, Model, NonEmpty, Post, QuiesceReason, RECORD, Record, Recorded, Role, Schedules,
    Selected, Seq, Started, ToolResult, Transcript, Unavailable, Verdict, Voice,
};
use crate::failure::{ContextFailure, ContextOperation, ExarchFailure, ProviderMessageRole};
use crate::provider::tools::RAL_TOOL;
use genai::chat::{ChatMessage, ChatRole};
use ral_core::error::Error;
use ral_core::fact::{IoOperation, IoSubject, Reason};
#[cfg(test)]
use ral_core::own::TestDir;
use ral_core::own::{Entry, OwnDir};
use ral_core::path::Kind;
use ral_core::protocol::RecordedGrants;
use std::path::Path;
use std::{fmt, io};

/// One line of one message that matched `` exarch-transcript `grep ``'s pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrepHit {
    /// The item the line lies in, by `(span, kind)` — the search walks item
    /// by item, so a hit names one outright.
    pub span: Span,
    pub kind: ItemKind,
    pub role: ChatRole,
    /// 1-based, within that message's searched text; a note is one line.
    pub line: usize,
    pub text: String,
}

/// `hits` is capped; `total` is the true count, so a model reading a large
/// one knows to narrow rather than to page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrepAnswer {
    pub hits: Vec<GrepHit>,
    pub total: usize,
}

/// `` exarch-transcript `read ``'s answer: one element per turn, in transcript
/// order, each naming whose turn it was.
#[derive(Clone, Debug)]
pub struct TranscriptTurn {
    pub turn: u64,
    pub role: Role,
    pub messages: Vec<TranscriptMessage>,
}

/// One [`genai::chat::ChatMessage`] as the model actually saw it, narrowed
/// to [`TranscriptPart`]s rather than the provider's raw content parts.
#[derive(Clone, Debug)]
pub struct TranscriptMessage {
    pub role: ChatRole,
    pub parts: Vec<TranscriptPart>,
}

/// One arm per [`genai::chat::ContentPart`] variant.
///
/// Holds only what a reader may usefully narrow into — never a serialization
/// of the provider's own struct. `ThoughtSignature` has no arm here: it
/// produces no part.
#[derive(Clone, Debug)]
pub enum TranscriptPart {
    Text(String),
    /// The ral tool call itself: `tool` is always `"ral"` and `source` the
    /// script that ran, when the call is exarch's one tool; for any other
    /// tool, `source` is empty and `keys` names its arguments instead of
    /// their values.
    Program {
        tool: String,
        source: String,
        keys: Vec<String>,
    },
    Result(String),
    Reasoning(String),
    /// Metadata only — a base64 payload is never something a reader can
    /// narrow into, so it never crosses this boundary.
    Binary {
        content_type: String,
        name: String,
        bytes: usize,
    },
    Custom {
        provider: String,
        model: String,
    },
}

/// What a resumed session picked up: its newest turn and the record's size.
#[derive(Clone, Copy, Debug)]
pub struct Resumed {
    pub turn: u64,
    pub bytes: u64,
}

/// One session's handle onto `sessions/<n>/record.jsonl`.
///
/// Carries the seam every fact authors through, and the model fold's
/// [`Context`] — the one authoritative in-memory structure, per
/// `dev/docs/plans/260814_one_seam_one_log.md`.
pub struct AgentLog {
    id: AgentId,
    dir: OwnDir,
    grants: RecordedGrants,
    #[cfg(test)]
    sessions_root: OwnDir,
    /// The directory a test's log has to itself, dropped with the log.
    #[cfg(test)]
    _scratch: Option<TestDir>,
    /// The model fold's own structure over `record.jsonl` — the type every
    /// query in this file answers from; advanced inline through
    /// [`Self::record_line`] after opening.
    context: Context,
    /// The one seam: every fact this log authors crosses here as a `Record` —
    /// appended to `sessions/<n>/record.jsonl` and published on whatever bus
    /// `Agent::couple` has attached, in that order, under one lock.
    seam: crate::record::Emitter,
}

/// Why a protocol mutation did not commit.
#[derive(Debug)]
pub enum Uncommitted {
    /// Refused as written: nothing was recorded and the session is usable.
    Refused(ContextFailure),
    /// The writer failed: the session has ended.
    Unavailable(Unavailable),
}

impl fmt::Display for Uncommitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) => f.write_str(&why.describe()),
            Self::Unavailable(failure) => failure.fmt(f),
        }
    }
}

impl std::error::Error for Uncommitted {}

impl From<Unavailable> for Uncommitted {
    fn from(failure: Unavailable) -> Self {
        Self::Unavailable(failure)
    }
}

/// What a `mnemon` child is forked with: its parent's turn table and evictions.
///
/// The table is turn by turn under the parent's own ids, each row carrying
/// the address that makes it readable whoever recorded it first.
pub struct Inherited {
    /// The parent's table at the fork, each row beside the address its
    /// transcript copy lies at.
    pub turns: Vec<Linked>,
    /// The parent's evictions: the child folds them in, so its context is
    /// the same projection the parent's was.
    pub evictions: Vec<Eviction>,
}

pub(crate) struct Opening<'a> {
    pub parent: Option<AgentId>,
    pub name: &'a str,
    pub returns: bool,
    pub selected: &'a Selected,
    pub system: &'a str,
    pub inherited: Option<Inherited>,
    pub grants: RecordedGrants,
}

impl AgentLog {
    /// Create a fresh session log with its opening records.
    pub(crate) fn create(
        sessions_root: &OwnDir,
        id: AgentId,
        opening: Opening<'_>,
    ) -> Result<(Self, Mail, Schedules, Model), Error> {
        let mut log = Self::open_fresh(sessions_root, id)?;
        let (mail, schedules, model) = log.open(opening)?;
        Ok((log, mail, schedules, model))
    }

    /// A root log in a directory of its own, deleted when the log is.
    ///
    /// A forked child lives inside that directory without owning it, so a test
    /// keeping a child must keep its root alive too.
    ///
    /// # Errors
    /// Returns `Err` if the directory or the session log cannot be created.
    #[cfg(test)]
    pub(crate) fn for_test(
        session_id: AgentId,
        model: &str,
    ) -> Result<(Self, Mail, Schedules, Model), Error> {
        let scratch = OwnDir::for_test("agent-log").map_err(|error| {
            Error::io(
                IoOperation::CreateDirectory,
                IoSubject::Unspecified,
                &error.into(),
            )
        })?;
        let selected = Selected::for_test(model);
        let (log, mail, schedules, model) = Self::create(
            &scratch,
            session_id,
            Opening {
                parent: None,
                name: "test",
                returns: false,
                selected: &selected,
                system: "",
                inherited: None,
                grants: RecordedGrants::default(),
            },
        )?;
        Ok((
            Self {
                _scratch: Some(scratch),
                ..log
            },
            mail,
            schedules,
            model,
        ))
    }

    /// Fold the context and the three control folds from `record.jsonl`,
    /// quiesce an unready context, and commit the resume line reconciling
    /// them, then `System` if it changed.
    ///
    /// A session recorded before `record.jsonl` existed cannot be resumed —
    /// an accepted loss named in
    /// `dev/docs/plans/260814_one_seam_one_log.md` — so a directory with no
    /// `record.jsonl` refuses cleanly rather than silently starting an empty
    /// session.
    ///
    /// # Errors
    /// Returns an error when the log is missing, malformed, foreign, or
    /// cannot be reopened after validation.
    pub fn reopen(
        sessions_root: &OwnDir,
        session_id: AgentId,
        selected: &Selected,
        returns: bool,
        system: &str,
        at_unix_ms: u64,
    ) -> io::Result<(Self, Mail, Schedules, Model)> {
        let dir = sessions_root.dir(&session_id.to_string())?;
        let record_path = dir.path().join(RECORD);
        if dir.stat(RECORD).is_none() {
            return Err(io::Error::other(format!(
                "cannot resume {}: no record.jsonl was found here; was this session started with an older exarch, or is {} the right directory to resume?",
                ral_core::path::shown(&record_path),
                dir
            )));
        }
        let (context, (mut mail, mut schedules, mut model)) =
            crate::record::context::resume(sessions_root, session_id).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot resume {}: {error}",
                        ral_core::path::shown(&record_path)
                    ),
                )
            })?;
        let grants = started_grants(&dir, &record_path)?;
        let seam = crate::record::Emitter::append_to(&dir)?;
        let mut resumed = Self {
            id: session_id,
            dir,
            grants,
            #[cfg(test)]
            sessions_root: sessions_root.clone(),
            #[cfg(test)]
            _scratch: None,
            context,
            seam,
        };
        if !resumed.context.is_ready() {
            resumed.quiesce(QuiesceReason::Restarted)?;
        }
        let pending: Vec<_> = mail.pending().collect();
        let mut line = NonEmpty::one(Control::SessionResumed {
            selected: selected.clone(),
            returns,
            at_unix_ms,
        });
        let withdrawn = if let Some(posts) = NonEmpty::collect(pending.iter().map(|&(id, _)| id)) {
            line.rest.push(Control::Withdrawn { posts });
            Some(withdrawn_note(
                &pending.iter().map(|&(_, post)| post).collect::<Vec<_>>(),
            ))
        } else {
            None
        };
        if let Some(job) = mail.job() {
            line.rest.push(Control::JobSettled {
                job,
                stopped: false,
            });
        }
        line.rest
            .extend(schedules.iter().map(|(label, _)| Control::Unscheduled {
                label: label.to_string(),
            }));
        drop(resumed.seam.commit_to(
            Folds {
                mail: &mut mail,
                schedules: &mut schedules,
                model: &mut model,
            },
            line,
            withdrawn.into_iter().collect(),
        )?);
        if *system != **resumed.context.system() {
            resumed.record_transcript(Transcript::System {
                text: system.to_string(),
            })?;
        }
        Ok((resumed, mail, schedules, model))
    }

    pub fn resumed_summary(&self) -> Resumed {
        let bytes = self.dir.stat(RECORD).map_or(0, |stat| stat.len);
        Resumed {
            turn: self.context.current_turn().unwrap_or(0),
            bytes,
        }
    }

    /// The record seam this session authors through — a cheap clone whoever
    /// couples a live bus, records a display record, or feeds the chopper
    /// takes for themselves.
    pub(crate) fn record_emitter(&self) -> crate::record::Emitter {
        self.seam.clone()
    }

    pub(crate) fn check_available(&self) -> Result<(), Unavailable> {
        self.seam.check_available()
    }

    pub fn id(&self) -> AgentId {
        self.id
    }

    pub fn grants(&self) -> &RecordedGrants {
        &self.grants
    }

    /// Every session directory under `sessions_root`, in id order.
    ///
    /// # Errors
    /// The directory cannot be read.
    pub(crate) fn session_ids(sessions_root: &OwnDir) -> io::Result<Vec<AgentId>> {
        let mut ids: Vec<AgentId> = sessions_root
            .list()?
            .into_iter()
            .filter_map(|Entry { name, stat }| {
                let id = name.parse().ok()?;
                (stat.kind == Kind::Dir).then_some(AgentId::new(id))
            })
            .collect();
        ids.sort_unstable();
        Ok(ids)
    }

    /// The human's children a resume reopens: sessions with no recorded parent
    /// and no `SessionClosed`, in id order, with their recorded names and grants.
    ///
    /// # Errors
    /// `sessions_root` exists but cannot be read, or a session's record
    /// cannot: one unreadable record is named rather than skipped, since
    /// skipping it would resume the others as if it had never been open.
    pub fn human_children(
        sessions_root: &OwnDir,
    ) -> io::Result<Vec<(AgentId, String, RecordedGrants)>> {
        Self::session_ids(sessions_root)?
            .into_iter()
            .filter_map(|id| {
                human_child(sessions_root, id)
                    .map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!(
                                "cannot read sessions/{id}/record.jsonl: {error}; move that session aside to resume the others?"
                            ),
                        )
                    })
                    .transpose()
                    .map(|found| found.map(|(name, grants)| (id, name, grants)))
            })
            .collect()
    }

    /// The per-session directory `<sessions_root>/<id>/`.
    pub fn dir(&self) -> &OwnDir {
        &self.dir
    }

    /// The run's `sessions/` directory this log's session is in, for a test that
    /// folds a child of it.
    #[cfg(test)]
    pub(crate) fn sessions_root(&self) -> &OwnDir {
        &self.sessions_root
    }

    /// The model fold this log advances: every query about the context is
    /// its own.
    pub(crate) fn context(&self) -> &Context {
        &self.context
    }

    /// Render the context for the next provider request.
    ///
    /// # Errors
    /// The session is not awaiting an assistant reply.
    pub fn render_messages(&self) -> Result<Vec<ChatMessage>, ContextFailure> {
        if !self.context.is_awaiting_assistant() {
            return Err(self
                .context
                .mutation_failure(ContextOperation::RenderRequest));
        }
        Ok(self.context.rendered())
    }

    /// The parent half of a `mnemon` fork: the link, which the child's fold
    /// reads back through its pointers.
    pub fn inherited_context(&self) -> Inherited {
        Inherited {
            turns: self.context.linked(),
            evictions: self.context.evictions(),
        }
    }

    /// One harness-authored message imported as a turn of this log's own —
    /// the resume note, which inherits nothing and links to no one.
    ///
    /// # Errors
    /// Refused as not ready (`Refused`), or the writer failed (`Unavailable`).
    pub fn import_note(&mut self, message: ChatMessage) -> Result<(), Uncommitted> {
        if !self.context.is_ready() {
            return Err(Uncommitted::Refused(
                self.context.mutation_failure(ContextOperation::Import),
            ));
        }
        let turn = self.context.next_id();
        self.record_transcript(Transcript::Import { turn, message })
            .map_err(Uncommitted::from)
    }

    pub(crate) fn set_system(&mut self, text: String) -> Result<(), Unavailable> {
        self.record_transcript(Transcript::System { text })
    }

    // ── Transcript mutations ────────────────────────────────────────────────

    /// Commit a top-level user prompt, opening a turn of its own — or
    /// extending the turn `continues` names, where that prompt is still the
    /// live one. Only the model reads `preface`.
    ///
    /// # Errors
    /// Refused as mid-turn (`Refused`), or the writer failed (`Unavailable`).
    pub fn append_user(
        &mut self,
        text: String,
        continues: Option<u64>,
        voice: Voice,
        preface: Option<String>,
    ) -> Result<(), Uncommitted> {
        if !self.context.is_ready() {
            return Err(Uncommitted::Refused(
                self.context.mutation_failure(ContextOperation::AcceptUser),
            ));
        }
        // A continuation is honoured only while the turn it names is in the
        // context and is the prompt it answers.
        let record = if continues.is_some_and(|id| self.context.live_prompt() == Some(id)) {
            Transcript::Steering {
                text,
                voice,
                preface,
            }
        } else {
            Transcript::UserPrompt {
                turn: self.context.next_id(),
                text,
                voice,
                preface,
            }
        };
        self.record_transcript(record).map_err(Uncommitted::from)
    }

    /// Append a user message between a complete tool-result batch and the next
    /// provider request — the only mid-turn user ingress there is.  One record
    /// per message, so a run of arrivals keeps the order it was typed in; the
    /// provider reads consecutive user messages as one turn. Only the model
    /// reads `preface`.
    ///
    /// # Errors
    /// Refused as incomplete or turnless (`Refused`), or the writer failed (`Unavailable`).
    pub fn append_steering(
        &mut self,
        text: String,
        voice: Voice,
        preface: Option<String>,
    ) -> Result<(), Uncommitted> {
        if !self.context.is_awaiting_assistant() {
            return Err(Uncommitted::Refused(
                self.context
                    .mutation_failure(ContextOperation::AcceptSteering),
            ));
        }
        if self.context.unclosed_turn().is_none() {
            return Err(Uncommitted::Refused(ContextFailure::SteeringWithoutTurn));
        }
        self.record_transcript(Transcript::Steering {
            text,
            voice,
            preface,
        })
        .map_err(Uncommitted::from)
    }

    /// Commit an assistant reply, moving the turn on to await tool results
    /// or — when no tools were called — back to a ready boundary.
    ///
    /// # Errors
    /// Refused for an unexpected message, wrong role or invalid call ids, or
    /// the writer failed (`Unavailable`).
    pub fn append_assistant(
        &mut self,
        message: ChatMessage,
        stop_reason: Option<String>,
    ) -> Result<(), Uncommitted> {
        if !self.context.is_awaiting_assistant() {
            return Err(Uncommitted::Refused(
                self.context
                    .mutation_failure(ContextOperation::AppendAssistant),
            ));
        }
        if message.role != ChatRole::Assistant {
            return Err(Uncommitted::Refused(ContextFailure::AssistantRole(
                match message.role {
                    ChatRole::System => ProviderMessageRole::System,
                    ChatRole::User => ProviderMessageRole::User,
                    ChatRole::Assistant => ProviderMessageRole::Assistant,
                    ChatRole::Tool => ProviderMessageRole::Tool,
                },
            )));
        }
        drop(checked_call_ids(&message).map_err(Uncommitted::Refused)?);
        let turn = self.context.next_id();
        self.record_transcript(Transcript::AssistantMessage {
            turn,
            message,
            stop_reason,
        })
        .map_err(Uncommitted::from)
    }

    /// Record and sync the next call before entering the shell (S2).
    pub(crate) fn begin_tool_call(
        &mut self,
        id: String,
        cmd: String,
        intent: String,
    ) -> Result<(), Uncommitted> {
        self.undispatched_call(&id, ContextOperation::DispatchCall)?;
        drop(self.record_line(NonEmpty {
            first: Transcript::ToolDispatched { id }.into(),
            rest: vec![Display::ToolCall {
                tool: RAL_TOOL.into(),
                cmd,
                summary: Some(intent),
            }
            .into()],
        })?);
        self.seam.sync().map_err(Uncommitted::from)
    }

    /// Commit the shell call's result and its verdict together.
    pub(crate) fn complete_tool_call(
        &mut self,
        result: ToolResult,
        failed: bool,
    ) -> Result<(), Uncommitted> {
        let operation = ContextOperation::CompleteCall;
        let dispatch = self
            .context
            .in_flight()
            .ok_or_else(|| Uncommitted::Refused(self.context.mutation_failure(operation)))?;
        self.next_call(&result.id, operation)?;
        self.record_line(completion(dispatch, result, failed))
            .map(drop)
            .map_err(Uncommitted::from)
    }

    /// Answer the next call without dispatching it to the shell.
    pub(crate) fn answer_call(
        &mut self,
        shown: Record,
        result: ToolResult,
    ) -> Result<(), Uncommitted> {
        assert!(
            matches!(shown, Record::Display(_) | Record::Forensic(_)),
            "a call's display must be Display or Forensic"
        );
        self.undispatched_call(&result.id, ContextOperation::AnswerCall)?;
        self.record_line(NonEmpty {
            first: shown,
            rest: vec![Transcript::ToolResult(result).into()],
        })
        .map(drop)
        .map_err(Uncommitted::from)
    }

    /// Record the owed answers and the cancellation or reply marker on one line.
    ///
    /// # Errors
    /// The writer is unavailable, the evidence cannot be read, or the append fails.
    /// # Panics
    /// The context reports a dispatch with no pending call.
    pub fn quiesce(&mut self, reason: QuiesceReason) -> Result<(), Unavailable> {
        self.check_available()?;
        let mut pending = self.context.pending_calls();
        let mut records = Vec::new();
        if let Some(dispatch) = self.context.in_flight() {
            let id = pending
                .next()
                .expect("a dispatch belongs to the front call");
            let content =
                self.interrupted_answer(dispatch, matches!(reason, QuiesceReason::Restarted))?;
            records.extend(completion(
                dispatch,
                ToolResult {
                    id: id.into(),
                    content,
                },
                true,
            ));
        }
        let (engine, marker) = match reason {
            QuiesceReason::Cancelled => (None, Some(Forensic::Cancelled.into())),
            QuiesceReason::Replied
                if self.context.is_awaiting_assistant() || !self.context.is_ready() =>
            {
                let reply = Transcript::AssistantMessage {
                    turn: self.context.next_id(),
                    message: ChatMessage::assistant(
                        "[EXARCH // Deliberation ended: replied to parent.]",
                    ),
                    stop_reason: Some("replied".into()),
                };
                (None, Some(reply.into()))
            }
            QuiesceReason::Engine(text) => (Some(text), None),
            QuiesceReason::Aborted | QuiesceReason::Replied | QuiesceReason::Restarted => {
                (None, None)
            }
        };
        let unrun = engine.as_deref().unwrap_or(UNRUN_TOOL_CALL);
        records.extend(
            pending
                .map(|id| {
                    Record::from(Transcript::ToolResult(ToolResult {
                        id: id.into(),
                        content: unrun.into(),
                    }))
                })
                .chain(marker),
        );
        if let Some(line) = NonEmpty::collect(records) {
            drop(self.record_line(line)?);
        }
        Ok(())
    }

    /// Take the run `span` out of the context, leaving one eviction standing
    /// for it with `note`. Its row on screen is the caller's to author.
    ///
    /// # Errors
    /// Refused as an invalid cut (`Refused`), or the writer failed (`Unavailable`).
    pub fn evict(
        &mut self,
        span: Span,
        note: Option<String>,
        by: EditAuthority,
    ) -> Result<(), Uncommitted> {
        self.context
            .resolve_cut(span)
            .map_err(Uncommitted::Refused)?;
        self.record_transcript(Transcript::Evicted(Eviction { span, note, by }))
            .map_err(Uncommitted::from)
    }

    /// `/rewind`: turn `anchor` and every turn after it are withdrawn from
    /// the context, and stay readable in the transcript. Its row on screen is
    /// the caller's to author.
    ///
    /// # Errors
    /// Refused as an invalid anchor (`Refused`), or the writer failed (`Unavailable`).
    pub fn rewind(&mut self, anchor: u64) -> Result<(), Uncommitted> {
        self.context
            .rewindable(anchor)
            .map_err(Uncommitted::Refused)?;
        self.record_transcript(Transcript::Rewound { anchor })
            .map_err(Uncommitted::from)
    }

    /// Preflight `/clear` before preparing its replacement engine.
    ///
    /// # Errors
    /// Refused as not ready (`Refused`), or the writer failed (`Unavailable`).
    pub(crate) fn prepare_clear(&self) -> Result<(), Uncommitted> {
        self.seam.check_available()?;
        if !self.context.is_ready() {
            return Err(Uncommitted::Refused(
                self.context.mutation_failure(ContextOperation::Clear),
            ));
        }
        Ok(())
    }

    /// `/clear`: withdraw every turn; the transcript and system prompt stay.
    ///
    /// # Errors
    /// Refused as not ready (`Refused`), or the writer failed (`Unavailable`).
    pub(crate) fn clear(&mut self) -> Result<(), Uncommitted> {
        self.prepare_clear()?;
        self.record_transcript(Transcript::Cleared)
            .map_err(Uncommitted::from)
    }

    // ── Internal helpers ──────────────────────────────────────────────────

    fn next_call(&self, id: &str, operation: ContextOperation) -> Result<(), Uncommitted> {
        match self.context.pending_calls().next() {
            Some(next) if next == id => Ok(()),
            Some(next) => Err(Uncommitted::Refused(ContextFailure::NotNextCall {
                next: next.into(),
                got: id.into(),
            })),
            None => Err(Uncommitted::Refused(
                self.context.mutation_failure(operation),
            )),
        }
    }

    fn undispatched_call(&self, id: &str, operation: ContextOperation) -> Result<(), Uncommitted> {
        if self.context.in_flight().is_some() {
            return Err(Uncommitted::Refused(
                self.context.mutation_failure(operation),
            ));
        }
        self.next_call(id, operation)
    }

    fn interrupted_answer(&self, dispatch: &Locus, restarted: bool) -> Result<String, Unavailable> {
        let read = || {
            let (_, _, mut commits) = self.seam.reader().since(Some(Cursor::before(dispatch)))?;
            let line = commits.next().transpose()?;
            check_dispatch(dispatch, line.as_ref())?;
            in_flight_answer(commits, restarted)
        };
        read().map_err(|error| self.seam.fail(error))
    }

    fn open_fresh(sessions_root: &OwnDir, session_id: AgentId) -> Result<Self, Error> {
        let name = session_id.to_string();
        let path = sessions_root.path().join(&name);
        sessions_root.remove(&name).map_err(|error| {
            Error::io(
                IoOperation::Write,
                IoSubject::Path(ral_core::text::quote_native(path.as_os_str())),
                &error.into(),
            )
        })?;
        let dir = sessions_root.make_dir(&name).map_err(|error| {
            Error::io(
                IoOperation::CreateDirectory,
                IoSubject::Path(ral_core::text::quote_native(path.as_os_str())),
                &error.into(),
            )
        })?;
        sessions_root.sync().map_err(|error| {
            Error::io(
                IoOperation::Sync,
                IoSubject::Path(ral_core::text::quote_native(
                    sessions_root.path().as_os_str(),
                )),
                &error.into(),
            )
        })?;
        let seam = crate::record::Emitter::create(&dir).map_err(|error| {
            Error::io(
                IoOperation::CreateFile,
                IoSubject::HostFile(ral_core::path::shown(dir.path().join(RECORD))),
                &error,
            )
        })?;
        Ok(Self {
            id: session_id,
            dir,
            grants: RecordedGrants::default(),
            context: Context::new(session_id, sessions_root.clone()),
            #[cfg(test)]
            sessions_root: sessions_root.clone(),
            #[cfg(test)]
            _scratch: None,
            seam,
        })
    }

    /// A log's opening, in one fixed order: `SessionStarted`, the link where
    /// there is one, then the system prompt.
    fn open(
        &mut self,
        Opening {
            parent,
            name,
            returns,
            selected,
            system,
            inherited,
            grants,
        }: Opening<'_>,
    ) -> Result<(Mail, Schedules, Model), Error> {
        self.grants = grants.clone();
        let folds = self
            .seam
            .begin(Started {
                session_id: self.id,
                name: name.to_string(),
                parent,
                returns,
                selected: selected.clone(),
                log_dir: self.dir.path().to_path_buf(),
                at_unix_ms: crate::app::now_unix_ms(),
                grants,
            })
            .map_err(|failure| recording_error(&failure))?;
        if let Some(Inherited { turns, evictions }) = inherited {
            let (locus, at_unix_ms, record) = self
                .seam
                .emit(Transcript::Inherited { turns, evictions })
                .map_err(|failure| recording_error(&failure))?
                .into_parts();
            let Record::Transcript(link) = record else {
                unreachable!("the emitter returns the record it appended")
            };
            self.context
                .step_transcript(Recorded::new(locus, at_unix_ms, link))
                .map_err(|failure| match failure {
                    ContextStepFailure::ReadBack(cause) => {
                        Error::new(Reason::host(&ExarchFailure::Context(cause)))
                    }
                    ContextStepFailure::Foreign(foreign) => {
                        unreachable!("model fold refused a live opening: {}", foreign.reason)
                    }
                })?;
        }
        self.record_transcript(Transcript::System {
            text: system.to_string(),
        })
        .map_err(|failure| recording_error(&failure))?;
        Ok(folds)
    }

    fn record_transcript(&mut self, record: Transcript) -> Result<(), Unavailable> {
        self.record_line(NonEmpty::one(record.into())).map(drop)
    }

    fn record_line(&mut self, records: NonEmpty<Record>) -> Result<Commit, Unavailable> {
        let commit = self.seam.commit(records)?;
        for witness in commit.records().iter().filter_map(transcript_witness) {
            self.context.step_live(witness).unwrap_or_else(|foreign| {
                unreachable!("model fold refused a live record: {}", foreign.reason)
            });
        }
        Ok(commit)
    }
}

fn transcript_witness(record: &Recorded<Record>) -> Option<Recorded<Transcript>> {
    let Record::Transcript(value) = record.value() else {
        return None;
    };
    Some(record.with_value(value.clone()))
}

fn completion(dispatch: &Locus, result: ToolResult, failed: bool) -> NonEmpty<Record> {
    let call = BlockId::new(Seq::new(dispatch.seq().commit(), 1));
    let verdict = Verdict::of(&result.content, failed);
    NonEmpty {
        first: Transcript::ToolResult(result).into(),
        rest: vec![Display::Verdict { call, verdict }.into()],
    }
}

fn recording_error(failure: &Unavailable) -> Error {
    Error::new(Reason::host(&ExarchFailure::Recording(failure.failure())))
}

/// What a restart tells the log about the inputs it withdrew unread.
fn withdrawn_note(pending: &[&Post]) -> Forensic {
    let descriptions = pending
        .iter()
        .map(|post| {
            let line: String = post
                .text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(80)
                .collect();
            format!("{}: {line}", post.voice_word())
        })
        .collect::<Vec<_>>()
        .join("; ");
    Forensic::SystemNote {
        text: format!(
            "the restart withdrew {} queued input(s) no one had read: {descriptions}",
            pending.len()
        ),
    }
}

fn started_grants(dir: &OwnDir, record_path: &Path) -> io::Result<RecordedGrants> {
    let mut records = super::log::Log::read(dir.open(RECORD)?, record_path)?;
    let Some(head) = records.next().transpose()? else {
        return Err(io::Error::other(format!(
            "cannot resume {}: no complete session records were found; is the file truncated?",
            ral_core::path::shown(record_path)
        )));
    };
    let Record::Control(Control::SessionStarted(started)) = head.value() else {
        return Err(io::Error::other(format!(
            "cannot resume {}: the first record is not SessionStarted",
            ral_core::path::shown(record_path)
        )));
    };
    Ok(started.grants.clone())
}

/// The name session `id`'s record was opened under if it heads a root and was
/// never closed.  A directory with no record is no session, hence not live.
///
/// # Errors
/// The record exists but cannot be opened, or holds a line that is not a
/// record.
fn human_child(sessions: &OwnDir, id: AgentId) -> io::Result<Option<(String, RecordedGrants)>> {
    let opened = sessions
        .dir(&id.to_string())
        .and_then(|session| session.open(RECORD).map(|file| (session, file)));
    let (session, file) = match opened {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        opened => opened?,
    };
    let len = file.metadata()?.len();
    let mut records = super::log::Log::read(file, &session.path().join(RECORD))?;
    let Some(head) = records.next().transpose()? else {
        return if len == 0 {
            Ok(None)
        } else {
            Err(io::Error::other(
                "no complete session head was found; the record is damaged or truncated",
            ))
        };
    };
    let Record::Control(Control::SessionStarted(Started {
        parent: None,
        name,
        grants,
        ..
    })) = head.value()
    else {
        return Ok(None);
    };
    for r in records {
        if matches!(r?.value(), Record::Forensic(Forensic::SessionClosed)) {
            return Ok(None);
        }
    }
    Ok(Some((name.clone(), grants.clone())))
}

/// The four spellings a role crosses under, whether as a message's tag, a
/// grep hit's `Str`, or the subject of a refusal.
pub(crate) fn role_label(role: &ChatRole) -> &'static str {
    match role {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Tool => "tool",
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[allow(
    unused_results,
    clippy::wildcard_enum_match_arm,
    reason = "[test] fixtures discard what they do not assert on"
)]
mod tests;
