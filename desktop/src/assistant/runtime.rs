//! One assistant runtime, in a machine or on the host, and the folder changes made through it.

use crate::product::{Product, RuntimeMode, Shared, StartOptions};
use crate::wire::Survivors;
use exarch::host::{Ended, Hold, Host, RebindMode, RebindOutcome};
use exarch::record::AgentId;
use exarch::vm::Guest;
use ral_core::authority::policy::{Baseline, FsOp, GrantStack};
use ral_core::path::{LeafMode, shown, spelled, walk_lenient};
use std::path::Path;
use std::sync::Arc;
use vm_manager::{FolderName, MountError, Share, StopEvidence, UnmountError, Withdrawn};

pub(crate) struct HostRuntime {
    pub(crate) host: Host,
    pub(crate) root: AgentId,
    pub(crate) scratch: Arc<exarch::app::Scratch>,
    pub(crate) product: &'static Product,
    pub(crate) options: StartOptions,
    /// The host's system reads, beside the stack in judging what the session can read.
    pub(crate) baseline: Baseline,
}

pub(crate) enum Runtime {
    Vm(Guest, exarch::app::RunLock),
    Host(HostRuntime),
}

/// What a withdrawal proves of the folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Proof {
    /// The machine's own certificate.
    Vm(Withdrawn),
    /// The session runs under a new stack; `readable` when it still admits reading the folder.
    Host { readable: bool },
}

/// Why a folder change was not made.
pub(crate) enum Unmade {
    /// Commands left running may hold the folder; nothing changed. Names them.
    Busy(String),
    /// Nothing changed.
    Refused(String),
    /// The runtime ended for `why`; `stop` is what is known of its stopping.
    Ended { why: String, stop: StopEvidence },
}

impl Runtime {
    pub(crate) fn host(&self) -> &Host {
        match self {
            Self::Vm(g, _) => g.host(),
            Self::Host(h) => &h.host,
        }
    }

    pub(crate) fn mode(&self) -> RuntimeMode {
        match self {
            Self::Vm(..) => RuntimeMode::Vm,
            Self::Host(_) => RuntimeMode::Host,
        }
    }

    pub(crate) fn root(&self) -> AgentId {
        match self {
            Self::Vm(g, _) => g.root(),
            Self::Host(h) => h.root,
        }
    }

    pub(crate) fn folder_path(&self, name: &FolderName, share: &Share) -> String {
        match self {
            Self::Vm(..) => format!("{}/{}", guest_abi::layout::WORK, name.as_str()),
            Self::Host(_) => shown(&share.folder),
        }
    }

    /// Share `share` as `name`; `next` is everything shared once it is.
    pub(crate) fn share(
        &self,
        name: &FolderName,
        share: &Share,
        next: &Shared,
        hold: &mut Hold,
    ) -> Result<(), Unmade> {
        match self {
            Self::Vm(g, _) => g.mount(name, share).map_err(|error| match error {
                MountError::Refused(error) => {
                    Unmade::Refused(format!("{}.", error.worded(|path| shown(path))))
                }
                MountError::Ended { why, stop } => Unmade::Ended { why, stop },
            }),
            Self::Host(h) => rebind(h, next, hold, RebindMode::SpareBusy).map(drop),
        }
    }

    /// Withdraw `share`, shared as `name`; `rest` is everything shared once it is not.
    pub(crate) fn withdraw(
        &self,
        name: &FolderName,
        share: &Share,
        rest: &Shared,
        survivors: Survivors,
        hold: &mut Hold,
    ) -> Result<Proof, Unmade> {
        match self {
            Self::Vm(g, _) => g
                .unmount(name, survivors.into())
                .map(Proof::Vm)
                .map_err(|error| match error {
                    UnmountError::Busy(survivors) => Unmade::Busy(survivors),
                    UnmountError::Refused(error) => {
                        Unmade::Refused(format!("{}.", error.worded(|path| shown(path))))
                    }
                    UnmountError::Ended { why, stop } => Unmade::Ended { why, stop },
                }),
            Self::Host(h) => {
                let mode = match survivors {
                    Survivors::Spare => RebindMode::SpareBusy,
                    Survivors::Stop => RebindMode::DismissAll,
                };
                let stack = rebind(h, rest, hold, mode)?;
                Ok(Proof::Host {
                    readable: reads(&stack, &h.baseline, &share.folder),
                })
            }
        }
    }

    pub(crate) fn end(self) -> Result<(), String> {
        match self {
            Self::Vm(guest, lock) => {
                let result = guest.end();
                drop(lock);
                result
            }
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

/// Rebind the root to `shared`, returning the stack it now runs under.
fn rebind(
    h: &HostRuntime,
    shared: &Shared,
    hold: &mut Hold,
    mode: RebindMode,
) -> Result<GrantStack, Unmade> {
    let (house, profile) = (&h.product.house, h.options.profile);
    let (stack, cwd) =
        (house.host_workspace)(profile, shared, &h.scratch).map_err(Unmade::Refused)?;
    let system = (house.host_prompt)(profile, shared, &stack, &cwd).map_err(Unmade::Refused)?;
    let outcome = hold.rebind(h.root, stack.clone(), Some(cwd), Some(system), mode);
    apply_rebind_outcome(outcome, stack)
}

fn apply_rebind_outcome(
    outcome: Result<RebindOutcome, Ended>,
    stack: GrantStack,
) -> Result<GrantStack, Unmade> {
    // Only `host.end()` certifies a root's teardown, and it runs after this outcome is told.
    let unconfirmed = || StopEvidence::Unconfirmed {
        why: "nothing has yet confirmed that the commands it started have stopped".into(),
    };
    match outcome {
        Ok(RebindOutcome::Rebound) => Ok(stack),
        Ok(RebindOutcome::Ended { teardown_failures }) => Err(Unmade::Ended {
            why: "commands from before the change could not be confirmed stopped".into(),
            stop: if teardown_failures.is_empty() {
                unconfirmed()
            } else {
                StopEvidence::Unconfirmed {
                    why: teardown_failures.join("; "),
                }
            },
        }),
        Ok(RebindOutcome::Busy { workers }) => Err(Unmade::Busy(workers.join(", "))),
        Ok(RebindOutcome::Failed(why)) => Err(Unmade::Refused(why)),
        Ok(RebindOutcome::LogRefused(why)) => Err(Unmade::Ended {
            why: format!("the conversation's log refused the new instructions: {why}"),
            stop: unconfirmed(),
        }),
        Err(_) => Err(Unmade::Ended {
            why: "the assistant had already ended".into(),
            stop: unconfirmed(),
        }),
    }
}

/// Whether `stack` admits reading `folder`; a folder that cannot be walked is not proved unread.
fn reads(stack: &GrantStack, baseline: &Baseline, folder: &Path) -> bool {
    spelled(folder)
        .ok()
        .and_then(|at| walk_lenient(&at, LeafMode::Follow).ok())
        .is_none_or(|trace| stack.admits_fs(baseline, FsOp::Read, &trace))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::workshop;
    use exarch::app::{EXARCH, Scratch};
    use exarch::policy::{Profile, for_workspace};

    #[test]
    fn a_withdrawn_folder_is_unread_only_where_the_new_stack_says_so() {
        let dir = workshop("runtime-reads");
        let (kept, gone) = (dir.path().join("kept"), dir.path().join("gone"));
        for folder in [&kept, &gone] {
            std::fs::create_dir(folder).expect("fixture folder");
        }
        let scratch = Scratch::for_test(EXARCH, "runtime-reads").expect("scratch");
        let stack = |profile| {
            for_workspace(profile, &[(kept.clone(), false)], &scratch)
                .expect("a workspace stack")
                .0
        };
        let baseline = Baseline::default();
        let confined = stack(Profile::Confined);
        assert!(reads(&confined, &baseline, &kept));
        assert!(!reads(&confined, &baseline, &gone));
        assert!(reads(&stack(Profile::Dangerous), &baseline, &gone));
    }

    #[test]
    fn an_uncertified_retirement_is_an_ended_change() {
        let teardown_failures = vec!["worker survived".into()];
        let outcome = Ok(RebindOutcome::Ended { teardown_failures });
        let ended = apply_rebind_outcome(outcome, GrantStack::default());
        assert!(matches!(
            ended,
            Err(Unmade::Ended {
                stop: StopEvidence::Unconfirmed { ref why },
                ..
            }) if why == "worker survived"
        ));
    }
}
