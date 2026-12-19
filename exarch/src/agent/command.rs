//! Commands are prepared before take-up and applied only after it commits.

use crate::agent::arrival::join;
use crate::agent::fleet::Fleet;
use crate::agent::{AgentHandle, Body, EngineState, resources, spawn};
use crate::bus::{Command, Emitter, Hand, Read, Rewrite, Then, Unit};
use crate::provider::Pick;
use crate::record::{
    AgentLog, AgentState, Display, EditAuthority, Eviction, Forensic, Record, Transcript,
    Transient, Unavailable,
};
use std::sync::Arc;

/// Commands whose effects need the mailbox after the hand has been dropped.
pub(super) enum AfterTake {
    Clear,
    Close,
}

/// Take the command or join at the front of a hand; inputs are the caller's.
pub(super) fn take_front(
    hand: &mut Hand<'_>,
    body: &mut Body,
    state: &EngineState,
    fleet: &Arc<Fleet>,
    handle: &AgentHandle,
    emit: &Emitter,
) -> Result<Option<AfterTake>, Unavailable> {
    match hand.front() {
        Some(Unit::Command(..)) => take_command(hand, body, state, fleet, handle, emit),
        Some(Unit::Join(_)) => {
            if let Some(id) = hand.join()? {
                join(body, id);
            }
            Ok(None)
        }
        Some(Unit::Input(_)) => unreachable!("inputs are taken by the caller"),
        None => Ok(None),
    }
}

pub(super) fn take_command(
    hand: &mut Hand<'_>,
    body: &mut Body,
    state: &EngineState,
    fleet: &Arc<Fleet>,
    handle: &AgentHandle,
    emit: &Emitter,
) -> Result<Option<AfterTake>, Unavailable> {
    let Some(Unit::Command(_, command)) = hand.front() else {
        unreachable!("take_command requires a command at the front of the hand");
    };
    let recorder = body.log.record_emitter();
    match command {
        Command::Model(pick) => {
            let Pick { choice, tuning } = pick.clone();
            let model = choice.model.clone();
            match fleet
                .launch
                .bureau
                .build(choice, &tuning, fleet.launch.max_tokens)
            {
                Ok(client) => {
                    let then = Then::Model(client.selected().clone());
                    if take(hand, &mut body.log, then, Vec::new())? {
                        recorder.sync()?;
                        body.client = client;
                    }
                }
                Err(error) => refuse(
                    hand,
                    &mut body.log,
                    format!("could not switch to {model}: {error}"),
                )?,
            }
        }
        Command::Rewrite(Rewrite::Rewind(anchor)) => {
            let anchor = *anchor;
            match body.log.context().rewindable(anchor) {
                Ok(()) => {
                    let tail = vec![Transcript::Rewound { anchor }.into()];
                    if take(hand, &mut body.log, Then::Nothing, tail)? {
                        body.readings.nudges = body.readings.nudges.reborn();
                    }
                }
                Err(error) => refuse(
                    hand,
                    &mut body.log,
                    format!("could not rewind to turn {anchor}: {}", error.describe()),
                )?,
            }
        }
        Command::Rewrite(Rewrite::Evict) => {
            let context = body.log.context();
            if !context.can_evict() {
                refuse(
                    hand,
                    &mut body.log,
                    "cannot evict while tool results are pending".into(),
                )?;
            } else if let Some(span) = body.planned_forced_eviction() {
                match context.resolve_cut(span) {
                    Ok(()) => {
                        let tail = vec![
                            Transcript::Evicted(Eviction {
                                span,
                                note: None,
                                by: EditAuthority::Harness,
                            })
                            .into(),
                        ];
                        if take(hand, &mut body.log, Then::Nothing, tail)? {
                            recorder.transient(Transient::State(AgentState::Evicting));
                        }
                    }
                    Err(error) => refuse(
                        hand,
                        &mut body.log,
                        format!("evict failed: {}", error.describe()),
                    )?,
                }
            } else {
                take(hand, &mut body.log, Then::Nothing, Vec::new())?;
            }
        }
        Command::Read(Read::Context) => {
            let survey = body.log.context().context_survey();
            let tail = vec![Display::Context { rows: survey.rows }.into()];
            take(hand, &mut body.log, Then::Nothing, tail)?;
        }
        Command::Read(Read::Resources) => match resources::probe(body, state, fleet, handle) {
            Ok(card) => {
                if take(hand, &mut body.log, Then::Nothing, Vec::new())? {
                    recorder.transient(Transient::Resources { card });
                }
            }
            Err(text) => {
                let tail = vec![Forensic::SystemNote { text }.into()];
                take(hand, &mut body.log, Then::Nothing, tail)?;
            }
        },
        Command::Read(Read::Hatch { memory, name }) => {
            let (memory, name) = (*memory, name.clone());
            if take(hand, &mut body.log, Then::Nothing, Vec::new())? {
                let note = match spawn::human_child(fleet, body, memory, name, emit) {
                    Ok(root) => Forensic::SystemNote {
                        text: format!("session {} opened (agent {})", root.0.name, root.id()),
                    },
                    Err(error) => Forensic::Error {
                        text: format!("could not open a session: {error}"),
                    },
                };
                drop(recorder.emit(note)?);
            }
        }
        Command::Rewrite(rewrite @ (Rewrite::Clear | Rewrite::Close)) => {
            let after = match rewrite {
                Rewrite::Clear => AfterTake::Clear,
                _ => AfterTake::Close,
            };
            return Ok(take(hand, &mut body.log, Then::Nothing, Vec::new())?.then_some(after));
        }
    }
    Ok(None)
}

/// Whether the command was still lent and is now taken.
fn take(
    hand: &mut Hand<'_>,
    log: &mut AgentLog,
    then: Then,
    tail: Vec<Record>,
) -> Result<bool, Unavailable> {
    let Some((commit, _)) = hand.take(then, tail)? else {
        return Ok(false);
    };
    log.advance(&commit);
    Ok(true)
}

fn refuse(hand: &mut Hand<'_>, log: &mut AgentLog, text: String) -> Result<(), Unavailable> {
    take(
        hand,
        log,
        Then::Nothing,
        vec![Forensic::Error { text }.into()],
    )
    .map(drop)
}

#[cfg(test)]
mod tests;
