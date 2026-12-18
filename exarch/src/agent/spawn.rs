//! Every agent attends on its own, joined thread.

use crate::agent::build::Parent;
use crate::agent::location::BootFailure;
use crate::agent::nursery::{Joined, Teardown};
use crate::agent::{Agent, AgentHandle};
use crate::bus::{Emitter, Input, WORKER_PANIC_PREFIX, panic_msg};
use crate::record::{
    BlockId, Born, ChildStatus, Display, Forensic, Memory, Transient, Unavailable, Verdict,
};
use ral_core::error::Error;
use ral_core::protocol::Origin;
use std::io;
use std::sync::mpsc::sync_channel;
use std::thread;

/// A thread that would not start; the agent was torn down without one.
#[derive(Debug)]
pub(crate) struct LaunchError {
    pub(crate) cause: io::Error,
    pub(crate) failures: Vec<String>,
}

/// Publishes `Died`, then posts `Gone` to the parent, when dropped.
struct Terminal {
    emit: Emitter,
    handle: AgentHandle,
    recorder: crate::record::Emitter,
    completion: Option<Vec<String>>,
}
impl Terminal {
    fn complete(&mut self, mut teardown: Teardown) -> Teardown {
        if let Err(failure) = self.recorder.sync() {
            announce(&failure, &self.emit);
            teardown.failures.push(failure.to_string());
        }
        self.completion = Some(teardown.failures.clone());
        teardown
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        self.emit.fleet_sink().transient(Transient::Died {
            failures: self.completion.take().unwrap_or_else(|| {
                vec!["agent thread ended without a completed teardown result".into()]
            }),
        });
        if let Some(parent) = self.handle.parent() {
            parent.0.address.gone(self.handle.id());
        }
    }
}

impl Agent {
    /// Attend on a joined thread of its own, `first` queued first. The agent
    /// is handed over only once its thread runs: a failed spawn discards it.
    pub(crate) fn launch(
        self,
        born: Born,
        first: Option<Input>,
        emit: &Emitter,
    ) -> Result<Joined<Teardown>, LaunchError> {
        let (handoff, receipt) = sync_channel::<(Self, Emitter)>(1);
        let spawned = thread::Builder::new()
            .name(format!("exarch-agent-{}", self.id()))
            .stack_size(8 * 1024 * 1024)
            .spawn(move || match receipt.recv() {
                Ok((agent, emit)) => live(agent, emit),
                // The launcher unwound before the handoff: nothing attended.
                Err(_) => Teardown {
                    failures: Vec::new(),
                },
            });
        let thread = match spawned {
            Ok(thread) => thread,
            Err(cause) => {
                return Err(LaunchError {
                    cause,
                    failures: self.discard(),
                });
            }
        };
        let emit = emit.child(self.id(), born);
        if let Some(first) = first {
            let _posted = self.handle.0.address.post(first);
        }
        handoff
            .send((self, emit))
            .expect("a spawned thread awaits its agent");
        Ok(Joined::new(thread))
    }

    /// Tear down an agent no thread attended: its failures, a failed last
    /// record among them.
    pub(crate) fn discard(mut self) -> Vec<String> {
        let recorder = self.recorder();
        let mut failures = self.teardown().failures;
        drop(self);
        failures.extend(recorder.sync().err().map(|f| f.to_string()));
        failures
    }
}

/// A launched agent's thread: its life, then `Died` and `Gone`, also on unwind.
fn live(agent: Agent, emit: Emitter) -> Teardown {
    let mut terminal = Terminal {
        handle: agent.handle(),
        recorder: agent.recorder(),
        emit,
        completion: None,
    };
    let teardown =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| agent.run(&terminal.emit)))
            .unwrap_or_else(|payload| {
                let failure = format!("{WORKER_PANIC_PREFIX}{}", panic_msg(&payload));
                terminal.recorder.emit_or_end(Forensic::Error {
                    text: failure.clone(),
                });
                let _reported = terminal.handle.report(ChildStatus::Failed(
                    crate::record::ChildFailure::Panicked(failure.clone()),
                ));
                Teardown {
                    failures: vec![failure],
                }
            });
    terminal.complete(teardown)
}

/// Announce a recording failure at its owner's end, on `emit`'s fleet
/// channel, which the failed writer cannot block.
pub(crate) fn announce(failure: &Unavailable, emit: &Emitter) {
    emit.fleet_sink().transient(Transient::Fault {
        text: failure.to_string(),
    });
}

/// Open and launch a new child of the human, with a fresh engine.
pub(crate) fn human_child(
    session: &mut Agent,
    memory: Memory,
    name: Option<String>,
    emit: &Emitter,
) -> Result<crate::agent::AgentHandle, String> {
    let registry = &session.fleet.registry;
    let reserved = name
        .map_or_else(|| Ok(registry.unnamed()), |name| registry.name(&name))
        .map_err(|error| error.to_string())?;
    let recipe = session.fleet.launch.recipe();
    let engine = match session
        .fleet
        .launch
        .location
        .make(Origin::Recipe(recipe.engine.with_console(true)))
    {
        Ok(engine) => engine,
        Err(BootFailure {
            cause,
            uncertified: None,
        }) => return Err(Error::from(cause).to_string()),
        Err(BootFailure {
            cause,
            uncertified: Some(why),
        }) => {
            return Err(format!(
                "{}\n{}",
                Error::from(cause),
                session.body.record_unused(&why)
            ));
        }
    };
    let inherited = (memory == Memory::Mnemon).then(|| session.body.log.inherited_context());
    let root = Agent::born(
        &session.fleet,
        Parent::Human,
        reserved,
        engine,
        &recipe.template,
        session.body.client.clone(),
        inherited,
    )
    .map_err(|error| error.to_string())?;
    let name = root.handle.0.name.clone();
    let tool = match memory {
        Memory::Amnemon => "/new",
        Memory::Mnemon => "/branch",
    };
    let call = session
        .recorder()
        .emit(Display::ToolCall {
            tool: tool.to_string(),
            cmd: "(waiting for you)".to_string(),
            summary: Some(format!("Agent {name} spawned ({tool}).")),
        })
        .ok()
        .map(|recorded| BlockId::new(recorded.locus().seq()));
    // Settled at launch, so no later effect can join it.
    let settle = |session: &Agent, failed| {
        if let Some(call) = call {
            session.recorder().emit_or_end(Display::Verdict {
                call,
                verdict: Verdict::of("", failed),
            });
        }
    };
    let handle = root.handle();
    let born = Born {
        log_dir: root.log_dir().clone(),
        name,
        parent: None,
        resumed: None,
        reader: root.recorder().reader(),
    };
    let thread = match root.launch(born, None, emit) {
        Ok(thread) => thread,
        Err(error) => {
            settle(session, true);
            session.body.failures.extend(error.failures);
            return Err(format!(
                "could not spawn a worker thread for agent {}: {}",
                handle.id(),
                error.cause
            ));
        }
    };
    session.fleet.adopt(handle.clone(), thread);
    settle(session, false);
    Ok(handle)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
