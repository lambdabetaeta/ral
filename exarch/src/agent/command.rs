//! Commands are prepared before take-up and applied only after it commits.

use crate::agent::build::FIRST_ID;
use crate::agent::engine::{Engine, failure};
use crate::agent::fleet::Fleet;
use crate::agent::{Body, EngineState, resources, spawn};
use crate::boot::unless_stopped;
use crate::exarchate::{AgentLog, FollowUp, OfferedItem, OfferedItems};
use crate::failure::{AgentFailure, ContextFailure, EngineStep, RecordingFailure};
use crate::provider::state::{self, State};
use crate::provider::{Admission, PickByName};
use crate::record::{
    AgentCommand, Authored, BirthKind, Cause, FolderChange, Forensic, LocalTranscript,
    ModelSelection, PostId, Unavailable, ViewEvent,
};
use ral_core::process::Scope;
use ral_core::sync::LockExt as _;
use std::sync::Arc;

/// A committed decision to apply after releasing `OfferedItems`.
pub(super) enum Decision {
    Clear { fresh: Engine, generation: u64 },
    Close,
    Folder(PostId, FolderChange),
}

/// Take the front command or join; inputs are the caller's. `within` stops a
/// wait for an engine, and a birth it is over for.
pub(super) fn take_front(
    offered: &mut OfferedItems<'_>,
    body: &mut Body,
    state: &EngineState,
    fleet: &Arc<Fleet>,
    within: &Scope,
) -> Result<Option<Decision>, Unavailable> {
    let (post, command) = match offered.front() {
        Some(OfferedItem::Command(post, command)) => (*post, command),
        Some(OfferedItem::Join(_)) => {
            if let Some(id) = offered.join()? {
                body.failures.extend(fleet.join(|who| who.id == id));
            }
            return Ok(None);
        }
        Some(OfferedItem::Input { .. }) => unreachable!("inputs are taken by the caller"),
        None => return Ok(None),
    };
    match command {
        AgentCommand::Rewind(anchor) => {
            let anchor = *anchor;
            match body.log.context().rewindable(anchor) {
                Ok(()) => {
                    let tail = vec![LocalTranscript::Rewound { anchor }.into()];
                    if take(offered, &mut body.log, FollowUp::Nothing, tail)?.is_some() {
                        body.nudges = body.nudges.reborn();
                        body.gauges.context_edited();
                    }
                }
                Err(error) => {
                    let earliest = match (&error, body.log.context().earliest_turn()) {
                        (ContextFailure::NoTurn(_), Some(turn)) => {
                            format!("; the earliest turn that stands is {turn}")
                        }
                        _ => String::new(),
                    };
                    let told =
                        (error.advice().iter()).fold(earliest, |told, advice| told + "; " + advice);
                    refuse(
                        offered,
                        &mut body.log,
                        format!("could not rewind to turn {anchor}: {error}{told}"),
                    )?;
                }
            }
        }
        AgentCommand::Context => {
            let card = body.log.context().card();
            let tail = vec![Authored::Side(ViewEvent::Readout { card }.into())];
            take(offered, &mut body.log, FollowUp::Nothing, tail)?;
        }
        AgentCommand::Resources => {
            let told = match resources::probe(body, state, fleet, offered.address(), within) {
                Ok(card) => ViewEvent::Readout { card }.into(),
                Err(text) => Forensic::SystemNote { text }.into(),
            };
            let tail = vec![Authored::Side(told)];
            take(offered, &mut body.log, FollowUp::Nothing, tail)?;
        }
        AgentCommand::New { name } => {
            let (kind, name) = (BirthKind::New { command: post }, name.clone());
            spawn::human_child(fleet, offered, body, kind, name.as_deref(), within)?;
        }
        AgentCommand::Branch { name } => {
            if offered.address().who().listens() {
                let why = "could not branch: what strangers wrote to this agent stays with it, and \
                           a branch has the rights of the launch. /new starts one without it";
                return refuse(offered, &mut body.log, why.into()).map(|()| None);
            }
            let (kind, name) = (BirthKind::Branch { command: post }, name.clone());
            spawn::human_child(fleet, offered, body, kind, name.as_deref(), within)?;
        }
        AgentCommand::Clear => {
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
                        offered.address().parent().is_none(),
                    );
                    launch
                        .factory
                        .make(origin, within)
                        .map_err(|why| failure(EngineStep::Starting, why).plain())
                });
            match prepared {
                Ok(fresh) => {
                    let generation =
                        offered.take_by(|owner, post| owner.clear(post, &mut body.log, within))?;
                    return Ok(generation.map(|generation| Decision::Clear { fresh, generation }));
                }
                Err(text) => refuse(offered, &mut body.log, format!("cannot clear: {text}"))?,
            }
        }
        AgentCommand::Dismiss => {
            // A refusal of the line would cut the agent, so it is refused here.
            if offered.address().id() == FIRST_ID {
                let why = format!(
                    "{} is the session's first agent, and stays: /clear starts it afresh, and \
                     /quit ends the session, which `--resume` takes up again",
                    offered.address().name()
                );
                return refuse(offered, &mut body.log, why).map(|()| None);
            }
            offered.take_by(|owner, post| owner.close(Cause::Ended, Some(post)))?;
            return Ok(Some(Decision::Close));
        }
        AgentCommand::Folder(change) => {
            // One alone, so that the last to be told of the folders knows what was asked back.
            if fleet.launch.policy.folder_host.is_some() && offered.address().id() == FIRST_ID {
                return Ok(Some(Decision::Folder(post, change.clone())));
            }
            let why = "folders are shared with a whole exarchate that an app began: nothing \
                       changed. Ask its first agent there; elsewhere, begin a new one with \
                       `--folder`";
            refuse(offered, &mut body.log, why.into())?;
        }
        AgentCommand::Model(named) => {
            let named = named.clone();
            switch_model(offered, body, fleet, &named, within)?;
        }
    }
    Ok(None)
}

/// Take the front `/model`, which a client that cannot be built refuses, or a stop meanwhile.
fn switch_model(
    offered: &mut OfferedItems<'_>,
    body: &mut Body,
    fleet: &Arc<Fleet>,
    named: &PickByName,
    within: &Scope,
) -> Result<(), Unavailable> {
    let policy = &fleet.launch.policy;
    let (writer, scope) = (body.log.emitter().clone(), within.clone());
    // Read under the writer's lock, where a stop strikes.
    let admit: Admission = Arc::new(move |_| {
        let live = writer.with_admission(|| !scope.is_cancelled());
        (live.map_err(|why| why.failure())?.then_some(())).ok_or(RecordingFailure::Ended)
    });
    let (source, pick) = (Arc::clone(&policy.provider_source), named.clone());
    let cap = policy.max_tokens;
    // A service has 30 s for each request, which a stop does not wait out.
    let built = unless_stopped(within, move || {
        let choice = source.choice(&pick)?;
        source.build(&choice, &pick.tuning, cap, &admit)
    });
    // Asked again: the wait looks only now and then, and a stop may have ended the build.
    let built = match within.cause() {
        Some(why) => Err(AgentFailure::OverFirst(why).to_string()),
        None => built
            .map_err(|why| format!("no thread to ask its service on: {why}"))
            .and_then(|built| built.expect("only a stop or a panic leaves the build")),
    };
    match built {
        Ok(client) => {
            let follow_up = FollowUp::Model(client.selected().clone());
            if let Some(line) = take(offered, &mut body.log, follow_up, Vec::new())? {
                let certified = fleet.exarchate.certify(line);
                save_switch(fleet, line, client.selected(), &certified);
                certified?;
                body.client = client;
            }
        }
        Err(error) => refuse(
            offered,
            &mut body.log,
            format!("could not switch to {}: {error}", named.model),
        )?,
    }
    Ok(())
}

/// Save the switch that became `line` for the next launch, once `certified`, unless a
/// later line's is saved.
fn save_switch(
    fleet: &Fleet,
    line: u64,
    selected: &ModelSelection,
    certified: &Result<(), Unavailable>,
) {
    let saved = (certified.as_ref().map_err(ToString::to_string)).and_then(|()| {
        let mut saved = fleet.launch.policy.saved_model.lock_ignore_poison();
        if line > saved.line {
            let project = saved.project.as_ref().map_err(Clone::clone)?;
            state::save(project, &State::of(selected))?;
            saved.line = line;
        }
        drop(saved);
        Ok(())
    });
    if let Err(why) = saved {
        fleet.exarchate.live().trouble(format!(
            "the choice of {} is not saved, so the next launch opens on the one before: {why}",
            selected.model
        ));
    }
}

/// The command's line, if it was still pending and is now committed.
fn take(
    offered: &mut OfferedItems<'_>,
    log: &mut AgentLog,
    follow_up: FollowUp,
    tail: Vec<Authored>,
) -> Result<Option<u64>, Unavailable> {
    let taken = offered.take(follow_up, tail, Some(log.context_mut()))?;
    Ok(taken.map(|(commit, _)| commit.number()))
}

fn refuse(
    offered: &mut OfferedItems<'_>,
    log: &mut AgentLog,
    text: String,
) -> Result<(), Unavailable> {
    take(
        offered,
        log,
        FollowUp::Nothing,
        vec![Authored::Side(Forensic::Error { text }.into())],
    )
    .map(drop)
}

#[cfg(test)]
mod tests;
