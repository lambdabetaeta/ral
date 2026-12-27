//! One agent's authoring handle and its owner-local transcript fold.

use super::Emitter;
use crate::failure::{ContextFailure, ContextOperation};
use crate::provider::tools::RAL_TOOL;
use crate::provider::{Provider, ReplyAuthor};
use crate::record::context::{Context, checked_call_ids};
use crate::record::{
    AgentId, Authored, Commit, Display, Forensic, LocalTranscript, Locus, NonEmpty, QuiesceReason,
    RECORD, SideRow, Started, Stretch, ToolResult, Unavailable, completion, evidence, quiesce_rows,
};
#[cfg(test)]
use crate::record::{Voice, fold_transcripts};
use genai::chat::{ChatMessage, ChatRole};
use ral_core::own::OwnDir;
#[cfg(test)]
use ral_core::process::ScopeNode;
use ral_core::protocol::RecordedGrants;
use std::collections::BTreeMap;
use std::{fmt, io};

pub struct AgentLog {
    grants: RecordedGrants,
    context: Context,
    emitter: Emitter,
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

impl AgentLog {
    pub(crate) fn born(
        emitter: Emitter,
        run_dir: &OwnDir,
        started: &Started,
        commit: &Commit,
        actor: Option<&Context>,
    ) -> Self {
        let context = Context::born(
            commit.agent(),
            run_dir.clone(),
            commit.records(),
            actor,
            started.began.as_deref(),
        )
        .unwrap_or_else(|why| panic!("model fold refused a live birth: {why}"));
        let log = Self::recovered(emitter, started, context);
        assert_eq!(commit.agent(), log.id(), "a birth slice is its own agent's");
        log
    }

    pub(crate) fn recovered(emitter: Emitter, started: &Started, context: Context) -> Self {
        Self {
            grants: started.grants.clone(),
            context,
            emitter,
            #[cfg(test)]
            fixture: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(id: AgentId, model: &str) -> io::Result<Self> {
        use super::{FleetBus, Run};
        use crate::record::{
            Birth, BirthKind, Decision, LocalControl, LocalPost, LocalRow, LocalSender, PostId,
            Selected, Verb,
        };
        let dir = OwnDir::for_test("agent-log")?;
        let root = ral_core::process::SessionScope::default();
        let home = root.child();
        let mut started = Started {
            name: "test".into(),
            selected: Selected::for_test(model),
            grants: RecordedGrants::default(),
            began: None,
        };
        let (run, mut commit) = Run::start(
            &dir,
            &root,
            FleetBus::session().0,
            Decision::Start {
                started: started.clone(),
                tools: true,
                place: None,
                returns: false,
                machine: false,
                system: String::new(),
            },
        )?;
        let owner = AgentId::new(0);
        if id != owner {
            started.name = format!("test-{id}");
            let command = run.lock()?.local(
                owner,
                NonEmpty::one(LocalRow::Control(LocalControl::Posted(LocalPost {
                    sender: LocalSender::Command(Verb::New { name: None }),
                    text: "/new".into(),
                }))),
                None,
                None,
            )?;
            let hatch = Decision::Birth(Birth {
                child: id,
                actor: owner,
                started: started.clone(),
                kind: BirthKind::New {
                    command: PostId::of(&command),
                },
                system: String::new(),
                rows: Vec::new(),
            });
            let mut born = run.write(hatch, None)?;
            commit = born.commits.pop().expect("newborn slice");
            run.certify(commit.number())?;
        }
        let emitter = run.emitter(id);
        emitter.attach_for_test(&started.name, None, &home)?;
        let mut log = Self::born(emitter, &dir, &started, &commit, None);
        log.fixture = Some((dir, home));
        Ok(log)
    }

    pub(crate) fn emitter(&self) -> &Emitter {
        &self.emitter
    }

    pub(crate) fn check_available(&self) -> Result<(), Unavailable> {
        self.emitter.check_available()
    }

    pub fn id(&self) -> AgentId {
        self.emitter.id()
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

    /// Render the context for the next request to `provider`.
    ///
    /// # Errors
    /// The session is not awaiting an assistant reply.
    pub fn render_messages(&self, provider: &Provider) -> Result<Vec<ChatMessage>, ContextFailure> {
        if !self.context.is_awaiting_assistant() {
            return Err(self
                .context
                .mutation_failure(ContextOperation::RenderRequest));
        }
        Ok(self.context.rendered_for(provider))
    }

    // ── Transcript mutations ────────────────────────────────────────────────

    /// Commit a top-level user prompt, opening a turn of its own.
    ///
    /// # Errors
    /// Refused as mid-turn (`Refused`), or the writer failed (`Unavailable`).
    #[cfg(test)]
    pub(crate) fn append_user(&mut self, text: String, voice: Voice) -> Result<(), Uncommitted> {
        if !self.context.is_ready() {
            return Err(Uncommitted::Refused(
                self.context.mutation_failure(ContextOperation::AcceptUser),
            ));
        }
        self.record_transcript(LocalTranscript::UserPrompt {
            turn: self.context.next_id(),
            text,
            voice,
        })
        .map_err(Uncommitted::from)
    }

    /// Commit `rows` onto the newest turn, on one line: between a complete
    /// tool-result batch and the next request, or after the reply that
    /// finished it.
    ///
    /// # Errors
    /// Refused as incomplete or turnless (`Refused`), or the writer failed (`Unavailable`).
    pub(crate) fn extend_turn(
        &mut self,
        rows: NonEmpty<LocalTranscript>,
    ) -> Result<(), Uncommitted> {
        if !self.context.is_ready() {
            return Err(Uncommitted::Refused(
                self.context
                    .mutation_failure(ContextOperation::AcceptSteering),
            ));
        }
        if !self.context.extensible() {
            return Err(Uncommitted::Refused(ContextFailure::SteeringWithoutTurn));
        }
        self.record_line(rows.map(Authored::from))
            .map(drop)
            .map_err(Uncommitted::from)
    }

    /// Commit a steering line between a complete tool-result batch and the
    /// next provider request.
    ///
    /// # Errors
    /// Refused as incomplete or turnless (`Refused`), or the writer failed (`Unavailable`).
    #[cfg(test)]
    pub(crate) fn append_steering(
        &mut self,
        text: String,
        voice: Voice,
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
        self.record_transcript(LocalTranscript::Steering { text, voice })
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
        reply_author: Option<ReplyAuthor>,
    ) -> Result<(), Uncommitted> {
        if !self.context.is_awaiting_assistant() {
            return Err(Uncommitted::Refused(
                self.context
                    .mutation_failure(ContextOperation::AppendAssistant),
            ));
        }
        if message.role != ChatRole::Assistant {
            return Err(Uncommitted::Refused(ContextFailure::AssistantRole(
                message.role.to_string().to_lowercase(),
            )));
        }
        drop(checked_call_ids(&message).map_err(Uncommitted::Refused)?);
        let turn = self.context.next_id();
        self.record_transcript(LocalTranscript::AssistantMessage {
            turn,
            message,
            stop_reason,
            reply_author,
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
        self.emitter.run().certify(line.number())?;
        crate::crash::hit(crate::crash::Point::DispatchSynced);
        self.emitter.admit().map_err(Uncommitted::from)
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
        shown: SideRow,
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

    /// Show every waiting gist, first putting `copied` lines, if any, over the
    /// turns they stand for, on one line.
    ///
    /// # Errors
    /// The writer failed.
    pub(crate) fn fold(&mut self, copied: Option<NonEmpty<Stretch>>) -> Result<(), Unavailable> {
        let folded = Authored::from(LocalTranscript::Folded);
        let rows = match copied {
            Some(gists) => {
                let all = (gists.iter()).fold(gists.first.span, |all, gist| all.hull(gist.span));
                let when = self.context.when(all);
                let text = format!("gist of {all}, {when}: opening lines copied by exarch");
                let note = Authored::Present(Forensic::SystemNote { text }.into());
                NonEmpty {
                    first: LocalTranscript::Gisted { gists }.into(),
                    rest: vec![folded, note],
                }
            }
            None => NonEmpty::one(folded),
        };
        self.record_line(rows).map(drop)
    }

    /// The agent's own gists, `(from, to, text)`, as its command will give them.
    ///
    /// # Errors
    /// The writer failed, or refused a list no tree takes.
    #[cfg(test)]
    pub(crate) fn gist(&mut self, list: &[(u64, u64, &str)]) -> Result<(), Unavailable> {
        let stretch = |&(from, to, text): &(u64, u64, &str)| Stretch {
            span: crate::record::Span::new(from, to).expect("first turn first"),
            text: text.into(),
            by: crate::record::Author::Agent,
        };
        let gists = NonEmpty::collect(list.iter().map(stretch)).expect("a list of gists");
        self.record_transcript(LocalTranscript::Gisted { gists })
    }

    /// `/rewind`: turn `anchor` and every turn after it are withdrawn from
    /// the context, and stay readable in the transcript. Its row on screen is
    /// the caller's to author.
    ///
    /// # Errors
    /// Refused as an invalid anchor (`Refused`), or the writer failed (`Unavailable`).
    #[cfg(test)]
    pub(crate) fn rewind(&mut self, anchor: u64) -> Result<(), Uncommitted> {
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
        self.emitter.check_available()?;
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
        fold_transcripts(&mut self.context, commit.records())
            .unwrap_or_else(|why| panic!("model fold refused a recorded slice: {why}"));
    }

    /// A resume's opening.
    #[cfg(test)]
    pub(crate) fn resume_note(&mut self, note: &str, received: &str) -> Result<(), Unavailable> {
        let id = self.id();
        let run = self.emitter.run().clone();
        let at = crate::app::now_unix_ms();
        let history = self.context.clone();
        drop(run.write_built(id, Some(&mut self.context), at, |pre| {
            pre.open(
                &history,
                None,
                note.into(),
                received.into(),
                Vec::new(),
                String::new(),
            )
        })?);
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
        let end = self.emitter.run().written()?;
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
        read().map_err(|error| self.emitter.fail(error))
    }

    fn record_transcript(&mut self, record: LocalTranscript) -> Result<(), Unavailable> {
        self.record_line(NonEmpty::one(record.into())).map(drop)
    }

    /// Commit a line of this agent's rows; the append admits and folds them.
    pub(crate) fn record_line(&mut self, rows: NonEmpty<Authored>) -> Result<Commit, Unavailable> {
        self.emitter.transcribe(rows, &mut self.context)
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
