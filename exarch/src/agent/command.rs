//! Commands are prepared before take-up and applied only after it commits.

use crate::agent::arrival::join;
use crate::agent::engine::Engine;
use crate::agent::fleet::Fleet;
use crate::agent::{Body, EngineState, resources, spawn};
use crate::bus::{AgentLog, Command, Hand, Read, Rewrite, Then, Unit};
use crate::failure::ContextFailure;
use crate::provider::Pick;
use crate::record::{Authored, Cause, Display, Forensic, LocalTranscript, Transient, Unavailable};
use ral_core::process::Scope;
use std::sync::Arc;

/// A committed decision whose resources are applied outside the hand.
pub(super) enum Decision {
    Clear { fresh: Engine, generation: u64 },
    Close,
}

/// Take the command or join at the front of a hand; inputs are the caller's. `within` stops a
/// wait for an engine.
pub(super) fn take_front(
    hand: &mut Hand<'_>,
    body: &mut Body,
    state: &EngineState,
    fleet: &Arc<Fleet>,
    within: Option<&Scope>,
) -> Result<Option<Decision>, Unavailable> {
    let command = match hand.front() {
        Some(Unit::Command(_, command)) => command,
        Some(Unit::Join(_)) => {
            if let Some(id) = hand.join()? {
                join(body, id);
            }
            return Ok(None);
        }
        Some(Unit::Input { .. }) => unreachable!("inputs are taken by the caller"),
        None => return Ok(None),
    };
    match command {
        Command::Model(pick) => {
            let Pick { choice, tuning } = pick;
            let policy = &fleet.launch.policy;
            let writer = body.log.seam().clone();
            let admit: crate::provider::Admission =
                Arc::new(move |_| writer.admit().map_err(|why| why.failure()));
            match policy
                .bureau
                .build(choice, tuning, policy.max_tokens, &admit)
            {
                Ok(client) => {
                    let then = Then::Model(client.selected().clone());
                    if take(hand, &mut body.log, then, Vec::new())? {
                        body.log.seam().certify()?;
                        body.client = client;
                    }
                }
                Err(error) => refuse(
                    hand,
                    &mut body.log,
                    format!("could not switch to {}: {error}", choice.model),
                )?,
            }
        }
        Command::Rewrite(Rewrite::Rewind(anchor)) => {
            let anchor = *anchor;
            match body.log.context().rewindable(anchor) {
                Ok(()) => {
                    let tail = vec![LocalTranscript::Rewound { anchor }.into()];
                    if take(hand, &mut body.log, Then::Nothing, tail)? {
                        body.nudges = body.nudges.reborn();
                        body.gauges.edited();
                    }
                }
                Err(error) => {
                    let earliest = match (&error, body.log.context().earliest_turn()) {
                        (ContextFailure::NoTurn(_), Some(turn)) => {
                            format!("; the earliest turn that stands is {turn}")
                        }
                        _ => String::new(),
                    };
                    refuse(
                        hand,
                        &mut body.log,
                        format!(
                            "could not rewind to turn {anchor}: {}{earliest}",
                            error.describe()
                        ),
                    )?;
                }
            }
        }
        Command::Read(Read::Context) => {
            let rows = body.log.context().rows();
            let tail = vec![Authored::Present(Display::Context { rows }.into())];
            take(hand, &mut body.log, Then::Nothing, tail)?;
        }
        Command::Read(Read::Resources) => {
            match resources::probe(body, state, fleet, hand.address(), within) {
                Ok(card) => {
                    if take(hand, &mut body.log, Then::Nothing, Vec::new())? {
                        body.log.seam().transient(Transient::Resources { card });
                    }
                }
                Err(text) => {
                    let tail = vec![Authored::Present(Forensic::SystemNote { text }.into())];
                    take(hand, &mut body.log, Then::Nothing, tail)?;
                }
            }
        }
        Command::Read(Read::Hatch { memory, name }) => {
            let (memory, name) = (*memory, name.clone());
            spawn::human_child(fleet, hand, body, memory, name.as_deref(), within)?;
        }
        Command::Rewrite(Rewrite::Clear) => {
            let launch = &fleet.launch;
            let prepared = body
                .log
                .prepare_clear()
                .map_err(|why| why.to_string())
                .and_then(|()| {
                    if !matches!(state, EngineState::Live { .. }) {
                        return Err(super::ENGINE_ENDED.into());
                    }
                    let origin = launch
                        .recipe()
                        .fresh(body.log.grants().clone(), hand.address().parent().is_none());
                    launch
                        .location
                        .make(origin, within)
                        .map_err(|why| ral_core::error::Error::from(why).plain())
                });
            match prepared {
                Ok(fresh) => {
                    let generation =
                        hand.take_by(|owner, post| owner.clear(post, &mut body.log))?;
                    return Ok(generation.map(|generation| Decision::Clear { fresh, generation }));
                }
                Err(text) => refuse(hand, &mut body.log, format!("cannot clear: {text}"))?,
            }
        }
        Command::Rewrite(Rewrite::Close) => {
            hand.take_by(|owner, post| owner.close(Cause::Ended, Some(post)))?;
            return Ok(Some(Decision::Close));
        }
    }
    Ok(None)
}

/// Whether the command was still lent and is now taken.
fn take(
    hand: &mut Hand<'_>,
    log: &mut AgentLog,
    then: Then,
    tail: Vec<Authored>,
) -> Result<bool, Unavailable> {
    Ok(hand.take(then, tail, Some(log.context_mut()))?.is_some())
}

fn refuse(hand: &mut Hand<'_>, log: &mut AgentLog, text: String) -> Result<(), Unavailable> {
    take(
        hand,
        log,
        Then::Nothing,
        vec![Authored::Present(Forensic::Error { text }.into())],
    )
    .map(drop)
}

#[cfg(test)]
mod tests;
