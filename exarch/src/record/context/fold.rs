//! Transcript transitions, folds and withdrawal.

use super::state::{State, resting, transition};
use super::tree::Tree;
use super::{
    Body, Context, RecordedGist, Turn, TurnPlacement, checked_call_ids, placement, weight,
};
use crate::failure::{ContextFailure, ContextOperation, GistFault};
use crate::record::inflight::UNRUN_TOOL_CALL;
use crate::record::{
    Authored, BlockId, Forensic, LocalTranscript, Locus, NonEmpty, QuiesceReason, Record, Recorded,
    Refusal, Seq, ToolResult, Transcript, Verdict, ViewEvent, Voice,
};
use genai::chat::{ChatMessage, MessageContent};

impl Context {
    /// Whether `/rewind anchor` may be recorded now: the anchor is a turn that
    /// stands, no shown gist is cut by it, and no batch is awaiting results.
    ///
    /// # Errors
    /// Names the bad anchor, or what the session is waiting for.
    pub(crate) fn rewindable(&self, anchor: u64) -> Result<(), ContextFailure> {
        if self.tree.find(anchor).is_none() {
            return Err(ContextFailure::NoTurn(anchor.into()));
        }
        if let Some(gist) = self.tree.cut_by(anchor) {
            return Err(ContextFailure::RewindIntoGist {
                turn: anchor.into(),
                gist: gist.into(),
            });
        }
        if !self.is_ready() {
            return Err(self.mutation_failure(ContextOperation::Rewind));
        }
        Ok(())
    }

    /// The earliest turn that stands.
    pub(crate) fn earliest_turn(&self) -> Option<u64> {
        self.tree.turns().next().map(|turn| turn.id)
    }

    pub(crate) fn validate_transcripts(
        &self,
        rows: impl IntoIterator<Item = Recorded<Transcript>>,
    ) -> Result<(), Refusal> {
        let mut rows = rows.into_iter().peekable();
        let Some(first) = rows.next() else {
            return Ok(());
        };
        if rows.peek().is_none() {
            return self
                .check(&first)
                .map(drop)
                .map_err(|why| Refusal::at(first.locus().seq(), why));
        }
        let mut trial = self.clone();
        for row in std::iter::once(first).chain(rows) {
            let seq = row.locus().seq();
            trial
                .step_transcript(row)
                .map_err(|why| Refusal::at(seq, why))?;
        }
        Ok(())
    }

    /// Whether this list of gists may be recorded now; with `fill`, the copied
    /// gists that must be recorded with it, for stretches too wide.
    ///
    /// # Errors
    /// Every fault of the list.
    pub(crate) fn gistable(
        &self,
        gists: &NonEmpty<RecordedGist>,
        fill: bool,
    ) -> Result<Vec<RecordedGist>, ContextFailure> {
        let mut filled = Vec::new();
        let _ = self
            .gisted(gists, fill.then_some(&mut filled))
            .map_err(ContextFailure::Gists)?;
        Ok(filled)
    }

    fn gisted(
        &self,
        gists: &NonEmpty<RecordedGist>,
        fill: Option<&mut Vec<RecordedGist>>,
    ) -> Result<Tree, Vec<GistFault>> {
        let given = self.current_turn().unwrap_or_default();
        self.tree.gisted(gists, given, self.unclosed_turn(), fill)
    }

    pub(crate) fn step_transcript(&mut self, record: Recorded<Transcript>) -> Result<(), String> {
        let (mut state, gisted) = self.check(&record)?;
        let index = self.len;
        let at = record.at_unix_ms();
        let protocol = record.value();
        match protocol {
            Transcript::System { text } => {
                self.system = text.as_str().into();
                self.tree.fold(self.last);
                self.answered_at = None;
            }
            Transcript::Gisted { .. } => {
                self.tree = gisted.expect("a checked list has its tree");
            }
            Transcript::Folded => {
                self.tree.fold(self.last);
                self.answered_at = None;
            }
            Transcript::Rewound { .. } | Transcript::Cleared => {
                let from = if let Transcript::Rewound { anchor } = protocol {
                    *anchor
                } else {
                    0
                };
                self.tree
                    .withdraw(from)
                    .expect("a checked rewind cuts no shown gist");
                // The automaton rests where the newest turn leaves it.
                state = resting(self.tree.newest().map_or(&[], Turn::records));
                self.answered_at = None;
            }
            Transcript::UserPrompt { .. }
            | Transcript::Steering { .. }
            | Transcript::Notice { .. }
            | Transcript::Briefed { .. }
            | Transcript::Resumed { .. }
            | Transcript::ToolDispatched { .. }
            | Transcript::ToolResult(_)
            | Transcript::Looked { .. }
            | Transcript::Attached(_) => {}
            Transcript::AssistantMessage { .. } => self.answered_at = Some(at),
        }
        self.len = index + 1;
        self.state = state;
        let Some(joined) = placement(protocol) else {
            return Ok(());
        };
        if let TurnPlacement::Opened { id, kind, opening } = joined {
            self.last = id;
            self.tree.open(Turn {
                id,
                agent: self.agent,
                kind,
                asked: false,
                opening,
                ran: (at, at),
                bytes: 0,
                body: Body::Here {
                    records: Vec::new(),
                },
            });
        }
        let bytes = weight(protocol);
        let turn = self
            .tree
            .growable_mut()
            .expect("a checked record lands on a turn that grows");
        turn.bytes = turn.bytes.saturating_add(bytes);
        turn.ran.1 = turn.ran.1.max(at);
        turn.asked |= matches!(
            protocol,
            Transcript::UserPrompt { voice, .. } | Transcript::Steering { voice, .. }
                if matches!(voice, Voice::Human | Voice::Peer)
        );
        match &mut turn.body {
            Body::Here { records } => records.push(record),
            Body::Gone { .. } => unreachable!("a turn under no gist is here"),
        }
        Ok(())
    }

    /// What no live session could have written here; else where the protocol
    /// goes, and the tree a list of gists makes.
    fn check(&self, record: &Recorded<Transcript>) -> Result<(State, Option<Tree>), String> {
        let n = self.len + 1;
        let protocol = record.value();
        let state = transition(&self.state, record).ok_or_else(|| {
            if let Transcript::AssistantMessage { message, .. } = protocol
                && let Err(cause) = checked_call_ids(message)
            {
                return format!("record {n} has invalid tool call ids: {cause}");
            }
            format!(
                "record {n} is foreign protocol data, not a gap that quiesce can repair; was record.jsonl hand-edited or written by an incompatible exarch?"
            )
        })?;
        match placement(protocol) {
            Some(TurnPlacement::Opened { id, .. }) if id <= self.last => {
                return Err(format!(
                    "record {n} names turn {id}, which the log had already moved past; no live session records a stale id"
                ));
            }
            Some(TurnPlacement::Newest) if !self.extensible() => {
                return Err(match self.current_turn() {
                    Some(id) => format!(
                        "record {n} extends turn {id}, which is not an own turn outside every gist"
                    ),
                    None => format!(
                        "record {n} steers a turn, but no turn has been recorded; was record.jsonl hand-edited?"
                    ),
                });
            }
            Some(TurnPlacement::Opened { .. } | TurnPlacement::Newest) | None => {}
        }
        if let Transcript::Resumed { turn, .. } = protocol
            && *turn != self.next_id()
        {
            return Err(format!(
                "record {n}: the resume's field `turn` is {turn}, but it opens the next turn, {}; was record.jsonl hand-edited?",
                self.next_id()
            ));
        }
        if let Transcript::Rewound { anchor } = protocol {
            self.rewindable(*anchor).map_err(|why| why.to_string())?;
        }
        let gisted = if let Transcript::Gisted { gists } = protocol {
            Some(self.gisted(gists, None).map_err(|faults| {
                format!(
                    "record {n} gives gists that no live session could: {faults:?}; was record.jsonl hand-edited?"
                )
            })?)
        } else {
            None
        };
        Ok((state, gisted))
    }
}

/// Step `context` over the transcript rows of `records`.
///
/// # Errors
/// Names the first row no live session could have written there.
pub(crate) fn fold_transcripts<'a>(
    context: &mut Context,
    records: impl IntoIterator<Item = &'a Recorded<Record>>,
) -> Result<(), Refusal> {
    for record in records.into_iter().filter_map(transcript_witness) {
        let seq = record.locus().seq();
        context
            .step_transcript(record)
            .map_err(|reason| Refusal::at(seq, reason))?;
    }
    Ok(())
}

pub(crate) fn transcript_witness(record: &Recorded<Record>) -> Option<Recorded<Transcript>> {
    let Record::Transcript(value) = record.value() else {
        return None;
    };
    Some(record.with_value(value.clone()))
}

/// The rows that answer the call dispatched at `dispatch`.
pub(crate) fn completion(dispatch: &Locus, result: ToolResult, failed: bool) -> NonEmpty<Authored> {
    let seq = dispatch.seq();
    let call = BlockId::new(Seq::new(seq.commit(), seq.index() + 1));
    let verdict = Verdict::of(&result.content, failed);
    NonEmpty {
        first: LocalTranscript::ToolResult(result).into(),
        rest: vec![Authored::Side(ViewEvent::Verdict { call, verdict }.into())],
    }
}

/// What a stopped answer is followed by.
const STOPPED: &str = "Your answer was stopped here, before its end.";

/// The rows `context` owes when its work ends for `reason`; `answer` is what a
/// dispatched call is told.
pub(crate) fn quiesce_rows(
    context: &Context,
    reason: QuiesceReason,
    answer: Option<String>,
) -> Option<NonEmpty<Authored>> {
    let mut pending = context.pending_calls();
    let dispatched = context.in_flight().map(|dispatch| {
        let id = pending
            .next()
            .expect("the front call was dispatched")
            .into();
        let content = answer.expect("a dispatched call has an evidence answer");
        completion(dispatch, ToolResult { id, content }, true)
    });
    let answered = |message| {
        Authored::from(LocalTranscript::AssistantMessage {
            turn: context.next_id(),
            message,
            stop_reason: None,
            reply_author: None,
        })
    };
    let (unrun, marker) = match reason {
        QuiesceReason::Cancelled { said } => {
            let stopped = (!said.trim().is_empty()).then(|| {
                let notice = LocalTranscript::Notice {
                    text: STOPPED.into(),
                };
                [answered(ChatMessage::assistant(said)), notice.into()]
            });
            let cancelled = Authored::Side(Forensic::Cancelled.into());
            (
                None,
                stopped.into_iter().flatten().chain([cancelled]).collect(),
            )
        }
        QuiesceReason::Replied if context.is_mid_turn() => {
            let empty = ChatMessage::assistant(MessageContent::default());
            (None, vec![answered(empty)])
        }
        QuiesceReason::Engine(text) => (Some(text), Vec::new()),
        QuiesceReason::Aborted | QuiesceReason::Replied | QuiesceReason::Restarted => {
            (None, Vec::new())
        }
    };
    let unrun = unrun.as_deref().unwrap_or(UNRUN_TOOL_CALL);
    NonEmpty::collect(
        dispatched
            .into_iter()
            .flatten()
            .chain(pending.map(|id| {
                LocalTranscript::ToolResult(ToolResult {
                    id: id.into(),
                    content: unrun.into(),
                })
                .into()
            }))
            .chain(marker),
    )
}
