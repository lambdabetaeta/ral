//! The shared folders and one guest; each released job follows the walk of every writable folder.

use super::accounts::{Selected, select_account};
use super::baseline::Baseline;
use super::gate::Seat;
use super::guest::Guest;
use super::prompt::Shared;
use crate::folder::changes::{JobReport, job_report};
use crate::folder::grant::{self, Grant};
use crate::folder::manifest::{Manifest, Stop};
use crate::wire::{
    Choice, ChosenFolder, FolderAccount, FolderChange, FolderOutcome, Opening, Survivors,
    TenureDto, TenureId, Withdrawal,
};
use exarch::app::SYNOD;
use exarch::host::{Admission, EngineLost, Gate, HELPER_IDLE, Hold};
use exarch::port::{BusReceiver, Port};
use exarch::provider::{self, Bureau, Holdings, Pool};
use exarch::record::AgentId;
use ral_core::carrier::Severed;
use ral_core::path::{XdgKind, shown};
use std::sync::Arc;
use vm_manager::{
    FolderName, MAX_FOLDERS, MountError, Share, StopEvidence, UnmountError, Withdrawn, media,
};

/// One sharing of a folder, from its addition to its withdrawal.
struct Tenure {
    name: FolderName,
    grant: Grant,
    ledger: Ledger,
    /// `None` while shared.
    withdrawn: Option<Withdrawn>,
}

/// A folder's account: a read-only folder has none.
enum Ledger {
    ReadOnly,
    /// `latest` is `None` until the first walk after sharing began.
    Kept {
        baseline: Manifest,
        latest: Option<Result<JobReport, String>>,
    },
    /// The conversation ended while the folder was shared, after its last walk, for `why`.
    Void {
        why: String,
    },
}

impl Tenure {
    fn shared(&self) -> bool {
        self.withdrawn.is_none()
    }

    /// Whether the machine may still reach the folder: a vacated one may, until the machine is
    /// confirmed `stopped` (Q3).
    fn reachable(&self, stopped: bool) -> bool {
        match self.withdrawn {
            None => true,
            Some(Withdrawn::Vacated) => !stopped,
            Some(Withdrawn::Removed) => false,
        }
    }

    fn share(&self) -> Share {
        Share {
            folder: self.grant.root().to_path_buf(),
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

    fn walk(&mut self, stop: &Stop) {
        if let Ledger::Kept { baseline, latest } = &mut self.ledger {
            let after = Manifest::of_folder_via(self.grant.root(), stop, &mut |_so_far| {});
            *latest = Some(after.map(|after| job_report(baseline, &after)));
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
        grant: Grant,
        baseline: Option<Result<Manifest, String>>,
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
    guest: Guest,
    _run_lock: exarch::app::RunLock,
    /// Append-only: a tenure's index is its id.
    tenures: Vec<Tenure>,
    /// Judged and named, walking beside the boot until `admit` shares them.
    chosen: Vec<(FolderName, Grant, Option<Baseline>)>,
    /// Stops every walk once the window moves on.
    stop: Stop,
    /// How the machine was seen to end, once a change could not be confirmed.
    ended: Option<StopEvidence>,
}

impl Conversation {
    /// Judges every chosen folder before booting; networking must start successfully.
    pub(crate) fn begin(
        folders: &[ChosenFolder],
        holdings: &Holdings,
        choice: Choice,
        stop: &Stop,
        progress: &Progress,
    ) -> Result<(Self, Opening), String> {
        if folders.len() > MAX_FOLDERS {
            return Err(format!(
                "Synod shares at most {MAX_FOLDERS} folders at once, and {} were chosen. \
                 Start with fewer; more can be added as others stop being needed.",
                folders.len()
            ));
        }
        let mut judged: Vec<(FolderName, Grant, bool)> = Vec::new();
        for folder in folders {
            let grant = Grant::open(&folder.path)?;
            grant.clear_of(judged.iter().map(|(name, grant, _)| (name, grant)))?;
            let taken: Vec<_> = judged.iter().map(|(name, ..)| name).collect();
            let name = grant.mint(&taken);
            judged.push((name, grant, folder.read_only));
        }
        let Some((_, first, _)) = judged.first() else {
            return Err("Choose at least one folder for the assistant to work on.".into());
        };

        let hypervisor = vm_manager::detect(boot_media()?)
            .map_err(|e| e.worded(|path| shown(path)).to_string())?;

        let disk_warn_bytes = exarch::config::disk_warn_bytes()?;
        let policy = exarch::net_policy::load()?;
        let audit = SYNOD
            .own(XdgKind::State)
            .and_then(netgate::AuditLog::open)
            .map_err(|e| format!("network audit ledger: {e}"))?;

        let Selected {
            account,
            label,
            model,
            effort,
        } = select_account(&holdings.store, choice)?;
        let announced_model = model.clone();
        let tuning = provider::Tuning::for_model(effort.as_deref(), &model)?;
        let announced_effort = provider::effort_label(&tuning.effort)
            .expect("Tuning::for_model yields only efforts the ladder names")
            .to_string();

        let run_dir = SYNOD
            .new_run(first.root())
            .map_err(|e| format!("could not make a log folder: {e}"))?;
        let run_lock = exarch::app::RunLock::try_acquire(&run_dir)
            .map_err(|e| format!("could not lock the log folder {run_dir}: {e}"))?;

        // Boot and the opening walks run concurrently; each walk settles before its folder is shared.
        let chosen = (judged.into_iter())
            .map(|(name, grant, read_only)| {
                let baseline = (!read_only).then(|| {
                    let (progress, walking) = (Arc::clone(progress), name.clone());
                    let progress = Box::new(move |files| progress(&walking, files));
                    Baseline::spawn(grant.root().to_path_buf(), stop, progress)
                });
                (name, grant, baseline)
            })
            .collect();

        let booted = hypervisor.boot().map_err(|e| {
            format!(
                "could not start a machine: {}",
                e.worded(|path| shown(path))
            )
        })?;

        // Authority and prompt paths use only the guest namespace.
        let system = crate::assistant::prompt::assemble()?;

        // The provider pool is per-conversation; holdings are shared.
        let bureau = Arc::new(Bureau::Live {
            engine: Pool::new(),
            holdings: holdings.clone(),
        });
        let provider = bureau.build(
            provider::Choice {
                account,
                model,
                via: None,
            },
            &tuning,
            None,
        )?;

        let config = exarch::host::LaunchConfig {
            system,
            run_dir,
            allow_schedule: false,
            resume_on_reset: false,
            returns: false,
            admission: Admission::Gated,
            helper_idle: HELPER_IDLE,
            tools: exarch::provider::Toolset::offered(false),
            disk_warn_bytes,
            fuel: exarch::host::SPAWN_FUEL,
            search: policy.search,
            // Guest::start installs the factory once its machine exists.
            factory: None,
            bureau,
            max_tokens: None,
            roles: exarch::provider::roles::Roles::default(),
        };
        let guest = Guest::start(
            booted,
            config,
            grant::ceiling(),
            provider,
            netgate::Config {
                policy: Arc::new(policy),
                audit,
                dialer: Arc::new(netgate::System),
            },
        )?;

        Ok((
            Self {
                guest,
                _run_lock: run_lock,
                tenures: Vec::new(),
                chosen,
                stop: stop.clone(),
                ended: None,
            },
            Opening {
                label,
                model: announced_model,
                effort: announced_effort,
            },
        ))
    }

    pub(crate) fn port(&self) -> Port {
        self.guest.port()
    }

    /// Shares the chosen folders as later additions are shared; the first outcome that is not
    /// an addition ends the start.
    pub(crate) fn admit(&mut self) -> Result<(), FolderOutcome> {
        for (name, grant, baseline) in std::mem::take(&mut self.chosen) {
            let outcome = self.share(name, grant, baseline.map(Baseline::settle));
            if !matches!(outcome, FolderOutcome::Added { .. }) {
                return Err(outcome);
            }
        }
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.ended == Some(StopEvidence::Confirmed)
    }

    /// Judges the folder and walks its baseline; refuses a root the machine may still reach.
    fn judge(&self, folder: &ChosenFolder) -> Result<Step, String> {
        if self.tenures.iter().filter(|t| t.shared()).count() >= MAX_FOLDERS {
            let full = vm_manager::Error::TooManyFolders { max: MAX_FOLDERS };
            return Err(format!(
                "Nothing was shared: {}.",
                full.worded(|path| shown(path))
            ));
        }
        let grant = Grant::open(&folder.path)?;
        let live = || (self.tenures.iter()).filter(|t| t.shared());
        grant.clear_of(live().map(|t| (&t.name, &t.grant)))?;
        let stopped = self.stopped();
        let vacated = (self.tenures.iter())
            .find(|t| !t.shared() && t.reachable(stopped) && grant.meets(&t.grant));
        if let Some(vacated) = vacated {
            return Err(format!(
                "`{}` was not shared: \u{201c}{}\u{201d} was shared earlier in this session; on \
                 macOS, that folder or one inside or around it can be shared again only in a new \
                 session.",
                grant.label(),
                vacated.name.as_str()
            ));
        }
        let name = grant.mint(&live().map(|t| &t.name).collect::<Vec<_>>());
        let baseline = (!folder.read_only)
            .then(|| Manifest::of_folder_via(grant.root(), &self.stop, &mut |_so_far| {}));
        Ok(Step::Share {
            name,
            grant,
            baseline,
        })
    }

    /// The hot-add path: a writable folder's baseline is settled before it is exposed.
    fn share(
        &mut self,
        name: FolderName,
        grant: Grant,
        baseline: Option<Result<Manifest, String>>,
    ) -> FolderOutcome {
        let ledger = match baseline {
            None => Ledger::ReadOnly,
            Some(Ok(baseline)) => Ledger::Kept {
                baseline,
                latest: None,
            },
            Some(Err(why)) => {
                return FolderOutcome::Refused {
                    message: format!(
                        "`{}` was not shared: synod could not read it first to account for \
                         changes, so it would not be able to say what the assistant changed \
                         ({why}).",
                        grant.label()
                    ),
                };
            }
        };
        let tenure = Tenure {
            name,
            grant,
            ledger,
            withdrawn: None,
        };
        match self.guest.mount(&tenure.name, &tenure.share()) {
            Ok(()) => {
                let id = TenureId::from(self.tenures.len());
                self.tenures.push(tenure);
                FolderOutcome::Added { tenure: id }
            }
            Err(MountError::Refused(error)) => FolderOutcome::Refused {
                message: format!("{}.", error.worded(|path| shown(path))),
            },
            Err(MountError::Ended { why, stop }) => {
                ending(&mut self.ended, &why, stop, Some(&tenure.grant.label()))
            }
        }
    }

    fn withdraw(&mut self, id: TenureId, survivors: Survivors) -> FolderOutcome {
        let Self {
            guest,
            tenures,
            stop,
            ended,
            ..
        } = self;
        let Some(tenure) = tenures.get_mut(usize::from(id)) else {
            return FolderOutcome::Refused {
                message: "Synod has no record of that folder in this conversation, so nothing \
                          changed. Look at the shared folders again."
                    .into(),
            };
        };
        let name = tenure.name.as_str();
        if !tenure.shared() {
            return FolderOutcome::Refused {
                message: format!("\u{201c}{name}\u{201d} is no longer shared; nothing changed."),
            };
        }
        match guest.unmount(&tenure.name, survivors.into()) {
            Ok(withdrawn) => {
                tenure.withdrawn = Some(withdrawn);
                tenure.walk(stop);
                FolderOutcome::Withdrawn { tenure: id }
            }
            Err(UnmountError::Refused(error)) => FolderOutcome::Refused {
                message: format!("{}.", error.worded(|path| shown(path))),
            },
            Err(UnmountError::Busy(survivors)) => FolderOutcome::busy(id, name, &survivors),
            Err(UnmountError::Ended { why, stop }) => ending(ended, &why, stop, None),
        }
    }

    pub(crate) fn end(self) -> Result<(), String> {
        let Self { guest, chosen, .. } = self;
        let shutdown = guest.end();
        // The machine shuts down before an abandoned walk is joined.
        drop(chosen);
        shutdown
    }
}

/// The machine has ended: no later change can be made, and `ended` records how it stopped.
fn ending(
    ended: &mut Option<StopEvidence>,
    why: &str,
    stop: StopEvidence,
    adding: Option<&str>,
) -> FolderOutcome {
    let outcome = FolderOutcome::ended(why, &stop, adding);
    *ended = Some(stop);
    outcome
}

impl Seat for Conversation {
    fn root(&self) -> AgentId {
        self.guest.root()
    }

    fn feed(&self) -> &BusReceiver {
        self.guest.feed()
    }

    /// Captured while the machine exists.
    fn engine_lost(&self, cause: &Severed) -> String {
        let lost = EngineLost::running(cause, self.guest.run_dir());
        self.guest.capture(&lost);
        lost.to_string()
    }

    fn release(&self) -> Result<(), String> {
        if self.guest.release() {
            Ok(())
        } else {
            Err("The assistant ended before it could begin the next job.".to_string())
        }
    }

    fn revoke(&self) -> Option<Gate> {
        self.guest.revoke()
    }

    fn waiting(&self) -> bool {
        (self.guest.port().queued(self.root())).map_or(true, |queued| !queued.is_empty())
    }

    fn hold(&self) -> Option<Hold> {
        self.guest.hold()
    }

    fn settled(&mut self) {
        let stop = &self.stop;
        (self.tenures.iter_mut())
            .filter(|t| t.shared())
            .for_each(|t| t.walk(stop));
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

    fn change(&mut self, ready: Step, _held: &Hold) -> FolderOutcome {
        match ready {
            Step::Share {
                name,
                grant,
                baseline,
            } => self.share(name, grant, baseline),
            Step::Withdraw { tenure, survivors } => self.withdraw(tenure, survivors),
            Step::Refuse { message } => FolderOutcome::Refused { message },
        }
    }

    fn folders(&self) -> Vec<TenureDto> {
        let stopped = self.stopped();
        (self.tenures.iter().enumerate())
            .map(|(index, t)| TenureDto {
                id: index.into(),
                name: t.name.as_str().to_owned(),
                label: t.grant.label(),
                path: t.grant.root().to_path_buf(),
                read_only: matches!(t.ledger, Ledger::ReadOnly),
                withdrawn: (t.withdrawn).map(|w| Withdrawal::of(w, t.name.as_str(), stopped)),
                account: t.account(),
            })
            .collect()
    }

    fn shared(&self) -> Shared {
        (self.tenures.iter())
            .filter(|t| t.shared())
            .map(|t| (t.name.clone(), t.share()))
            .collect()
    }

    /// A withdrawn folder's closing account stands: it was taken after a certified unmount.
    fn invalidate(&mut self, why: &str) {
        (self.tenures.iter_mut())
            .filter(|t| t.shared() && matches!(t.ledger, Ledger::Kept { .. }))
            .for_each(|t| {
                t.ledger = Ledger::Void {
                    why: why.to_owned(),
                }
            });
        let _ended = self.guest.port().end(self.guest.root());
    }
}

pub(crate) fn boot_media() -> Result<vm_manager::BootMedia, String> {
    let exe = std::env::current_exe().map_err(|cause| {
        format!("synod could not locate its executable to find boot media: {cause}")
    })?;
    let cache = SYNOD
        .own(XdgKind::Cache)
        .map_err(|cause| format!("synod could not locate its boot cache: {cause}"))?
        .path()
        .join("boot");
    Ok(Box::new(move || media::locate(&exe)?.ready(&cache)))
}
