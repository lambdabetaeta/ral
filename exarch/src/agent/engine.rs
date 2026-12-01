//! An agent's ral engine, in-process or over a wire.

use crate::agent::Body;
use crate::app::Scratch;
use crate::bus::AgentAddress;
use crate::record::Forensic;
use crate::shell_eval::{builtins, deferred_sink};
use crate::site::{Silent, site};
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::{IdentityTransport, ProbeError, Severed, Transport};
use ral_core::engine::EngineInstaller;
use ral_core::error::Error;
use ral_core::fact::{
    ConnectionFault, ConnectionFaultProbeRejected, EngineCause, EngineFailure, EngineStep,
    ExarchFailure, HostFailure, ProbeSubject, Reason,
};
use ral_core::path::{CwdPath, EnginePath};
use ral_core::protocol::{Attach, EngineSpec, Root};
use std::sync::Arc;

pub(crate) enum EngineKind {
    Identity(Arc<IdentityTransport>),
    Wire { engine: EngineSpec },
}
pub(crate) enum Engine {
    Identity {
        transport: Arc<IdentityTransport>,
        rebirth: Option<Rebirth>,
    },
    Wire {
        transport: Box<ral_core::carrier::WireTransport>,
        engine: EngineSpec,
    },
}
/// A root engine's recipe; it holds a [`Root`], so no child is ever reborn.
#[derive(Clone)]
pub(crate) struct Rebirth {
    installers: &'static [EngineInstaller],
    engine: EngineSpec,
    root: Root,
    _scratch: Arc<Scratch>,
}
impl Rebirth {
    pub(crate) fn boot(&self) -> Result<Engine, Severed> {
        let attach = Attach::root(self.engine.clone(), self.root.clone());
        Ok(Engine::Identity {
            transport: Arc::new(IdentityTransport::boot(self.installers, &attach)?),
            rebirth: Some(self.clone()),
        })
    }

    /// This recipe under `grants`, moved to `cwd` if one is given.
    pub(crate) fn with_grants_and_cwd(mut self, grants: GrantStack, cwd: Option<CwdPath>) -> Self {
        self.root.grants = grants;
        if let Some(cwd) = cwd {
            self.root.cwd = EnginePath::Host(cwd.into_inner());
        }
        self
    }
}
impl Engine {
    pub(crate) fn root(
        installers: &'static [EngineInstaller],
        cwd: CwdPath,
        grants: GrantStack,
        terminal: ral_core::io::terminal::TerminalState,
        scratch: Arc<Scratch>,
    ) -> Result<Self, Severed> {
        let home = site!(Silent::EngineHome, ral_core::host::home()).unwrap_or_default();
        Rebirth {
            installers,
            engine: EngineSpec {
                terminal,
                ..EngineSpec::new(builtins::INSTALLER_TAG, EnginePath::Host(home.into()))
            },
            root: Root::new(EnginePath::Host(cwd.into_inner()))
                .with_env(scratch.env().clone())
                .with_grants(grants),
            _scratch: scratch,
        }
        .boot()
    }
    /// An engine over a child transport; it cannot be reborn.
    pub(crate) fn child(transport: IdentityTransport) -> Self {
        Self::Identity {
            transport: Arc::new(transport),
            rebirth: None,
        }
    }
    pub(crate) fn wire(
        transport: ral_core::carrier::WireTransport,
        attach: Attach,
    ) -> Result<Self, Severed> {
        let engine = attach.engine.clone();
        transport.attach(attach);
        transport.await_attached()?;
        Ok(Self::Wire {
            transport: Box::new(transport),
            engine,
        })
    }
    pub(crate) fn transport(&self) -> &dyn Transport {
        match self {
            Self::Identity { transport, .. } => &**transport,
            Self::Wire { transport, .. } => &**transport,
        }
    }
    pub(crate) fn kind(&self) -> EngineKind {
        match self {
            Self::Identity { transport, .. } => EngineKind::Identity(transport.clone()),
            Self::Wire { engine, .. } => EngineKind::Wire {
                engine: engine.clone(),
            },
        }
    }
    pub(crate) fn install(&self, address: &AgentAddress, generation: u64) {
        self.transport()
            .set_deferred_sink(deferred_sink(address, generation));
    }
    pub(crate) fn inherit(&self, outgoing: &Self) {
        if let Some(home) = outgoing.transport().unbind() {
            self.transport().bind(home);
        }
    }
    pub(crate) fn severed(&self) -> Option<Severed> {
        self.transport().severed()
    }
    pub(crate) fn read<T>(
        &self,
        subject: ProbeSubject,
        probe: impl FnOnce(&dyn Transport) -> Result<T, ProbeError>,
    ) -> Result<T, Severed> {
        let transport = self.transport();
        probe(transport).map_err(|e| match e {
            ProbeError::Severed(cause) => cause,
            ProbeError::Rejected(cause) => transport.sever(Severed::Faulted(
                ConnectionFault::ProbeRejected(ConnectionFaultProbeRejected {
                    probe: subject,
                    cause,
                }),
            )),
        })
    }
    /// End this engine; `Err` if its teardown is uncertified.
    pub(crate) fn end(&self) -> Result<(), Severed> {
        match self {
            Self::Identity { transport, .. } => transport.end(),
            Self::Wire { transport, .. } => transport.end(),
        }
    }
    pub(crate) fn rebirth(&self) -> Option<Rebirth> {
        match self {
            Self::Identity { rebirth, .. } => rebirth.clone(),
            Self::Wire { .. } => None,
        }
    }
    /// Boot without touching the live transport, recipe, or cancellation scope.
    pub(crate) fn prepare_rebirth(&self) -> Result<Self, String> {
        self.rebirth()
            .ok_or_else(|| Self::CANNOT_REBOOT.to_string())?
            .boot()
            .map_err(|cause| cause.to_string())
    }
    pub(crate) const CANNOT_REBOOT: &str = "/clear cannot start this conversation over: its engine was not booted here; start a new conversation instead";
}
impl Body {
    /// A11: retire each outgoing engine once, retaining uncertified teardown.
    pub(crate) fn retire_engine(&mut self, name: &str, engine: &Engine) {
        if let Err(cause) = engine.end() {
            let failure =
                format!("agent '{name}' ended without certified engine teardown: {cause}");
            self.log
                .record_emitter()
                .emit_or_end(Forensic::TeardownFailed {
                    failure: failure.clone(),
                });
            self.failures.push(failure);
        }
    }
}
pub(crate) fn failure(step: EngineStep, lost: &Severed) -> Error {
    match lost {
        Severed::Refused(wire) => wire.to_error(),
        lost => Error::new(Reason::Host(Box::new(HostFailure::Exarch(
            ExarchFailure::Engine(EngineFailure {
                step,
                cause: EngineCause::Connection(
                    lost.connection_failure()
                        .expect("only Refused has no connection failure"),
                ),
            }),
        )))),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
