//! Transcript transitions, eviction and withdrawal.

use super::state::{State, admissible_prefix, resting, transition};
use super::table::Item;
use super::{
    Context, Seeds, Span, Turn, chat_messages, checked_call_ids, message_bytes, message_label,
    message_role, not_recorded_refusal_turn, opening_line, turn_identity,
};
use crate::failure::{ContextFailure, ContextOperation, WithdrawalEvidence};
use crate::record::inflight::UNRUN_TOOL_CALL;
use crate::record::{
    Authored, BlockId, Display, Forensic, LocalTranscript, Locus, NonEmpty, QuiesceReason, Record,
    Recorded, Refusal, Role, Seq, ToolResult, Transcript, TurnKind, Verdict,
};
use genai::chat::ChatMessage;

impl Context {
    /// Whether an eviction may take the run `span`: the one place its rules
    /// live, for the writer and the log's acceptance alike.
    ///
    /// # Errors
    /// Refuses an end never recorded or withdrawn, a run holding the turn
    /// being written now, and one that cuts an eviction.
    pub(crate) fn resolve_cut(&self, span: Span) -> Result<(), ContextFailure> {
        for id in [span.from(), span.to()] {
            let Some(turn) = self.turn(id) else {
                return Err(not_recorded_refusal_turn(id, self.reach()));
            };
            if turn.is_withdrawn() {
                return Err(ContextFailure::Withdrawn {
                    turn: id.into(),
                    evidence: WithdrawalEvidence::Unavailable,
                });
            }
        }
        if let Some(id) = self.unclosed_turn().filter(|&id| span.contains(id)) {
            return Err(ContextFailure::CurrentlyWritten(id.into()));
        }
        // `to` ends an item exactly when `to + 1` starts one.
        if let Some(straddled) = self
            .table
            .straddling(span.from())
            .or_else(|| self.table.straddling(span.to().saturating_add(1)))
            .map(|eviction| eviction.span)
        {
            return Err(ContextFailure::StraddledEviction {
                requested: span.into(),
                covering: straddled.into(),
            });
        }
        Ok(())
    }

    /// Whether `/rewind anchor` may be recorded now: the anchor is a turn the
    /// lineage recorded and has not yet withdrawn, it starts an item, and no
    /// batch is awaiting results.
    ///
    /// # Errors
    /// Names the bad anchor, or what the session is waiting for.
    pub(crate) fn rewindable(&self, anchor: u64) -> Result<(), ContextFailure> {
        let Some(turn) = self.turn(anchor) else {
            return Err(not_recorded_refusal_turn(anchor, self.reach()));
        };
        if turn.is_withdrawn() {
            let evidence = self
                .table
                .turns()
                .iter()
                .find(|turn| !turn.is_withdrawn())
                .map_or(WithdrawalEvidence::NothingRetained, |first| {
                    WithdrawalEvidence::EarliestRetained(first.id.into())
                });
            return Err(ContextFailure::Withdrawn {
                turn: anchor.into(),
                evidence,
            });
        }

        if let Some(eviction) = self.table.straddling(anchor) {
            let span = eviction.span;
            return Err(ContextFailure::StraddledEviction {
                requested: Span::single(anchor).into(),
                covering: span.into(),
            });
        }
        if !self.is_ready() {
            return Err(self.mutation_failure(ContextOperation::Rewind));
        }
        Ok(())
    }

    /// The span a forced eviction would take to spend no more
    /// than `keep` bytes on what stays; `None` when nothing is old enough to
    /// shed.
    ///
    /// A walk back over the frontier from the newest item, which is never a
    /// candidate: the first item that does not fit ends a prefix. A prefix
    /// plans nothing when it holds no material item or its only material item
    /// is an eviction: rewriting that without a note would save nothing.
    pub(crate) fn plan_forced_eviction(&self, keep: usize) -> Option<Span> {
        let items = self.table.frontier();
        let (last, candidates) = items.split_last()?;
        let mut spent = last.bytes();
        let mut through = None;
        for (index, item) in candidates.iter().enumerate().rev() {
            spent = spent.saturating_add(item.bytes());
            if spent > keep {
                through = Some(index);
                break;
            }
        }
        let through = through?;
        let mut material = candidates[..=through]
            .iter()
            .filter(|item| item.is_material());
        match (material.next(), material.next()) {
            (None, _) | (Some(Item::Eviction(_)), None) => return None,
            _ => {}
        }
        Some(candidates[0].span().hull(candidates[through].span()))
    }

    pub(crate) fn fork_seeds(&self) -> Seeds {
        self.resident()
            .map(|turn| {
                let records = turn.records();
                let end = admissible_prefix(records, (turn.id, turn.role))
                    .expect("resident records already passed the transcript fold");
                records[..end].to_vec()
            })
            .collect()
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
                .step_transcript(row, None)
                .map_err(|why| Refusal::at(seq, why))?;
        }
        Ok(())
    }

    pub(crate) fn step_transcript(
        &mut self,
        record: Recorded<Transcript>,
        seeds: Option<Seeds>,
    ) -> Result<(), String> {
        let state = self.check(&record)?;
        match (record.value(), seeds) {
            (Transcript::Inherited { turns, evictions }, Some(seeds)) if self.len == 0 => {
                self.table.install(turns, evictions, seeds);
            }
            (Transcript::Inherited { .. }, _) => {
                return Err(
                    "inheritance requires a witnessed birth and is the first transcript row".into(),
                );
            }
            (_, None) => {}
            (_, Some(_)) => return Err("inheritance seeds supplied to a non-inherited row".into()),
        }
        self.apply_transcript(record, state);
        Ok(())
    }

    fn apply_transcript(&mut self, record: Recorded<Transcript>, mut state: State) {
        let index = self.len;
        let protocol = record.value();
        match protocol {
            Transcript::System { text } => {
                self.system = text.as_str().into();
                self.table.move_from(0);
            }
            Transcript::Evicted(eviction) => {
                self.table.evict(eviction.clone());
                self.newest_edit = Some(index);
            }
            Transcript::Rewound { .. } | Transcript::Cleared => {
                let from = if let Transcript::Rewound { anchor } = protocol {
                    *anchor
                } else {
                    0
                };
                self.table.withdraw(from);
                // The automaton rests where the newest resident turn leaves it.
                state = resting(self.resident().last().map_or(&[], Turn::records));
                self.newest_edit = Some(index);
            }
            Transcript::Inherited { .. }
            | Transcript::UserPrompt { .. }
            | Transcript::Steering { .. }
            | Transcript::Import { .. }
            | Transcript::AssistantMessage { .. }
            | Transcript::ToolDispatched { .. }
            | Transcript::ToolResult(_) => {}
        }
        self.len = index + 1;
        self.state = state;
        if let Some(at) = self.place(protocol) {
            let bytes = message_bytes(&chat_messages(protocol));
            self.table.absorb(at, record, bytes);
        }
    }

    /// What no live session could have written here.
    fn check(&self, record: &Recorded<Transcript>) -> Result<State, String> {
        let n = self.len + 1;
        let protocol = record.value();
        let foreign = |reason: String| reason;
        let state = transition(&self.state, record).ok_or_else(|| {
            if let Transcript::AssistantMessage { message, .. } = protocol
                && let Err(cause) = checked_call_ids(message)
            {
                return foreign(format!("record {n} has invalid tool call ids: {}", cause.describe()));
            }
            foreign(format!(
                "record {n} is foreign protocol data, not a seam that quiesce can repair; was record.jsonl hand-edited or written by an incompatible exarch?"
            ))
        })?;
        if let Some(id) = self.stale(protocol) {
            return Err(foreign(format!(
                "record {n} names turn {id}, which the log had already moved past; no live session records a stale id"
            )));
        }
        if let Transcript::Rewound { anchor } = protocol {
            self.rewindable(*anchor).map_err(|why| why.describe())?;
        }
        if let Transcript::Evicted(eviction) = protocol
            && let Err(reason) = self.resolve_cut(eviction.span)
        {
            return Err(foreign(format!(
                "record {n} evicts {}, which no live session could: {}; was record.jsonl hand-edited?",
                eviction.span,
                reason.describe()
            )));
        }
        if matches!(protocol, Transcript::Steering { .. }) && self.table.turns().is_empty() {
            return Err(foreign(format!(
                "record {n} steers a turn, but no turn has been recorded; was record.jsonl hand-edited?"
            )));
        }
        if let Some(turn) = self
            .extends(protocol)
            .filter(|turn| !turn.is_resident() || turn.kind == TurnKind::Inherited)
        {
            return Err(foreign(format!(
                "record {n} extends turn {}, which is not an own resident turn",
                turn.id
            )));
        }
        Ok(state)
    }

    /// An id the log had already moved past: a prompt, an import and an
    /// assistant message each open a turn under a freshly minted id.
    fn stale(&self, protocol: &Transcript) -> Option<u64> {
        turn_identity(protocol)
            .map(|(id, _)| id)
            .filter(|id| Some(*id) <= self.reach())
    }

    /// The turn a record's material would extend, where it opens none: the
    /// newest row.
    fn extends(&self, protocol: &Transcript) -> Option<&Turn> {
        match protocol {
            Transcript::Steering { .. } | Transcript::ToolResult(_) => self.table.turns().last(),
            Transcript::System { .. }
            | Transcript::ToolDispatched { .. }
            | Transcript::UserPrompt { .. }
            | Transcript::Import { .. }
            | Transcript::AssistantMessage { .. }
            | Transcript::Evicted(_)
            | Transcript::Rewound { .. }
            | Transcript::Cleared
            | Transcript::Inherited { .. } => None,
        }
    }

    /// Which row a record's material lands on, opening one where the record
    /// bears an id the structure has not reached.
    ///
    /// A prompt or an import opens a turn of its own; a steering line extends
    /// the newest.
    fn place(&mut self, protocol: &Transcript) -> Option<usize> {
        match protocol {
            Transcript::UserPrompt { turn, text, .. } => {
                Some(
                    self.table
                        .open(*turn, Role::User, TurnKind::Own, opening_line(text)),
                )
            }
            Transcript::AssistantMessage { turn, message, .. } => Some(self.table.open(
                *turn,
                Role::Assistant,
                TurnKind::Own,
                message_label(message),
            )),
            Transcript::Import { turn, message } => Some(self.table.open(
                *turn,
                message_role(message),
                TurnKind::Import,
                message_label(message),
            )),
            Transcript::Steering { .. } | Transcript::ToolResult(_) => {
                self.table.turns().len().checked_sub(1)
            }
            Transcript::System { .. }
            | Transcript::ToolDispatched { .. }
            | Transcript::Evicted(_)
            | Transcript::Rewound { .. }
            | Transcript::Cleared
            | Transcript::Inherited { .. } => None,
        }
    }
}

/// Step `context` over the transcript rows of `records`; `seeds` are what an
/// inheriting birth witnessed.
///
/// # Errors
/// Names the first row no live session could have written there.
pub(crate) fn fold_transcripts<'a>(
    context: &mut Context,
    records: impl IntoIterator<Item = &'a Recorded<Record>>,
    mut seeds: Option<Seeds>,
) -> Result<(), Refusal> {
    for record in records.into_iter().filter_map(transcript_witness) {
        let seq = record.locus().seq();
        let seeds = matches!(record.value(), Transcript::Inherited { .. })
            .then(|| seeds.take())
            .flatten();
        context
            .step_transcript(record, seeds)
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
        rest: vec![Authored::Present(Display::Verdict { call, verdict }.into())],
    }
}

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
    let (unrun, marker) = match reason {
        QuiesceReason::Cancelled => (None, Some(Authored::Present(Forensic::Cancelled.into()))),
        QuiesceReason::Replied if context.is_mid_turn() => (
            None,
            Some(
                LocalTranscript::AssistantMessage {
                    turn: context.next_id(),
                    message: ChatMessage::assistant(
                        "[EXARCH // Deliberation ended: replied to parent.]",
                    ),
                    stop_reason: Some("replied".into()),
                    thinker: None,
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
                LocalTranscript::ToolResult(ToolResult {
                    id: id.into(),
                    content: unrun.into(),
                })
                .into()
            }))
            .chain(marker),
    )
}
