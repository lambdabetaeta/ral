//! Shared folders and one dual-mode assistant runtime (`Vm` or `Host`).

use super::accounts::{Selected, select_account};
use super::baseline::{self, Baseline, Taken};
use super::gate::Seat;
use super::runtime::{HostRuntime, Proof, Runtime, Unmade};
use crate::folder::changes::{JobReport, job_report};
use crate::folder::diff::{self, Texts};
use crate::folder::grant;
use crate::folder::manifest::{Manifest, Stop};
use crate::product::{Product, RuntimeMode, Shared, StartOptions};
use crate::wire::{
    Choice, ChosenFolder, FolderAccount, FolderChange, FolderOutcome, Opening, Survivors,
    TenureDto, TenureId, Withdrawal,
};
use exarch::host::{Admission, HELPER_IDLE, Hold, Host, LaunchConfig, LaunchEngine};
use exarch::port::{BusReceiver, Port};
use exarch::provider::{self, Bureau, Holdings, Pool};
use exarch::record::AgentId;
use exarch::vm::{Folder, Guest};
use ral_core::carrier::Disconnect;
use ral_core::io::terminal::TerminalState;
use ral_core::path::{XdgKind, shown};
use std::sync::Arc;
use std::time::SystemTime;
use vm_manager::{FolderName, Share, StopEvidence, Withdrawn};

/// One sharing of a folder, from its addition to its withdrawal.
struct Tenure {
    name: FolderName,
    folder: Folder,
    ledger: Ledger,
    /// `None` while shared.
    withdrawn: Option<Proof>,
}

/// A folder's account: a read-only folder has none.
enum Ledger {
    ReadOnly,
    /// `latest` is `None` until the first walk after sharing began.
    Kept {
        baseline: Manifest,
        /// Under diff review, each file's text as sharing began.
        texts: Option<Texts>,
        latest: Option<Result<JobReport, String>>,
    },
    /// The conversation ended while the folder was shared, after its last walk, for `why`.
    Void {
        why: String,
    },
}

impl Ledger {
    fn of((baseline, texts): Taken) -> Self {
        Self::Kept {
            baseline,
            texts,
            latest: None,
        }
    }
}

impl Tenure {
    fn shared(&self) -> bool {
        self.withdrawn.is_none()
    }

    /// The folder as the user knows it.
    fn label(&self) -> String {
        self.folder.root().to_string()
    }

    fn share(&self) -> Share {
        Share {
            folder: self.folder.root().as_path().to_path_buf(),
            read_only: matches!(self.ledger, Ledger::ReadOnly),
        }
    }

    fn account(&self) -> Option<FolderAccount> {
        match &self.ledger {
            Ledger::ReadOnly => None,
            Ledger::Kept { latest, .. } => latest.as_ref().map(FolderAccount::of),
            Ledger::Void { why } => Some(FolderAccount::Unavailable { why: why.clone() }),
        }
    }

    fn walk(&mut self, product: &Product, stop: &Stop) {
        if let Ledger::Kept {
            baseline,
            texts,
            latest,
        } = &mut self.ledger
        {
            let root = self.folder.root().as_path();
            let began = SystemTime::now();
            let after = Manifest::of_folder_via(root, product, stop, &mut |_so_far| {});
            let last = (latest.take().and_then(Result::ok)).map_or_default(|report| report.diffs);
            *latest = Some(after.map(|after| {
                let report = job_report(baseline, &after);
                let diffs = texts
                    .as_ref()
                    .map_or_default(|texts| diff::diffs(&report, texts, &after, began, root, last));
                JobReport { diffs, ..report }
            }));
        }
    }
}

/// Reports the files walked so far in the named folder's opening walk.
pub(crate) type Progress = Arc<dyn Fn(&FolderName, u64) + Send + Sync>;

/// A human's change, judged and prepared before anything is exposed.
pub(crate) enum Step {
    /// Only the exposure is left. `baseline` is `None` for a read-only folder.
    Share {
        name: FolderName,
        folder: Folder,
        baseline: Option<Result<Taken, String>>,
    },
    Withdraw {
        tenure: TenureId,
        survivors: Survivors,
    },
    Refuse {
        message: String,
    },
}

pub(crate) struct Conversation {
    product: &'static Product,
    options: StartOptions,
    runtime: Runtime,
    /// Append-only: a tenure's index is its id.
    tenures: Vec<Tenure>,
    /// Stops every walk once the window moves on.
    stop: Stop,
    /// How the runtime was seen to end, once a change could not be confirmed.
    ended: Option<StopEvidence>,
}

struct PendingFolder {
    name: FolderName,
    folder: Folder,
    baseline: Option<Baseline>,
}

impl Conversation {
    /// Judge chosen folders, walk initial baselines, and boot the selected runtime once.
    pub(crate) fn begin(
        product: &'static Product,
        options: StartOptions,
        folders: &[ChosenFolder],
        holdings: &Holdings,
        choice: Choice,
        stop: &Stop,
        progress: &Progress,
    ) -> Result<(Self, Opening), String> {
        let options = product.normalize_options(options)?;
        let judged = exarch::vm::opening_folders(
            folders.iter().map(|c| (c.path.as_path(), c.read_only)),
            |path| grant::admit(path, product),
            options.read_only(),
        )?;
        let Some((_, first, _)) = judged.first() else {
            return Err("Choose at least one folder for the assistant to work on.".into());
        };

        let hypervisor = if options.runtime == RuntimeMode::Vm {
            Some(
                vm_manager::detect(exarch::vm::boot_media(product.app, product.rootfs)?)
                    .map_err(|e| e.worded(|path| shown(path)).to_string())?,
            )
        } else {
            None
        };

        let disk_warn_bytes = exarch::config::disk_warn_bytes()?;
        let policy = (product.net_policy)(&options)?;
        let Selected {
            account,
            label,
            model,
            effort,
        } = select_account(&holdings.store, choice, product)?;
        let announced_account = account.id.to_string();
        let announced_model = model.clone();
        let tuning = provider::Tuning::for_model(effort.as_deref(), &model)?;
        let announced_effort = provider::effort_label(&tuning.effort)
            .expect("Tuning::for_model yields only efforts the ladder names")
            .to_string();

        let run_dir = product
            .app
            .new_run(first.root().as_path())
            .map_err(|e| format!("could not make a log folder: {e}"))?;
        let run_lock = exarch::app::RunLock::try_acquire(&run_dir)
            .map_err(|e| format!("could not lock the log folder {run_dir}: {e}"))?;

        let pending: Vec<PendingFolder> = judged
            .into_iter()
            .map(|(name, folder, read_only)| {
                let baseline = (!read_only).then(|| {
                    let (progress, walking) = (Arc::clone(progress), name.clone());
                    let progress = Box::new(move |files| progress(&walking, files));
                    Baseline::spawn(
                        folder.root().as_path().to_path_buf(),
                        product,
                        stop,
                        progress,
                    )
                });
                PendingFolder {
                    name,
                    folder,
                    baseline,
                }
            })
            .collect();

        // The provider pool is per-conversation; holdings are shared.
        let bureau = Arc::new(Bureau::Live {
            engine: Pool::new(),
            holdings: holdings.clone(),
        });
        let provider = bureau.build(
            &provider::Choice {
                account,
                model,
                via: None,
            },
            &tuning,
            None,
            &provider::unrecorded(),
        )?;

        let config = LaunchConfig {
            run_dir,
            resume_on_reset: false,
            returns: false,
            admission: Admission::Gated,
            helper_idle: HELPER_IDLE,
            tools: provider::Toolset::offered(false),
            disk_warn_bytes,
            fuel: exarch::host::SPAWN_FUEL,
            search: policy.search,
            bureau,
            max_tokens: None,
            roles: provider::roles::Roles::default(),
        };

        let (runtime, tenures) = if let Some(hypervisor) = hypervisor {
            standing(stop)?;
            // VM boot and opening walks run concurrently; settle before assembling prompt & mounting.
            let booted = hypervisor.boot().map_err(|e| {
                format!(
                    "could not start a machine: {}",
                    e.worded(|path| shown(path))
                )
            })?;
            let settle = || settle_initial(product, pending, stop);
            let (guest, tenures) =
                start_vm(product, options, settle, policy, booted, config, provider)?;
            (Runtime::Vm(guest, run_lock), tenures)
        } else {
            let tenures = settle_initial(product, pending, stop)?;
            let shared = shared_of(&tenures);
            let scratch = Arc::new(
                exarch::app::Scratch::found(product.app, &config.run_dir, run_lock)
                    .map_err(|e| format!("could not make scratch space: {e}"))?,
            );
            let baseline = ral_core::Runtime::bare(TerminalState::default())
                .map_err(|e| {
                    e.with_context("could not read this computer's system folders")
                        .plain()
                })?
                .baseline()
                .clone();
            let (grants, cwd) = (product.host_workspace)(&options, &shared, &scratch)?;
            let system = (product.host_prompt)(&options, &shared, &grants, &cwd)?;
            let engine = LaunchEngine::Identity {
                scratch: Arc::clone(&scratch),
                cwd,
                grants,
                terminal: TerminalState::default(),
            };
            let (host, _) = Host::start(
                config,
                system,
                engine,
                provider,
                ral_core::protocol::RecordedGrants::default(),
                None,
            )
            .map_err(|e| e.to_string())?;
            let root = host.children()[0];
            (
                Runtime::Host(HostRuntime {
                    host,
                    root,
                    scratch,
                    product,
                    options,
                    baseline,
                    shell_restarted: false,
                }),
                tenures,
            )
        };

        Ok((
            Self {
                product,
                options,
                runtime,
                tenures,
                stop: stop.clone(),
                ended: None,
            },
            Opening {
                account: announced_account,
                label,
                model: announced_model,
                effort: announced_effort,
            },
        ))
    }

    pub(crate) fn port(&self) -> Port {
        self.runtime.port()
    }

    fn stopped(&self) -> bool {
        self.ended == Some(StopEvidence::Confirmed)
    }

    /// Judges the folder and walks its baseline; refuses a root a machine may still pin.
    fn judge(&self, chosen: &ChosenFolder) -> Result<Step, String> {
        let live = || (self.tenures.iter()).filter(|t| t.shared());
        exarch::vm::room_for(live().count() + 1)?;
        let folder = grant::admit(&chosen.path, self.product)?;
        folder.clear_of(live().map(|t| (&t.name, &t.folder)))?;
        // A vacated mount may still pin its folder until the machine is confirmed stopped.
        let stopped = self.stopped();
        let pinned = (self.tenures.iter()).find(|t| {
            !stopped
                && t.withdrawn == Some(Proof::Vm(Withdrawn::Vacated))
                && folder.meets(&t.folder)
        });
        if let Some(vacated) = pinned {
            return Err(format!(
                "`{}` was not shared: \u{201c}{}\u{201d} was shared earlier in this session; on \
                 macOS, that folder or one inside or around it can be shared again only in a new \
                 session.",
                folder.root(),
                vacated.name.as_str()
            ));
        }
        let name = folder.mint(&live().map(|t| &t.name).collect::<Vec<_>>());
        let read_only = chosen.read_only || self.options.read_only();
        let baseline = (!read_only).then(|| {
            baseline::take(
                folder.root().as_path(),
                self.product,
                &self.stop,
                &mut |_so_far| {},
            )
        });
        Ok(Step::Share {
            name,
            folder,
            baseline,
        })
    }

    /// The hot-add path: a writable folder's baseline is settled before it is exposed.
    fn share(
        &mut self,
        name: FolderName,
        folder: Folder,
        baseline: Option<Result<Taken, String>>,
        hold: &mut Hold,
    ) -> FolderOutcome {
        let label = folder.root().to_string();
        let ledger = match baseline {
            None => Ledger::ReadOnly,
            Some(Ok(taken)) => Ledger::of(taken),
            Some(Err(why)) => {
                return FolderOutcome::Refused {
                    message: format!(
                        "`{label}` was not shared: {} could not read it first to account for \
                         changes, so it would not be able to say what the assistant changed \
                         ({why}).",
                        self.product.name
                    ),
                };
            }
        };
        let tenure = Tenure {
            name,
            folder,
            ledger,
            withdrawn: None,
        };
        let share = tenure.share();
        let mut next = shared_of(&self.tenures);
        next.insert(tenure.name.clone(), share.clone());
        match self.runtime.share(&tenure.name, &share, &next, hold) {
            Ok(()) => {
                let id = TenureId::from(self.tenures.len());
                self.tenures.push(tenure);
                FolderOutcome::Added { tenure: id }
            }
            Err(Unmade::Busy(workers)) => FolderOutcome::Refused {
                message: format!(
                    "`{label}` was not shared: commands or helpers the assistant left running \
                     ({workers}) must finish first."
                ),
            },
            Err(Unmade::Refused(message)) => FolderOutcome::Refused { message },
            Err(Unmade::Ended { why, stop }) => self.ending(&why, stop, Some(&label)),
        }
    }

    fn withdraw(&mut self, id: TenureId, survivors: Survivors, hold: &mut Hold) -> FolderOutcome {
        let Some(current) = self.tenures.get(usize::from(id)) else {
            return FolderOutcome::Refused {
                message: format!(
                    "{} has no record of that folder in this conversation, so nothing \
                     changed. Look at the shared folders again.",
                    self.product.name
                ),
            };
        };
        if !current.shared() {
            return FolderOutcome::Refused {
                message: format!(
                    "\u{201c}{}\u{201d} is no longer shared; nothing changed.",
                    current.name.as_str()
                ),
            };
        }
        let (name, share) = (current.name.clone(), current.share());
        let mut rest = shared_of(&self.tenures);
        rest.remove(&name);
        match (self.runtime).withdraw(&name, &share, &rest, survivors, hold) {
            Ok(proof) => {
                let tenure = &mut self.tenures[usize::from(id)];
                tenure.withdrawn = Some(proof);
                tenure.walk(self.product, &self.stop);
                FolderOutcome::Withdrawn { tenure: id }
            }
            Err(Unmade::Busy(survivors)) => FolderOutcome::busy(
                id,
                name.as_str(),
                &survivors,
                self.product,
                self.runtime.mode(),
            ),
            Err(Unmade::Refused(message)) => FolderOutcome::Refused { message },
            Err(Unmade::Ended { why, stop }) => self.ending(&why, stop, None),
        }
    }

    /// The runtime has ended: no later change can be made, and `ended` records how it stopped.
    /// `adding` is the folder, as the user knows it, whose sharing ended it.
    fn ending(&mut self, why: &str, stop: StopEvidence, adding: Option<&str>) -> FolderOutcome {
        let outcome = FolderOutcome::ended(why, &stop, adding, self.product, self.runtime.mode());
        self.ended = Some(stop);
        outcome
    }

    pub(crate) fn end(self) -> Result<(), String> {
        self.runtime.end()
    }
}

/// Settle the opening walks, then start the machine with every folder shared; a failure before
/// the start stops the machine.
fn start_vm(
    product: &'static Product,
    options: StartOptions,
    settle: impl FnOnce() -> Result<Vec<Tenure>, String>,
    policy: ral_core::egress::NetPolicy,
    booted: vm_manager::Booted,
    config: LaunchConfig,
    provider: Arc<provider::Provider>,
) -> Result<(Guest, Vec<Tenure>), String> {
    let setup = || {
        let tenures = settle()?;
        let system = (product.vm_prompt)(&options, &shared_of(&tenures))?;
        let ceiling = (product.vm_ceiling)(&options)?;
        let audit = product
            .app
            .own(XdgKind::State)
            .and_then(netgate::AuditLog::open)
            .map_err(|e| format!("network audit ledger: {e}"))?;
        Ok::<_, String>((tenures, system, ceiling, audit))
    };
    let (tenures, system, ceiling, audit) = match setup() {
        Ok(parts) => parts,
        Err(why) => {
            return Err(match booted.machine.shutdown() {
                Ok(()) => why,
                Err(e) => format!(
                    "{why}\nthe machine did not stop cleanly: {}",
                    e.worded(|path| shown(path))
                ),
            });
        }
    };
    let shared = shared_of(&tenures);
    let (guest, _) = Guest::start(
        booted,
        config,
        system,
        ceiling,
        provider,
        netgate::Config {
            policy: Arc::new(policy),
            audit,
            dialer: Arc::new(netgate::System),
        },
        &shared,
        None,
    )?;
    Ok((guest, tenures))
}

/// The opening tenures, refused once the attempt has stood down so that nothing is shared.
fn settle_initial(
    product: &'static Product,
    pending: Vec<PendingFolder>,
    stop: &Stop,
) -> Result<Vec<Tenure>, String> {
    let tenures = pending
        .into_iter()
        .map(|item| {
            let ledger = match item.baseline.map(Baseline::settle) {
                None => Ledger::ReadOnly,
                Some(Ok(taken)) => Ledger::of(taken),
                Some(Err(why)) => {
                    return Err(format!(
                        "`{}` could not be read before starting: {} could not account for \
                         changes, so starting stopped ({why}).",
                        item.folder.root(),
                        product.name
                    ));
                }
            };
            Ok(Tenure {
                name: item.name,
                folder: item.folder,
                ledger,
                withdrawn: None,
            })
        })
        .collect::<Result<_, _>>()?;
    standing(stop)?;
    Ok(tenures)
}

/// A stopped `stop` means the attempt was ended or replaced; the window narrates neither.
fn standing(stop: &Stop) -> Result<(), String> {
    if stop.is_stopped() {
        Err("Starting stopped because the conversation was ended; nothing was shared.".into())
    } else {
        Ok(())
    }
}

fn shared_of(tenures: &[Tenure]) -> Shared {
    (tenures.iter())
        .filter(|t| t.shared())
        .map(|t| (t.name.clone(), t.share()))
        .collect()
}

impl Seat for Conversation {
    fn root(&self) -> AgentId {
        self.runtime.root()
    }

    fn feed(&self) -> &BusReceiver {
        self.runtime.feed()
    }

    fn engine_lost(&self, cause: &Disconnect) -> String {
        self.runtime.engine_lost(cause)
    }

    fn certify(&self, line: u64) -> Result<(), String> {
        (self.runtime.port().certify(line)).map_err(|why| why.to_string())
    }

    fn release(&self) -> Result<(), String> {
        if self.runtime.release() {
            Ok(())
        } else {
            Err("The assistant ended before it could begin the next job.".to_string())
        }
    }

    fn revoke(&self) -> Option<exarch::host::Gate> {
        self.runtime.revoke()
    }

    fn waiting(&self) -> bool {
        (self.runtime.port().queued(self.root())).map_or(true, |queued| !queued.is_empty())
    }

    fn hold(&self) -> Option<Hold> {
        self.runtime.hold()
    }

    fn settled(&mut self) {
        let (product, stop) = (self.product, &self.stop);
        (self.tenures.iter_mut())
            .filter(|t| t.shared())
            .for_each(|t| t.walk(product, stop));
    }

    type Ready = Step;

    fn ready(&mut self, change: &FolderChange) -> Step {
        match change {
            FolderChange::Add { folder } => {
                (self.judge(folder)).unwrap_or_else(|message| Step::Refuse { message })
            }
            FolderChange::Withdraw { tenure, survivors } => Step::Withdraw {
                tenure: *tenure,
                survivors: *survivors,
            },
        }
    }

    fn folder_path(&self, name: &FolderName, share: &Share) -> String {
        self.runtime.folder_path(name, share)
    }

    fn take_shell_restarted(&mut self) -> bool {
        self.runtime.take_shell_restarted()
    }

    fn change(&mut self, ready: Step, held: &mut Hold) -> FolderOutcome {
        match ready {
            Step::Share {
                name,
                folder,
                baseline,
            } => self.share(name, folder, baseline, held),
            Step::Withdraw { tenure, survivors } => self.withdraw(tenure, survivors, held),
            Step::Refuse { message } => FolderOutcome::Refused { message },
        }
    }

    fn folders(&self) -> Vec<TenureDto> {
        let stopped = self.stopped();
        (self.tenures.iter().enumerate())
            .map(|(index, t)| TenureDto {
                id: index.into(),
                name: t.name.as_str().to_owned(),
                label: t.label(),
                path: t.folder.root().as_path().to_path_buf(),
                read_only: matches!(t.ledger, Ledger::ReadOnly),
                withdrawn: (t.withdrawn)
                    .map(|proof| Withdrawal::of(proof, t.name.as_str(), stopped)),
                account: t.account(),
            })
            .collect()
    }

    fn shared(&self) -> Shared {
        shared_of(&self.tenures)
    }

    /// A withdrawn folder's closing account stands: it was taken after a certified unmount/rebind.
    fn invalidate(&mut self, why: &str) {
        (self.tenures.iter_mut())
            .filter(|t| t.shared() && matches!(t.ledger, Ledger::Kept { .. }))
            .for_each(|t| {
                t.ledger = Ledger::Void {
                    why: why.to_owned(),
                }
            });
        let _ended = self.runtime.port().end(self.root());
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::{OFFICE, workshop};

    /// A read-only folder has no walk to notice the stop, so settling itself must refuse.
    #[test]
    fn an_ended_start_settles_no_read_only_folder_to_share() {
        let dir = workshop("settle-ended");
        let pending = || {
            let folder = Folder::admit(dir.path()).expect("an admissible folder");
            vec![PendingFolder {
                name: folder.mint(&[]),
                folder,
                baseline: None,
            }]
        };
        let stop = Stop::default();
        assert!(settle_initial(&OFFICE, pending(), &stop).is_ok());
        stop.stop();
        assert!(settle_initial(&OFFICE, pending(), &stop).is_err());
    }
}
