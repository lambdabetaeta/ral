//! Every agent attends on its own, joined thread.

use crate::agent::build::Parent;
use crate::agent::fleet::Fleet;
use crate::agent::nursery::{Joined, Teardown};
use crate::agent::{Agent, Body};
use crate::bus::{AgentAddress, Input, Publisher, WORKER_PANIC_PREFIX, panic_msg};
use crate::record::{BlockId, Born, ChildStatus, Display, Forensic, Memory, Transient, Verdict};
use ral_core::error::Error;
use ral_core::protocol::{FreshSession, Origin};
use std::io;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::thread;

/// A thread that would not start; the agent was torn down without one.
#[derive(Debug)]
pub(crate) struct LaunchError {
    pub(crate) cause: io::Error,
    pub(crate) failures: Vec<String>,
}

/// Publishes `Died`, then queues a join in the parent's mailbox.
struct Terminal {
    publisher: Arc<Publisher>,
    address: AgentAddress,
    recorder: crate::record::Emitter,
    completion: Option<Vec<String>>,
}
impl Terminal {
    fn complete(&mut self, mut teardown: Teardown) -> Teardown {
        if let Err(failure) = self.recorder.sync() {
            self.publisher.transient(
                self.address.id(),
                Transient::Fault {
                    text: failure.to_string(),
                },
            );
            teardown.failures.push(failure.to_string());
        }
        self.completion = Some(teardown.failures.clone());
        teardown
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        self.publisher.transient(
            self.address.id(),
            Transient::Died {
                failures: self.completion.take().unwrap_or_else(|| {
                    vec!["agent thread ended without a completed teardown result".into()]
                }),
            },
        );
        if let Some(parent) = self.address.parent() {
            parent.queue_join(self.address.id());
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
    ) -> Result<Joined<Teardown>, LaunchError> {
        self.launch_with(born, first, |_| {})
    }

    pub(crate) fn launch_with(
        mut self,
        born: Born,
        first: Option<Input>,
        stage: impl FnOnce(&mut Self),
    ) -> Result<Joined<Teardown>, LaunchError> {
        let (handoff, receipt) = sync_channel::<Self>(1);
        let spawned = thread::Builder::new()
            .name(format!("exarch-agent-{}", self.id()))
            .stack_size(8 * 1024 * 1024)
            .spawn(move || match receipt.recv() {
                Ok(agent) => live(agent),
                // The launcher unwound before the handoff: nothing attended.
                Err(_) => Teardown {
                    failures: Vec::new(),
                },
            });
        let thread = match spawned {
            Ok(thread) => Joined::new(thread),
            Err(cause) => {
                return Err(LaunchError {
                    cause,
                    failures: self.discard(),
                });
            }
        };
        // On unwind, close the handoff before joining the waiting thread.
        let send = handoff;
        let id = self.id();
        let publisher = &self.fleet.bus;
        self.seam().attach_with(|| {
            publisher.born(id, born);
            publisher.sink(id)
        });
        stage(&mut self);
        if let Some(first) = first {
            let _posted = self.address().post(first);
        }
        send.send(self).expect("a spawned thread awaits its agent");
        Ok(thread)
    }

    /// Tear down an agent no thread attended: its failures, a failed last
    /// record among them.
    pub(crate) fn discard(mut self) -> Vec<String> {
        let recorder = self.seam().clone();
        let mut failures = self.teardown().failures;
        drop(self);
        failures.extend(recorder.sync().err().map(|f| f.to_string()));
        failures
    }
}

/// Attend, then notify the fleet and parent, also on unwind.
fn live(agent: Agent) -> Teardown {
    let mut terminal = Terminal {
        address: agent.address().clone(),
        recorder: agent.seam().clone(),
        publisher: Arc::clone(&agent.fleet.bus),
        completion: None,
    };
    let teardown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| agent.run()))
        .unwrap_or_else(|payload| {
            let failure = format!("{WORKER_PANIC_PREFIX}{}", panic_msg(&payload));
            terminal.recorder.emit_or_end(Forensic::Error {
                text: failure.clone(),
            });
            let _reported = terminal.address.deliver_report(ChildStatus::Failed(
                crate::record::ChildFailure::Panicked(failure.clone()),
            ));
            Teardown {
                failures: vec![failure],
            }
        });
    terminal.complete(teardown)
}

/// Open and launch a new child of the human, with a fresh engine.
pub(super) fn human_child(
    fleet: &Arc<Fleet>,
    body: &mut Body,
    memory: Memory,
    name: Option<String>,
) -> Result<AgentAddress, String> {
    let registry = &fleet.registry;
    let reserved = name
        .map_or_else(|| Ok(registry.unnamed()), |name| registry.name(&name))
        .map_err(|error| error.to_string())?;
    let recipe = fleet.launch.recipe();
    let engine = fleet
        .launch
        .location
        .make(Origin::Fresh(FreshSession {
            console: true,
            ..recipe.engine
        }))
        .map_err(|unbooted| Error::from(unbooted).to_string())?;
    let inherited = (memory == Memory::Mnemon).then(|| body.log.inherited_context());
    let root = Agent::born(
        fleet,
        Parent::Human,
        reserved,
        engine,
        &recipe.template,
        body.client.clone(),
        inherited,
    )
    .map_err(|error| error.to_string())?;
    let name = root.address().name().to_owned();
    let tool = match memory {
        Memory::Amnemon => "/new",
        Memory::Mnemon => "/branch",
    };
    let recorder = body.log.seam();
    let call = recorder
        .emit(Display::ToolCall {
            tool: tool.to_string(),
            cmd: "(waiting for you)".to_string(),
            summary: Some(format!("Agent {name} spawned ({tool}).")),
        })
        .ok()
        .map(|recorded| BlockId::new(recorded.locus().seq()));
    // Settled at launch, so no later effect can join it.
    let settle = |failed| {
        if let Some(call) = call {
            recorder.emit_or_end(Display::Verdict {
                call,
                verdict: Verdict::of("", failed),
            });
        }
    };
    let address = root.address().clone();
    let born = Born {
        log_dir: root.log_dir().clone(),
        name,
        parent: None,
        resumed: None,
        reader: root.seam().reader(),
    };
    let thread = match root.launch(born, None) {
        Ok(thread) => thread,
        Err(error) => {
            settle(true);
            body.failures.extend(error.failures);
            return Err(format!(
                "could not spawn a worker thread for agent {}: {}",
                address.id(),
                error.cause
            ));
        }
    };
    fleet.adopt(address.clone(), thread);
    settle(false);
    Ok(address)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
