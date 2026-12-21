//! One agent's authoring handle and its owner-local transcript fold.

use super::context::{
    Context, Eviction, ItemKind, Linked, Seeds, Span, checked_call_ids, read_seeds,
};
use super::inflight::{UNRUN_TOOL_CALL, evidence};
use super::{
    AgentId, BlockId, Commit, Display, EditAuthority, Emitter, Forensic, Locus, NonEmpty,
    QuiesceReason, RECORD, Record, Recorded, Role, Seq, Started, ToolResult, Transcript,
    Unavailable, Verdict, Voice,
};
use crate::failure::{ContextFailure, ContextOperation, ProviderMessageRole};
use crate::provider::tools::RAL_TOOL;
use genai::chat::{ChatMessage, ChatRole};
use ral_core::own::OwnDir;
use ral_core::process::ScopeNode;
use ral_core::protocol::RecordedGrants;
use std::collections::BTreeMap;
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

pub struct AgentLog {
    grants: RecordedGrants,
    context: Context,
    seam: Emitter,
    #[cfg(test)]
    fixture: Option<(ral_core::own::TestDir, ScopeNode)>,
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inherited {
    /// The parent's table at the fork, each row beside the address its
    /// transcript copy lies at.
    pub turns: Vec<Linked>,
    /// The parent's evictions: the child folds them in, so its context is
    /// the same projection the parent's was.
    pub evictions: Vec<Eviction>,
}

pub(crate) type InheritanceSeeds = Seeds;

impl AgentLog {
    pub(crate) fn born(
        seam: Emitter,
        run_dir: &OwnDir,
        started: &Started,
        commit: &Commit,
        seeds: Option<InheritanceSeeds>,
    ) -> Self {
        let context = Context::new(commit.agent(), run_dir.clone());
        let mut log = Self::recovered(seam, started, context);
        log.advance_with(commit, seeds);
        log
    }

    pub(crate) fn recovered(seam: Emitter, started: &Started, context: Context) -> Self {
        Self {
            grants: started.grants.clone(),
            context,
            seam,
            #[cfg(test)]
            fixture: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(id: AgentId, model: &str) -> io::Result<(Self, super::ControlState)> {
        use super::{Control, Group, Lineage, Post, RunLog, Selected, Sender, Verb, judge};
        let dir = OwnDir::for_test("agent-log")?;
        let root = ral_core::process::SessionScope::default();
        let home = root.child();
        let mut started = Started {
            lineage: Lineage::Found { resumable: true },
            name: "test".into(),
            selected: Selected::for_test(model),
            grants: RecordedGrants::default(),
        };
        let (run, mut state, mut commit) = RunLog::found(
            &dir,
            &root,
            Box::new(TestSink),
            started.clone(),
            String::new(),
        )?;
        let owner = AgentId::new(0);
        if id != owner {
            started.lineage = Lineage::New { actor: owner };
            started.name = format!("test-{id}");
            let actor = run.emitter(owner);
            let command = actor.commit_to(
                &mut state,
                NonEmpty::one(Control::Posted(Post {
                    sender: Sender::Command(Verb::New { name: None }),
                    text: "/new".into(),
                })),
                Vec::new(),
            )?;
            let line = judge::hatch(
                owner,
                id,
                started.clone(),
                super::PostId::of(&command),
                None,
                String::new(),
                Vec::new(),
            );
            let mut born = run.commit_with(NonEmpty {
                first: Group::Steps {
                    agent: owner,
                    state: &mut state,
                    records: line.first.1,
                },
                rest: line
                    .rest
                    .into_iter()
                    .map(|(agent, records)| Group::Born {
                        agent,
                        records,
                        inherited_from: None,
                    })
                    .collect(),
            })?;
            let (child, control) = born.pop().expect("newborn slice");
            state = control.expect("newborn state");
            commit = child;
            run.sync_through(commit.number())?;
        }
        let seam = run.emitter(id);
        seam.attach(started.name.clone(), None, None, &home)?;
        let mut log = Self::born(seam, &dir, &started, &commit, None);
        log.fixture = Some((dir, home));
        Ok((log, state))
    }

    #[cfg(test)]
    fn begin_for_test(
        &mut self,
        id: String,
        cmd: String,
        intent: String,
    ) -> Result<(), Uncommitted> {
        let home = self
            .fixture
            .as_ref()
            .expect("fixture owns its attached home")
            .1
            .clone();
        self.begin_tool_call(id, cmd, intent, &home)
    }

    pub(crate) fn seam(&self) -> &Emitter {
        &self.seam
    }

    pub(crate) fn check_available(&self) -> Result<(), Unavailable> {
        self.seam.check_available()
    }

    pub fn id(&self) -> AgentId {
        self.seam.reader().agent()
    }

    pub fn grants(&self) -> &RecordedGrants {
        &self.grants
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

    pub(crate) fn prepare_inheritance(&self) -> Result<(Inherited, InheritanceSeeds), Unavailable> {
        let snapshot = Inherited {
            turns: self.context.linked(),
            evictions: self.context.evictions(),
        };
        let seeds = read_seeds(self.context.run_dir(), &snapshot.turns)
            .map_err(|cause| self.seam.fail(io::Error::other(cause.describe())))?;
        Ok((snapshot, seeds))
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
        scope: &ScopeNode,
    ) -> Result<(), Uncommitted> {
        self.expect_call(&id, ContextOperation::DispatchCall, false)?;
        let line = self.record_line(NonEmpty {
            first: Transcript::ToolDispatched { id }.into(),
            rest: vec![
                Display::ToolCall {
                    tool: RAL_TOOL.into(),
                    cmd,
                    summary: Some(intent),
                }
                .into(),
            ],
        })?;
        self.seam.run().sync_through(line.number())?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::DispatchSynced);
        self.seam.admit(scope).map_err(Uncommitted::from)
    }

    /// Commit the shell call's result and its verdict together.
    pub(crate) fn complete_tool_call(
        &mut self,
        result: ToolResult,
        failed: bool,
    ) -> Result<(), Uncommitted> {
        self.expect_call(&result.id, ContextOperation::CompleteCall, true)?;
        let dispatch = self
            .context
            .in_flight()
            .expect("a dispatched call is in flight");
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
        self.expect_call(&result.id, ContextOperation::AnswerCall, false)?;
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
        let answer = self
            .context
            .in_flight()
            .map(|dispatch| {
                self.interrupted_answer(dispatch, matches!(reason, QuiesceReason::Restarted))
            })
            .transpose()?;
        if let Some(line) = quiesce_rows(&self.context, reason, answer) {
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

    // ── Internal helpers ──────────────────────────────────────────────────

    /// Refuse unless `id` is the next call to answer and its dispatch is
    /// recorded exactly when `dispatched`.
    fn expect_call(
        &self,
        id: &str,
        operation: ContextOperation,
        dispatched: bool,
    ) -> Result<(), Uncommitted> {
        let refused = |failure| Err(Uncommitted::Refused(failure));
        if self.context.in_flight().is_some() != dispatched {
            return refused(self.context.mutation_failure(operation));
        }
        match self.context.pending_calls().next() {
            Some(next) if next == id => Ok(()),
            Some(next) => refused(ContextFailure::NotNextCall {
                next: next.into(),
                got: id.into(),
            }),
            None => refused(self.context.mutation_failure(operation)),
        }
    }

    fn interrupted_answer(&self, dispatch: &Locus, restarted: bool) -> Result<String, Unavailable> {
        let end = self.seam.run().written()?;
        let dir = self.context.run_dir();
        let path = dir.path().join(RECORD);
        let read = || {
            let mut file = dir.open(RECORD)?;
            let mut answers = evidence(
                &mut file,
                &path,
                end,
                &BTreeMap::from([(self.id(), dispatch.clone())]),
                restarted,
            )?;
            answers
                .remove(&self.id())
                .ok_or_else(|| io::Error::other("no evidence answer for the dispatched call"))
        };
        read().map_err(|error| self.seam.fail(error))
    }

    fn record_transcript(&mut self, record: Transcript) -> Result<(), Unavailable> {
        self.record_line(NonEmpty::one(record.into())).map(drop)
    }

    /// Commit a prepared line and advance the context over its transcript.
    pub(crate) fn record_line(&mut self, records: NonEmpty<Record>) -> Result<Commit, Unavailable> {
        let agent = self.id();
        let group = super::Group::Rows { agent, records };
        let mut slices = self.seam.run().commit_with_context(
            NonEmpty::one(group),
            None,
            (agent, &self.context),
        )?;
        let (commit, _) = slices.pop().expect("one transcript owner");
        self.advance(&commit);
        Ok(commit)
    }

    /// Advance over a committed line whose transcript was checked before append.
    pub(crate) fn advance(&mut self, commit: &Commit) {
        self.advance_with(commit, None);
    }

    fn advance_with(&mut self, commit: &Commit, seeds: Option<InheritanceSeeds>) {
        assert_eq!(
            commit.agent(),
            self.id(),
            "only the owning agent's slice advances its context"
        );
        fold_transcripts(&mut self.context, commit.records(), seeds)
            .unwrap_or_else(|why| panic!("model fold refused a live record: {why}"));
    }
}

pub(super) fn fold_transcripts<'a>(
    context: &mut Context,
    records: impl IntoIterator<Item = &'a Recorded<Record>>,
    mut seeds: Option<InheritanceSeeds>,
) -> Result<(), super::Refusal> {
    for record in records.into_iter().filter_map(transcript_witness) {
        let seq = record.locus().seq();
        let seeds = matches!(record.value(), Transcript::Inherited { .. })
            .then(|| seeds.take())
            .flatten();
        context
            .step_transcript(record, seeds)
            .map_err(|reason| super::Refusal::at(seq, reason))?;
    }
    Ok(())
}

fn transcript_witness(record: &Recorded<Record>) -> Option<Recorded<Transcript>> {
    let Record::Transcript(value) = record.value() else {
        return None;
    };
    Some(record.with_value(value.clone()))
}

fn completion(dispatch: &Locus, result: ToolResult, failed: bool) -> NonEmpty<Record> {
    let seq = dispatch.seq();
    let call = BlockId::new(Seq::new(seq.commit(), seq.index() + 1));
    let verdict = Verdict::of(&result.content, failed);
    NonEmpty {
        first: Transcript::ToolResult(result).into(),
        rest: vec![Display::Verdict { call, verdict }.into()],
    }
}

pub(super) fn quiesce_rows(
    context: &Context,
    reason: QuiesceReason,
    answer: Option<String>,
) -> Option<NonEmpty<Record>> {
    let mut pending = context.pending_calls();
    let dispatched = context.in_flight().map(|dispatch| {
        let id = pending
            .next()
            .expect("the front call was dispatched")
            .into();
        let content = answer.expect("a dispatched call has an evidence answer");
        completion(dispatch, ToolResult { id, content }, true)
    });
    let (unrun, marker) = match reason {
        QuiesceReason::Cancelled => (None, Some(Forensic::Cancelled.into())),
        QuiesceReason::Replied if context.is_mid_turn() => (
            None,
            Some(
                Transcript::AssistantMessage {
                    turn: context.next_id(),
                    message: ChatMessage::assistant(
                        "[EXARCH // Deliberation ended: replied to parent.]",
                    ),
                    stop_reason: Some("replied".into()),
                }
                .into(),
            ),
        ),
        QuiesceReason::Engine(text) => (Some(text), None),
        QuiesceReason::Aborted | QuiesceReason::Replied | QuiesceReason::Restarted => (None, None),
    };
    let unrun = unrun.as_deref().unwrap_or(UNRUN_TOOL_CALL);
    NonEmpty::collect(
        dispatched
            .into_iter()
            .flatten()
            .chain(pending.map(|id| {
                Transcript::ToolResult(ToolResult {
                    id: id.into(),
                    content: unrun.into(),
                })
                .into()
            }))
            .chain(marker),
    )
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
pub(super) struct TestSink;

#[cfg(test)]
impl super::Publish for TestSink {
    fn usage(&self, _: crate::provider::Usage) {}
    fn born(&self, _: AgentId, _: super::Born) {}
    fn commit(&self, _: NonEmpty<Commit>) {}
    fn synced(&self, _: u64) {}
    fn transient(&self, _: AgentId, _: super::Transient) {}
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[allow(
    unused_results,
    clippy::wildcard_enum_match_arm,
    reason = "[test] fixtures discard what they do not assert on"
)]
mod tests;
