//! Unified VM and Host runtime lifecycle for desktop conversations.

use crate::product::{Product, RuntimeMode, Shared, StartOptions};
use crate::wire::Survivors;
use exarch::host::{EngineLost, Gate, Hold, RebindMode, RebindOutcome};
use exarch::port::{BusReceiver, Port};
use exarch::record::AgentId;
use exarch::vm::Guest;
use ral_core::carrier::Severed;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, shown};
use std::path::PathBuf;
use std::sync::Arc;
use vm_manager::{FolderName, MountError, Share, StopEvidence, UnmountError, Withdrawn};

pub(crate) struct HostRuntime {
    pub(crate) host: exarch::host::Host,
    pub(crate) root: AgentId,
    pub(crate) cwd: CwdPath,
    pub(crate) scratch: Arc<exarch::app::Scratch>,
    pub(crate) product: &'static Product,
    pub(crate) options: StartOptions,
    pub(crate) shell_restarted: bool,
}

pub(crate) enum Runtime {
    Vm(Guest),
    Host(HostRuntime),
}

pub(crate) enum ShareResult {
    Added,
    Refused(String),
    Ended { why: String, stop: StopEvidence },
}

pub(crate) enum WithdrawResult {
    Withdrawn(Withdrawn),
    Busy(String),
    Refused(String),
    Ended { why: String, stop: StopEvidence },
}

impl Runtime {
    pub(crate) fn mode(&self) -> RuntimeMode {
        match self {
            Self::Vm(_) => RuntimeMode::Vm,
            Self::Host(_) => RuntimeMode::Host,
        }
    }

    pub(crate) fn host_cwd(&self) -> Option<PathBuf> {
        match self {
            Self::Vm(_) => None,
            Self::Host(h) => Some(h.cwd.as_path().to_path_buf()),
        }
    }

    pub(crate) fn root(&self) -> AgentId {
        match self {
            Self::Vm(g) => g.root(),
            Self::Host(h) => h.root,
        }
    }

    pub(crate) fn port(&self) -> Port {
        match self {
            Self::Vm(g) => g.port(),
            Self::Host(h) => h.host.port(),
        }
    }

    pub(crate) fn release(&self) -> bool {
        match self {
            Self::Vm(g) => g.release(),
            Self::Host(h) => h.host.release(h.root),
        }
    }

    pub(crate) fn revoke(&self) -> Option<Gate> {
        match self {
            Self::Vm(g) => g.revoke(),
            Self::Host(h) => h.host.revoke(h.root).ok(),
        }
    }

    pub(crate) fn hold(&self) -> Option<Hold> {
        match self {
            Self::Vm(g) => g.hold(),
            Self::Host(h) => h.host.try_hold(),
        }
    }

    pub(crate) fn feed(&self) -> &BusReceiver {
        match self {
            Self::Vm(g) => g.feed(),
            Self::Host(h) => h.host.feed(),
        }
    }

    pub(crate) fn run_dir(&self) -> &OwnDir {
        match self {
            Self::Vm(g) => g.run_dir(),
            Self::Host(h) => h.host.run_dir(),
        }
    }

    pub(crate) fn engine_lost(&self, cause: &Severed) -> String {
        let lost = EngineLost::running(cause, self.run_dir());
        if let Self::Vm(g) = self {
            g.capture(&lost);
        }
        lost.to_string()
    }

    pub(crate) fn folder_path(&self, name: &FolderName, share: &Share) -> String {
        match self {
            Self::Vm(_) => format!("{}/{}", guest_abi::layout::WORK, name.as_str()),
            Self::Host(_) => shown(&share.folder),
        }
    }

    pub(crate) fn take_shell_restarted(&mut self) -> bool {
        match self {
            Self::Vm(_) => false,
            Self::Host(h) => std::mem::replace(&mut h.shell_restarted, false),
        }
    }

    pub(crate) fn share(
        &mut self,
        name: &FolderName,
        share: &Share,
        next_shared: &Shared,
        hold: &mut Hold,
    ) -> ShareResult {
        match self {
            Self::Vm(g) => match g.mount(name, share) {
                Ok(()) => ShareResult::Added,
                Err(MountError::Refused(error)) => {
                    ShareResult::Refused(format!("{}.", error.worded(|path| shown(path))))
                }
                Err(MountError::Ended { why, stop }) => ShareResult::Ended { why, stop },
            },
            Self::Host(h) => match rebind_host(
                h,
                next_shared,
                hold,
                RebindMode::SpareBusy,
                "the assistant ended before sharing the folder",
                "previous workspace commands could not be confirmed stopped",
            ) {
                HostRebind::Rebound => ShareResult::Added,
                HostRebind::Busy(workers) => ShareResult::Refused(format!(
                    "cannot add folder while background commands or helpers are still running ({}); wait for them to finish first.",
                    workers.join(", ")
                )),
                HostRebind::Refused(why) => ShareResult::Refused(why),
                HostRebind::Ended { why, stop } => ShareResult::Ended { why, stop },
            },
        }
    }

    pub(crate) fn withdraw(
        &mut self,
        name: &FolderName,
        remaining_shared: &Shared,
        survivors: Survivors,
        hold: &mut Hold,
    ) -> WithdrawResult {
        match self {
            Self::Vm(g) => match g.unmount(name, survivors.into()) {
                Ok(w) => WithdrawResult::Withdrawn(w),
                Err(UnmountError::Busy(w)) => WithdrawResult::Busy(w),
                Err(UnmountError::Refused(error)) => {
                    WithdrawResult::Refused(format!("{}.", error.worded(|path| shown(path))))
                }
                Err(UnmountError::Ended { why, stop }) => WithdrawResult::Ended { why, stop },
            },
            Self::Host(h) => {
                let mode = match survivors {
                    Survivors::Spare => RebindMode::SpareBusy,
                    Survivors::Stop => RebindMode::DismissAll,
                };
                match rebind_host(
                    h,
                    remaining_shared,
                    hold,
                    mode,
                    "the assistant ended before withdrawing the folder",
                    "background commands could not be confirmed stopped after withdrawal",
                ) {
                    HostRebind::Rebound => WithdrawResult::Withdrawn(Withdrawn::Removed),
                    HostRebind::Busy(workers) => WithdrawResult::Busy(workers.join(", ")),
                    HostRebind::Refused(why) => WithdrawResult::Refused(why),
                    HostRebind::Ended { why, stop } => WithdrawResult::Ended { why, stop },
                }
            }
        }
    }

    pub(crate) fn end(self) -> Result<(), String> {
        match self {
            Self::Vm(g) => g.end(),
            Self::Host(h) => {
                let failures = h.host.end();
                drop(h.scratch);
                if failures.is_empty() {
                    Ok(())
                } else {
                    Err(failures.join("\n"))
                }
            }
        }
    }
}

enum HostRebind {
    Rebound,
    Busy(Vec<String>),
    Refused(String),
    Ended { why: String, stop: StopEvidence },
}

fn rebind_host(
    h: &mut HostRuntime,
    shared: &Shared,
    hold: &mut Hold,
    mode: RebindMode,
    ended_early: &str,
    teardown_why: &str,
) -> HostRebind {
    let (grants, cwd) = match (h.product.host_workspace)(&h.options, shared, &h.scratch) {
        Ok(res) => res,
        Err(e) => return HostRebind::Refused(e),
    };
    let system = match (h.product.host_prompt)(&h.options, shared, &grants, &cwd) {
        Ok(sys) => sys,
        Err(e) => return HostRebind::Refused(e),
    };
    let next_cwd = cwd.clone();
    match h
        .host
        .rebind_engine(h.root, hold, grants, Some(cwd), Some(system), mode)
    {
        Ok(RebindOutcome::Rebound { teardown_failures }) => {
            h.cwd = next_cwd;
            h.shell_restarted = true;
            if teardown_failures.is_empty() {
                HostRebind::Rebound
            } else {
                HostRebind::Ended {
                    why: teardown_why.into(),
                    stop: StopEvidence::Unconfirmed {
                        why: teardown_failures.join("; "),
                    },
                }
            }
        }
        Ok(RebindOutcome::Failed(why)) => HostRebind::Refused(why),
        Ok(RebindOutcome::Busy { workers }) => HostRebind::Busy(workers),
        Err(_) => HostRebind::Ended {
            why: ended_early.into(),
            stop: StopEvidence::Confirmed,
        },
    }
}
