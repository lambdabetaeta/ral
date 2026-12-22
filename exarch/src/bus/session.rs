//! One agent's authoring handle and its owner-local transcript fold.

use super::Emitter;
use crate::failure::{ContextFailure, ContextOperation, ProviderMessageRole};
use crate::provider::tools::RAL_TOOL;
use crate::record::context::{Context, Eviction, Span, checked_call_ids};
use crate::record::{
    AgentId, Authored, Commit, Display, EditAuthority, Inherited, LocalRow, LocalTranscript, Locus,
    NonEmpty, Presentation, QuiesceReason, RECORD, Seeds, Started, ToolResult, Unavailable, Voice,
    completion, evidence, fold_transcripts, quiesce_rows,
};
use genai::chat::{ChatMessage, ChatRole};
use ral_core::own::OwnDir;
use ral_core::process::ScopeNode;
use ral_core::protocol::RecordedGrants;
use std::collections::BTreeMap;
use std::{fmt, io};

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
        assert_eq!(commit.agent(), log.id(), "a birth slice is its own agent's");
        fold_transcripts(&mut log.context, commit.records(), seeds)
            .unwrap_or_else(|why| panic!("model fold refused a live birth: {why}"));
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
    pub(crate) fn for_test(
        id: AgentId,
        model: &str,
    ) -> io::Result<(Self, crate::record::ControlState)> {
        use super::{FleetBus, Run};
        use crate::record::{
            Decision, Lineage, LocalControl, LocalPost, LocalSender, PostId, Selected, Verb,
        };
        let dir = OwnDir::for_test("agent-log")?;
        let root = ral_core::process::SessionScope::default();
        let home = root.child();
        let mut started = Started {
            lineage: Lineage::Found { resumable: true },
            name: "test".into(),
            selected: Selected::for_test(model),
            grants: RecordedGrants::default(),
        };
        let (run, mut state, mut commit) = Run::found(
            &dir,
            &root,
            FleetBus::session().0,
            started.clone(),
            String::new(),
        )?;
        let owner = AgentId::new(0);
        if id != owner {
            started.lineage = Lineage::New { actor: owner };
            started.name = format!("test-{id}");
            let command = run.emitter(owner).local(
                NonEmpty::one(LocalRow::Control(LocalControl::Posted(LocalPost {
                    sender: LocalSender::Command(Verb::New { name: None }),
                    text: "/new".into(),
                }))),
                Some(&mut state),
                None,
                None,
            )?;
            let hatch = Decision::Hatch {
                child: id,
                started: started.clone(),
                command: PostId::of(&command),
                inherited: None,
                system: String::new(),
                rows: Vec::new(),
            };
            let mut born = run.decide(hatch, [(owner, &mut state)], None, None)?;
            commit = born.commits.pop().expect("newborn slice");
            state = born.born.expect("newborn state");
            run.certify(commit.number())?;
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

    /// For an append through another handle, which folds its transcript rows in.
    pub(crate) fn context_mut(&mut self) -> &mut Context {
        &mut self.context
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

    pub(crate) fn prepare_inheritance(&self) -> (Inherited, InheritanceSeeds) {
        let snapshot = Inherited {
            turns: self.context.linked(),
            evictions: self.context.evictions(),
        };
        (snapshot, self.context.fork_seeds())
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
            LocalTranscript::Steering {
                text,
                voice,
                preface,
            }
        } else {
            LocalTranscript::UserPrompt {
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
        self.record_transcript(LocalTranscript::Steering {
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
        self.record_transcript(LocalTranscript::AssistantMessage {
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
            first: LocalTranscript::ToolDispatched { id }.into(),
            rest: vec![Authored::Present(
                Display::ToolCall {
                    tool: RAL_TOOL.into(),
                    cmd,
                    summary: Some(intent),
                }
                .into(),
            )],
        })?;
        self.seam.run().certify(line.number())?;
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
        shown: Presentation,
        result: ToolResult,
    ) -> Result<(), Uncommitted> {
        self.expect_call(&result.id, ContextOperation::AnswerCall, false)?;
        self.record_line(NonEmpty {
            first: shown.into(),
            rest: vec![LocalTranscript::ToolResult(result).into()],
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
        self.record_transcript(LocalTranscript::Evicted(Eviction { span, note, by }))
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
        self.record_transcript(LocalTranscript::Rewound { anchor })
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

    /// Fold a committed slice of this agent's, to rebuild a past context.
    #[cfg(test)]
    pub(crate) fn replay(&mut self, commit: &Commit) {
        fold_transcripts(&mut self.context, commit.records(), None)
            .unwrap_or_else(|why| panic!("model fold refused a recorded slice: {why}"));
    }

    /// An opening that imports `note`, over the control state a scan of the run gives.
    #[cfg(test)]
    pub(crate) fn import_note(&mut self, note: ChatMessage) -> Result<(), Unavailable> {
        let id = self.id();
        let dir = self.context.run_dir();
        let mut tree = crate::record::recover::scan(dir.open_update(RECORD).unwrap(), dir).unwrap();
        let held = [(id, &mut tree.agents.get_mut(&id).unwrap().control)];
        let run = self.seam.run().clone();
        drop(run.decide_by(
            id,
            |pre| pre.open(id, None, note, Vec::new(), None),
            held,
            Some(&mut self.context),
            None,
        )?);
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

    fn record_transcript(&mut self, record: LocalTranscript) -> Result<(), Unavailable> {
        self.record_line(NonEmpty::one(record.into())).map(drop)
    }

    /// Commit a line of this agent's rows; the append admits and folds them.
    pub(crate) fn record_line(&mut self, rows: NonEmpty<Authored>) -> Result<Commit, Unavailable> {
        self.seam.local(
            rows.map(LocalRow::Authored),
            None,
            Some(&mut self.context),
            None,
        )
    }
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
