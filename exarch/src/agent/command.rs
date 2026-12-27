//! Commands are prepared before take-up and applied only after it commits.

use crate::agent::arrival::join;
use crate::agent::build::FIRST_ID;
use crate::agent::engine::{Engine, failure};
use crate::agent::fleet::Fleet;
use crate::agent::{Body, EngineState, resources, spawn};
use crate::bus::{AgentLog, Command, ContextRead, ContextRewrite, FollowUp, TakenItems, Unit};
use crate::failure::{ContextFailure, EngineStep};
use crate::provider::Pick;
use crate::record::{
    Authored, Cause, Display, FolderChange, Forensic, LocalTranscript, PostId, Unavailable,
};
use ral_core::process::Scope;
use std::sync::Arc;

/// A committed decision to apply after releasing `TakenItems`.
pub(super) enum Decision {
    Clear { fresh: Engine, generation: u64 },
    Close,
    Folder(PostId, FolderChange),
}

/// Take the front command or join; inputs are the caller's. `within` stops a
/// wait for an engine.
pub(super) fn take_front(
    taken_items: &mut TakenItems<'_>,
    body: &mut Body,
    state: &EngineState,
    fleet: &Arc<Fleet>,
    within: Option<&Scope>,
) -> Result<Option<Decision>, Unavailable> {
    let (post, command) = match taken_items.front() {
        Some(Unit::Command(post, command)) => (*post, command),
        Some(Unit::Join(_)) => {
            if let Some(id) = taken_items.join()? {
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
            let writer = body.log.emitter().clone();
            let admit: crate::provider::Admission =
                Arc::new(move |_| writer.admit().map_err(|why| why.failure()));
            match policy
                .provider_source
                .build(choice, tuning, policy.max_tokens, &admit)
            {
                Ok(client) => {
                    let follow_up = FollowUp::Model(client.selected().clone());
                    if take(taken_items, &mut body.log, follow_up, Vec::new())? {
                        body.log.emitter().certify()?;
                        body.client = client;
                    }
                }
                Err(error) => refuse(
                    taken_items,
                    &mut body.log,
                    format!("could not switch to {}: {error}", choice.model),
                )?,
            }
        }
        Command::ContextRewrite(ContextRewrite::Rewind(anchor)) => {
            let anchor = *anchor;
            match body.log.context().rewindable(anchor) {
                Ok(()) => {
                    let tail = vec![LocalTranscript::Rewound { anchor }.into()];
                    if take(taken_items, &mut body.log, FollowUp::Nothing, tail)? {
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
                        taken_items,
                        &mut body.log,
                        format!(
                            "could not rewind to turn {anchor}: {}{earliest}",
                            error.describe()
                        ),
                    )?;
                }
            }
        }
        Command::ContextRead(ContextRead::Context) => {
            let rows = body.log.context().rows();
            let tail = vec![Authored::Present(Display::Context { rows }.into())];
            take(taken_items, &mut body.log, FollowUp::Nothing, tail)?;
        }
        Command::ContextRead(ContextRead::Resources) => {
            let told = match resources::probe(body, state, fleet, taken_items.address(), within) {
                Ok(card) => Display::Resources { card }.into(),
                Err(text) => Forensic::SystemNote { text }.into(),
            };
            let tail = vec![Authored::Present(told)];
            take(taken_items, &mut body.log, FollowUp::Nothing, tail)?;
        }
        Command::ContextRead(ContextRead::Open { memory, name }) => {
            let (memory, name) = (*memory, name.clone());
            spawn::human_child(fleet, taken_items, body, memory, name.as_deref(), within)?;
        }
        Command::ContextRewrite(ContextRewrite::Clear) => {
            let launch = &fleet.launch;
            let prepared = body
                .log
                .prepare_clear()
                .map_err(|why| why.to_string())
                .and_then(|()| {
                    if !matches!(state, EngineState::Live { .. }) {
                        return Err(super::ENGINE_ENDED.into());
                    }
                    let origin = launch.recipe().fresh(
                        body.log.grants().clone(),
                        taken_items.address().parent().is_none(),
                    );
                    launch
                        .factory
                        .make(origin, within)
                        .map_err(|why| failure(EngineStep::Starting, why).plain())
                });
            match prepared {
                Ok(fresh) => {
                    let generation =
                        taken_items.take_by(|owner, post| owner.clear(post, &mut body.log))?;
                    return Ok(generation.map(|generation| Decision::Clear { fresh, generation }));
                }
                Err(text) => refuse(taken_items, &mut body.log, format!("cannot clear: {text}"))?,
            }
        }
        Command::ContextRewrite(ContextRewrite::Close) => {
            taken_items.take_by(|owner, post| owner.close(Cause::Ended, Some(post)))?;
            return Ok(Some(Decision::Close));
        }
        Command::Folder(change) => {
            // One alone, so that the last to be told of the folders knows what was asked back.
            if fleet.launch.policy.folder_host.is_some() && taken_items.address().id() == FIRST_ID {
                return Ok(Some(Decision::Folder(post, change.clone())));
            }
            let why = "folders are shared with a whole exarchate that an app began: nothing \
                       changed. Ask its first agent there; elsewhere, begin a new one with \
                       `--folder`";
            refuse(taken_items, &mut body.log, why.into())?;
        }
    }
    Ok(None)
}

/// Whether the command was still pending and is now committed.
fn take(
    taken_items: &mut TakenItems<'_>,
    log: &mut AgentLog,
    follow_up: FollowUp,
    tail: Vec<Authored>,
) -> Result<bool, Unavailable> {
    Ok(taken_items
        .take(follow_up, tail, Some(log.context_mut()))?
        .is_some())
}

fn refuse(
    taken_items: &mut TakenItems<'_>,
    log: &mut AgentLog,
    text: String,
) -> Result<(), Unavailable> {
    take(
        taken_items,
        log,
        FollowUp::Nothing,
        vec![Authored::Present(Forensic::Error { text }.into())],
    )
    .map(drop)
}

#[cfg(test)]
mod tests;
