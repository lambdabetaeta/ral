//! Commands are prepared before take-up and applied only after it commits.

use crate::agent::arrival::join;
use crate::agent::engine::Engine;
use crate::agent::fleet::Fleet;
use crate::agent::{Body, EngineState, resources, spawn};
use crate::bus::{AgentLog, Command, Hand, Read, Rewrite, Then, Unit};
use crate::provider::Pick;
use crate::record::{
    AgentState, Authored, Cause, Display, EditAuthority, Eviction, Forensic, LocalTranscript,
    Transient, Unavailable,
};
use std::sync::Arc;

/// A committed decision whose resources are applied outside the hand.
pub(super) enum Decision {
    Clear { fresh: Engine, generation: u64 },
    Close,
}

/// Take the command or join at the front of a hand; inputs are the caller's.
pub(super) fn take_front(
    hand: &mut Hand<'_>,
    body: &mut Body,
    state: &EngineState,
    fleet: &Arc<Fleet>,
) -> Result<Option<Decision>, Unavailable> {
    match hand.front() {
        Some(Unit::Command(..)) => take_command(hand, body, state, fleet),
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
) -> Result<Option<Decision>, Unavailable> {
    let Some(Unit::Command(post, command)) = hand.front() else {
        unreachable!("take_command requires a command at the front of the hand");
    };
    let post = *post;
    match command {
        Command::Model(pick) => {
            let Pick { choice, tuning } = pick.clone();
            let model = choice.model.clone();
            let policy = &fleet.launch.policy;
            let home = hand.address().scope_node().clone();
            let writer = body.log.seam().clone();
            let admit: crate::provider::Admission =
                Arc::new(move |_| writer.admit(&home).map_err(|why| why.failure()));
            match policy
                .bureau
                .build_admitted(choice, &tuning, policy.max_tokens, &admit)
            {
                Ok(client) => {
                    let then = Then::Model(client.selected().clone());
                    if take(hand, &mut body.log, then, Vec::new())? {
                        body.log.seam().sync()?;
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
                    let tail = vec![LocalTranscript::Rewound { anchor }.into()];
                    if take(hand, &mut body.log, Then::Nothing, tail)? {
                        body.nudges = body.nudges.reborn();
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
                            LocalTranscript::Evicted(Eviction {
                                span,
                                note: None,
                                by: EditAuthority::Harness,
                            })
                            .into(),
                        ];
                        if take(hand, &mut body.log, Then::Nothing, tail)? {
                            body.log
                                .seam()
                                .transient(Transient::State(AgentState::Evicting));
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
            let tail = vec![Authored::Present(
                Display::Context { rows: survey.rows }.into(),
            )];
            take(hand, &mut body.log, Then::Nothing, tail)?;
        }
        Command::Read(Read::Resources) => {
            match resources::probe(body, state, fleet, hand.address()) {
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
            spawn::human_child(fleet, hand, post, body, memory, name)?;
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
                        .make(origin)
                        .map_err(|why| ral_core::error::Error::from(why).plain())
                });
            match prepared {
                Ok(fresh) => {
                    let address = hand.address();
                    let generation =
                        address.clear(post, |id| fleet.registry.get(id), &mut body.log)?;
                    return Ok(generation.map(|generation| Decision::Clear { fresh, generation }));
                }
                Err(text) => refuse(hand, &mut body.log, format!("cannot clear: {text}"))?,
            }
        }
        Command::Rewrite(Rewrite::Close) => {
            hand.address()
                .close(Cause::Ended, Some(post), |id| fleet.registry.get(id))?;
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
    Ok(hand
        .take_with_context(log.context_mut(), then, tail)?
        .is_some())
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
