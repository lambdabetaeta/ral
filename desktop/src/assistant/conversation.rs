//! Shared folders and one dual-mode assistant runtime (`Vm` or `Host`).

use super::accounts::{Selected, select_account};
use super::baseline::Baseline;
use super::gate::Seat;
use super::prompt::Shared;
use super::runtime::{HostRuntime, Runtime, ShareResult, WithdrawResult};
use crate::folder::changes::{JobReport, job_report};
use crate::folder::grant::Grant;
use crate::folder::manifest::{Manifest, Stop};
use crate::product::{Product, RuntimeMode, StartOptions};
use crate::seam::narration::{TenureContext, TenureMap};
use crate::wire::{
    Choice, ChosenFolder, FolderAccount, FolderChange, FolderOutcome, Opening, Survivors,
    TenureDto, TenureId, Withdrawal,
};
use exarch::host::{Admission, HELPER_IDLE, Hold, Host, LaunchConfig, RootEngine};
use exarch::port::{BusReceiver, Port};
use exarch::provider::{self, Bureau, Holdings, Pool};
use exarch::record::AgentId;
use ral_core::carrier::Severed;
use ral_core::path::{XdgKind, shown};
use ral_core::sync::LockExt as _;
use std::sync::{Arc, Mutex};
use vm_manager::{FolderName, MAX_FOLDERS, MountError, Share, StopEvidence, media};

/// One sharing of a folder, from its addition to its withdrawal.
struct Tenure {
    name: FolderName,
    grant: Grant,
    ledger: Ledger,
    /// `None` while shared.
    withdrawn: Option<vm_manager::Withdrawn>,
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

    /// Whether the runtime may still reach the folder: a vacated VM mount may,
    /// until the machine is confirmed stopped.
    fn reachable(&self, stopped: bool) -> bool {
        match self.withdrawn {
            None => true,
            Some(vm_manager::Withdrawn::Vacated) => !stopped,
            Some(vm_manager::Withdrawn::Removed) => false,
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

    fn walk(&mut self, product: &'static Product, stop: &Stop) {
        if let Ledger::Kept { baseline, latest } = &mut self.ledger {
            let after = Manifest::of_folder_via(
                self.grant.root(),
                product.territory,
                product.name,
                stop,
                &mut |_so_far| {},
            );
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
    product: &'static Product,
    options: StartOptions,
    runtime: Runtime,
    _run_lock: exarch::app::RunLock,
    /// Append-only: a tenure's index is its id.
    tenures: Vec<Tenure>,
    /// Shared active-tenure lookup for diff-path normalization.
    tenure_map: TenureMap,
    /// Stops every walk once the window moves on.
    stop: Stop,
    /// How the runtime was seen to end, once a change could not be confirmed.
    ended: Option<StopEvidence>,
}

struct PendingFolder {
    name: FolderName,
    grant: Grant,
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
        let force_read_only = product.forces_read_only(&options);
        if folders.len() > MAX_FOLDERS {
            return Err(format!(
                "{} shares at most {MAX_FOLDERS} folders at once, and {} were chosen. \
                 Start with fewer; more can be added as others stop being needed.",
                product.name,
                folders.len()
            ));
        }

        let mut judged: Vec<(FolderName, Grant, bool)> = Vec::new();
        for folder in folders {
            let grant = Grant::open(&folder.path, product.territory, product.name)?;
            grant.clear_of(judged.iter().map(|(name, grant, _)| (name, grant)))?;
            let taken: Vec<_> = judged.iter().map(|(name, ..)| name).collect();
            let name = grant.mint(&taken);
            judged.push((name, grant, folder.read_only || force_read_only));
        }
        let Some((_, first, _)) = judged.first() else {
            return Err("Choose at least one folder for the assistant to work on.".into());
        };

        let hypervisor = if options.runtime == RuntimeMode::Vm {
            Some(
                vm_manager::detect(boot_media(product)?)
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
            .new_run(first.root())
            .map_err(|e| format!("could not make a log folder: {e}"))?;
        let run_lock = exarch::app::RunLock::try_acquire(&run_dir)
            .map_err(|e| format!("could not lock the log folder {run_dir}: {e}"))?;

        let pending: Vec<PendingFolder> = judged
            .into_iter()
            .map(|(name, grant, read_only)| {
                let baseline = (!read_only).then(|| {
                    let (progress, walking) = (Arc::clone(progress), name.clone());
                    let progress = Box::new(move |files| progress(&walking, files));
                    Baseline::spawn(
                        grant.root().to_path_buf(),
                        product.territory,
                        product.name,
                        stop,
                        progress,
                    )
                });
                PendingFolder {
                    name,
                    grant,
                    baseline,
                }
            })
            .collect();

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

        let mut config = LaunchConfig {
            system: String::new(),
            run_dir,
            allow_schedule: product.allow_schedule,
            resume_on_reset: false,
            returns: false,
            admission: Admission::Gated,
            helper_idle: HELPER_IDLE,
            tools: provider::Toolset::offered(product.think_tool),
            disk_warn_bytes,
            fuel: exarch::host::SPAWN_FUEL,
            search: policy.search,
            factory: None,
            bureau,
            max_tokens: None,
            roles: provider::roles::Roles::default(),
        };

        let (runtime, tenures) = if let Some(hypervisor) = hypervisor {
            // VM boot and opening walks run concurrently; settle before assembling prompt & mounting.
            let booted = hypervisor.boot().map_err(|e| {
                format!(
                    "could not start a machine: {}",
                    e.worded(|path| shown(path))
                )
            })?;
            let prepared =
                start_vm_with_booted(product, options, pending, policy, booted, config, provider)?;
            (Runtime::Vm(prepared.0), prepared.1)
        } else {
            let tenures = settle_initial(product, pending)?;
            let shared = shared_of(&tenures);
            let scratch = Arc::new(
                exarch::app::Scratch::new(product.app)
                    .map_err(|e| format!("could not make scratch space: {e}"))?,
            );
            let (grants, cwd) = (product.host_workspace)(&options, &shared, &scratch)?;
            config.system = (product.host_prompt)(&options, &shared, &grants, &cwd)?;
            let runtime_cwd = cwd.clone();
            let engine = RootEngine::Identity {
                scratch: Arc::clone(&scratch),
                cwd,
                grants,
                terminal: ral_core::io::terminal::TerminalState::default(),
            };
            let host = Host::found(config, engine, provider).map_err(|e| e.to_string())?;
            let root = host.children()[0];
            (
                Runtime::Host(HostRuntime {
                    host,
                    root,
                    cwd: runtime_cwd,
                    scratch,
                    product,
                    options,
                    shell_restarted: false,
                }),
                tenures,
            )
        };

        let tenure_map = Arc::new(Mutex::new(TenureContext::default()));
        let convo = Self {
            product,
            options,
            runtime,
            _run_lock: run_lock,
            tenures,
            tenure_map,
            stop: stop.clone(),
            ended: None,
        };
        convo.sync_tenure_map();

        Ok((
            convo,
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

    pub(crate) fn tenure_map(&self) -> TenureMap {
        Arc::clone(&self.tenure_map)
    }

    fn sync_tenure_map(&self) {
        let active: Vec<_> = self
            .tenures
            .iter()
            .enumerate()
            .filter(|(_, t)| t.shared())
            .map(|(idx, t)| {
                (
                    TenureId::from(idx),
                    t.name.as_str().to_owned(),
                    t.grant.root().to_path_buf(),
                )
            })
            .collect();
        *self.tenure_map.lock_ignore_poison() = TenureContext {
            mode: self.runtime.mode(),
            cwd: self.runtime.host_cwd(),
            tenures: active,
        };
    }

    fn stopped(&self) -> bool {
        self.ended == Some(StopEvidence::Confirmed)
    }

    /// Judges the folder and walks its baseline; refuses a root a VM may still reach.
    fn judge(&self, folder: &ChosenFolder) -> Result<Step, String> {
        if self.tenures.iter().filter(|t| t.shared()).count() >= MAX_FOLDERS {
            let full = vm_manager::Error::TooManyFolders { max: MAX_FOLDERS };
            return Err(format!(
                "Nothing was shared: {}.",
                full.worded(|path| shown(path))
            ));
        }
        let grant = Grant::open(&folder.path, self.product.territory, self.product.name)?;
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
        let read_only = folder.read_only || self.product.forces_read_only(&self.options);
        let baseline = (!read_only).then(|| {
            Manifest::of_folder_via(
                grant.root(),
                self.product.territory,
                self.product.name,
                &self.stop,
                &mut |_so_far| {},
            )
        });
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
        hold: &mut Hold,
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
                        "`{}` was not shared: {} could not read it first to account for \
                         changes, so it would not be able to say what the assistant changed \
                         ({why}).",
                        grant.label(),
                        self.product.name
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
        let mut next_shared = shared_of(&self.tenures);
        next_shared.insert(tenure.name.clone(), tenure.share());
        match self
            .runtime
            .share(&tenure.name, &tenure.share(), &next_shared, hold)
        {
            ShareResult::Added => {
                let id = TenureId::from(self.tenures.len());
                self.tenures.push(tenure);
                self.sync_tenure_map();
                FolderOutcome::Added { tenure: id }
            }
            ShareResult::Refused(message) => FolderOutcome::Refused { message },
            ShareResult::Ended { why, stop } => ending(
                &mut self.ended,
                &why,
                stop,
                Some(&tenure.grant.label()),
                self.product.name,
                self.runtime.mode(),
            ),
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
        let name = current.name.clone();
        let mut remaining_shared = shared_of(&self.tenures);
        remaining_shared.remove(&name);

        let result = self
            .runtime
            .withdraw(&name, &remaining_shared, survivors, hold);
        let product_name = self.product.name;
        let runtime_mode = self.runtime.mode();
        match result {
            WithdrawResult::Withdrawn(withdrawn) => {
                let tenure = &mut self.tenures[usize::from(id)];
                tenure.withdrawn = Some(withdrawn);
                tenure.walk(self.product, &self.stop);
                self.sync_tenure_map();
                FolderOutcome::Withdrawn { tenure: id }
            }
            WithdrawResult::Refused(message) => FolderOutcome::Refused { message },
            WithdrawResult::Busy(survivors) => {
                FolderOutcome::busy(id, name.as_str(), &survivors, product_name, runtime_mode)
            }
            WithdrawResult::Ended { why, stop } => ending(
                &mut self.ended,
                &why,
                stop,
                None,
                product_name,
                runtime_mode,
            ),
        }
    }

    pub(crate) fn end(self) -> Result<(), String> {
        self.runtime.end()
    }
}

fn start_vm_with_booted(
    product: &'static Product,
    options: StartOptions,
    pending: Vec<PendingFolder>,
    policy: ral_core::egress::NetPolicy,
    booted: vm_manager::Booted,
    mut config: LaunchConfig,
    provider: Arc<provider::Provider>,
) -> Result<(exarch::vm::Guest, Vec<Tenure>), String> {
    let setup = || -> Result<(Vec<Tenure>, ral_core::data::FOValue, netgate::AuditLog), String> {
        let tenures = settle_initial(product, pending)?;
        let shared = shared_of(&tenures);
        config.system = (product.vm_prompt)(&options, &shared)?;
        let ceiling = (product.vm_ceiling)(&options)?;
        let audit = product
            .app
            .own(XdgKind::State)
            .and_then(netgate::AuditLog::open)
            .map_err(|e| format!("network audit ledger: {e}"))?;
        Ok((tenures, ceiling, audit))
    };
    let (tenures, ceiling, audit) = match setup() {
        Ok(parts) => parts,
        Err(why) => {
            let _ = booted.machine.shutdown();
            return Err(why);
        }
    };
    let guest = exarch::vm::Guest::start(
        booted,
        config,
        ceiling,
        provider,
        netgate::Config {
            policy: Arc::new(policy),
            audit,
            dialer: Arc::new(netgate::System),
        },
    )?;
    for tenure in &tenures {
        if let Err(err) = guest.mount(&tenure.name, &tenure.share()) {
            let message = match err {
                MountError::Refused(err) => format!("{}.", err.worded(|path| shown(path))),
                MountError::Ended { why, .. } => why,
            };
            let _ = guest.end();
            return Err(message);
        }
    }
    Ok((guest, tenures))
}

fn settle_initial(
    product: &'static Product,
    pending: Vec<PendingFolder>,
) -> Result<Vec<Tenure>, String> {
    let mut tenures = Vec::with_capacity(pending.len());
    for item in pending {
        let ledger = match item.baseline.map(Baseline::settle) {
            None => Ledger::ReadOnly,
            Some(Ok(baseline)) => Ledger::Kept {
                baseline,
                latest: None,
            },
            Some(Err(why)) => {
                return Err(format!(
                    "`{}` could not be read before starting: {} could not account for \
                     changes, so starting stopped ({why}).",
                    item.grant.label(),
                    product.name
                ));
            }
        };
        tenures.push(Tenure {
            name: item.name,
            grant: item.grant,
            ledger,
            withdrawn: None,
        });
    }
    Ok(tenures)
}

fn shared_of(tenures: &[Tenure]) -> Shared {
    (tenures.iter())
        .filter(|t| t.shared())
        .map(|t| (t.name.clone(), t.share()))
        .collect()
}

/// The runtime has ended: no later change can be made, and `ended` records how it stopped.
fn ending(
    ended: &mut Option<StopEvidence>,
    why: &str,
    stop: StopEvidence,
    adding: Option<&str>,
    product_name: &str,
    runtime: RuntimeMode,
) -> FolderOutcome {
    let outcome = FolderOutcome::ended(why, &stop, adding, product_name, runtime);
    *ended = Some(stop);
    outcome
}

impl Seat for Conversation {
    fn root(&self) -> AgentId {
        self.runtime.root()
    }

    fn feed(&self) -> &BusReceiver {
        self.runtime.feed()
    }

    fn engine_lost(&self, cause: &Severed) -> String {
        self.runtime.engine_lost(cause)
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
        let product = self.product;
        let stop = &self.stop;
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
                grant,
                baseline,
            } => self.share(name, grant, baseline, held),
            Step::Withdraw { tenure, survivors } => self.withdraw(tenure, survivors, held),
            Step::Refuse { message } => FolderOutcome::Refused { message },
        }
    }

    fn folders(&self) -> Vec<TenureDto> {
        let stopped = self.stopped();
        let mode = self.runtime.mode();
        (self.tenures.iter().enumerate())
            .map(|(index, t)| TenureDto {
                id: index.into(),
                name: t.name.as_str().to_owned(),
                label: t.grant.label(),
                path: t.grant.root().to_path_buf(),
                read_only: matches!(t.ledger, Ledger::ReadOnly),
                withdrawn: (t.withdrawn).map(|w| Withdrawal::of(w, t.name.as_str(), stopped, mode)),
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

pub(crate) fn boot_media(product: &'static Product) -> Result<vm_manager::BootMedia, String> {
    let exe = std::env::current_exe().map_err(|cause| {
        format!(
            "{} could not locate its executable to find boot media: {cause}",
            product.slug
        )
    })?;
    let cache = product
        .app
        .own(XdgKind::Cache)
        .map_err(|cause| format!("{} could not locate its boot cache: {cause}", product.slug))?
        .path()
        .join("boot");
    let rootfs = product.rootfs;
    Ok(Box::new(move || media::locate(&exe, rootfs)?.ready(&cache)))
}
