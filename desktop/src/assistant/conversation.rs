//! Shared folders and one dual-mode assistant runtime (`Vm` or `Host`).

use super::accounts::select_account;
use super::prompt;
use super::runtime::{HostRuntime, Proof, Runtime, Unmade};
use super::stop::Stop;
use crate::folder::grant;
use crate::product::{Product, RuntimeMode, Shared, StartOptions};
use crate::wire::{
    Choice, ChosenFolder, FolderChange, FolderOutcome, Opening, Preparation, RequestId, Survivors,
    TenureDto, TenureId, Withdrawal,
};
use exarch::host::{
    Admission, Brief, Gate, HELPER_IDLE, Hold, Host, LaunchConfig, LaunchEngine, SharedFolder,
};
use exarch::provider::{self, Bureau, Holdings};
use exarch::vm::{Folder, Guest};
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::shown;
use std::path::Path;
use std::sync::Arc;
use vm_manager::{FolderName, Share, StopEvidence, Withdrawn};

/// Keys the runs begun with no folder: relative, so no folder's project is theirs.
const NO_FOLDER: &str = "no-folder";

/// One sharing of a folder, from its addition to its withdrawal.
pub(crate) struct Tenure {
    name: FolderName,
    folder: Folder,
    read_only: bool,
    /// `None` while shared.
    withdrawn: Option<Proof>,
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
            read_only: self.read_only,
        }
    }
}
/// A human's change, judged and prepared before anything is exposed.
pub(crate) enum Step {
    /// Only the exposure is left.
    Share {
        name: FolderName,
        folder: Folder,
        read_only: bool,
    },
    Withdraw {
        tenure: TenureId,
        survivors: Survivors,
    },
    Refuse {
        message: String,
    },
}

/// Where a conversation whose first folder is `first` keeps its run and its model.
fn project_of(first: Option<&Folder>) -> &Path {
    first.map_or_else(|| NO_FOLDER.as_ref(), |folder| folder.root().as_path())
}

/// The model last chosen where a conversation sharing `first` first would run.
pub(crate) fn remembered(product: &'static Product, first: Option<&Path>) -> Option<Choice> {
    let first = first
        .map(|path| grant::admit(path, product))
        .transpose()
        .ok()?;
    let project = product.app.existing_project(project_of(first.as_ref()));
    recalled(&project.ok()??)
}

/// The choice saved in `project`.
fn recalled(project: &OwnDir) -> Option<Choice> {
    let state = provider::state::load(project)?;
    Some(Choice {
        account: state.provider,
        model: state.model,
        effort: None,
        via: state.via,
    })
}

/// Save what a conversation started on; as at a terminal launch, a failure is not fatal.
fn keep(project: &OwnDir, selected: &provider::Selected) {
    let _ = provider::state::save(project, &provider::state::State::of(selected));
}

pub(crate) struct Conversation {
    pub(crate) runtime: Runtime,
    /// Where the chosen model is saved.
    pub(crate) project: OwnDir,
    pub(crate) shares: Shares,
}

/// What the user shares, and what became of it.
pub(crate) struct Shares {
    product: &'static Product,
    options: StartOptions,
    /// Append-only: a tenure's index is its id.
    tenures: Vec<Tenure>,
    /// How the runtime was seen to end, once a change could not be confirmed.
    ended: Option<StopEvidence>,
    /// How many changes were made.
    changes: u32,
    /// The next job is admitted, and none has been seen to come of it.
    released: bool,
    /// A change prepared, for as long as it cannot be made.
    ready: Option<(RequestId, Step)>,
}

impl Conversation {
    /// Judge chosen folders and boot the selected runtime once.
    pub(crate) fn begin(
        product: &'static Product,
        options: StartOptions,
        folders: &[ChosenFolder],
        holdings: &Holdings,
        choice: Choice,
        stop: &Stop,
        progress: &dyn Fn(Preparation),
    ) -> Result<(Self, Opening), String> {
        let options = product.normalize_options(options)?;
        let judged = exarch::vm::opening_folders(
            folders.iter().map(|c| (c.path.as_path(), c.read_only)),
            |path| grant::admit(path, product),
            options.read_only(),
        )?;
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
        let provider::Pick {
            choice: chosen,
            tuning,
        } = select_account(&holdings.store, choice, product)?;

        let cwd = project_of(judged.first().map(|(_, folder, _)| folder));
        let (run_dir, run_lock) = product.app.new_run(cwd)?;
        let project = (product.app.project(cwd))
            .map_err(|e| format!("could not open this folder's settings: {e}"))?;

        let tenures: Vec<Tenure> = judged
            .into_iter()
            .map(|(name, folder, read_only)| Tenure {
                name,
                folder,
                read_only,
                withdrawn: None,
            })
            .collect();

        let bureau = Arc::new(Bureau::Live(holdings.clone()));
        let provider = bureau.build(&chosen, &tuning, None, &provider::unrecorded())?;
        let opening = Opening::from(provider.selected());
        let selected = provider.selected().clone();

        let config = LaunchConfig {
            stop: None,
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
            progress(Preparation::Booting);
            let booted = exarch::vm::boot(product.app, &*hypervisor, policy)?;
            progress(Preparation::Readying);
            let opened = || unless_stopped(tenures, stop);
            let (guest, tenures) = start_vm(product, options, opened, booted, config, provider)?;
            (Runtime::Vm(guest, run_lock), tenures)
        } else {
            let tenures = unless_stopped(tenures, stop)?;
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
            let engine =
                LaunchEngine::home(Arc::clone(&scratch), cwd, grants, TerminalState::default())
                    .map_err(|e| e.plain())?;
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
                }),
                tenures,
            )
        };

        // Only once the run has started.
        keep(&project, &selected);
        let shares = Shares::new(product, options, tenures);
        let conversation = Self {
            runtime,
            project,
            shares,
        };
        Ok((conversation, opening))
    }

    pub(crate) fn end(self) -> Result<(), String> {
        self.runtime.end()
    }
}

impl Shares {
    pub(crate) fn new(
        product: &'static Product,
        options: StartOptions,
        tenures: Vec<Tenure>,
    ) -> Self {
        Self {
            product,
            options,
            tenures,
            ended: None,
            changes: 0,
            released: false,
            ready: None,
        }
    }

    fn stopped(&self) -> bool {
        self.ended == Some(StopEvidence::Confirmed)
    }

    /// Judges the folder; refuses a root a machine may still pin.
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
        Ok(Step::Share {
            name,
            folder,
            read_only,
        })
    }

    /// The hot-add path.
    fn share(
        &mut self,
        runtime: &Runtime,
        name: FolderName,
        folder: Folder,
        read_only: bool,
        hold: &mut Hold,
    ) -> FolderOutcome {
        let label = folder.root().to_string();
        let tenure = Tenure {
            name,
            folder,
            read_only,
            withdrawn: None,
        };
        let share = tenure.share();
        let mut next = shared_of(&self.tenures);
        next.insert(tenure.name.clone(), share.clone());
        match runtime.share(&tenure.name, &share, &next, hold) {
            Ok(()) => {
                let id = TenureId::from(self.tenures.len());
                self.tenures.push(tenure);
                self.changes += 1;
                FolderOutcome::Added { tenure: id }
            }
            Err(Unmade::Busy(workers)) => FolderOutcome::Refused {
                message: format!(
                    "`{label}` was not shared: commands or helpers the assistant left running \
                     ({workers}) must finish first."
                ),
            },
            Err(Unmade::Refused(message)) => FolderOutcome::Refused { message },
            Err(Unmade::Ended { why, stop }) => self.ending(runtime, &why, stop, Some(&label)),
        }
    }

    fn withdraw(
        &mut self,
        runtime: &Runtime,
        id: TenureId,
        survivors: Survivors,
        hold: &mut Hold,
    ) -> FolderOutcome {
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
        match runtime.withdraw(&name, &share, &rest, survivors, hold) {
            Ok(proof) => {
                self.tenures[usize::from(id)].withdrawn = Some(proof);
                self.changes += 1;
                FolderOutcome::Withdrawn { tenure: id }
            }
            Err(Unmade::Busy(survivors)) => {
                FolderOutcome::busy(id, name.as_str(), &survivors, self.product, runtime.mode())
            }
            Err(Unmade::Refused(message)) => FolderOutcome::Refused { message },
            Err(Unmade::Ended { why, stop }) => self.ending(runtime, &why, stop, None),
        }
    }

    /// The runtime has ended: no later change can be made, and `ended` records how it stopped.
    /// `adding` is the folder, as the user knows it, whose sharing ended it.
    fn ending(
        &mut self,
        runtime: &Runtime,
        why: &str,
        stop: StopEvidence,
        adding: Option<&str>,
    ) -> FolderOutcome {
        let outcome = FolderOutcome::ended(why, &stop, adding, self.product, runtime.mode());
        self.ended = Some(stop);
        outcome
    }

    fn ready(&self, change: &FolderChange) -> Step {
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

    /// A job has settled, so the release is taken.
    pub(crate) fn settled(&mut self) {
        self.released = false;
    }

    /// Admit the next job; `false` once the root has ended.
    pub(crate) fn release(&mut self, runtime: &Runtime) -> bool {
        self.released = runtime.host().release(runtime.root());
        self.released
    }

    /// Make `change` and tell the agent, or `None` while a job may come of the release, or an
    /// agent works.
    pub(crate) fn change(
        &mut self,
        runtime: &Runtime,
        request: RequestId,
        change: &FolderChange,
    ) -> Result<Option<FolderOutcome>, String> {
        if self.released {
            if runtime.host().revoke(runtime.root()) != Ok(Gate::Revoked) {
                return Ok(None);
            }
            self.released = false;
        }
        let ready = match self.ready.take() {
            Some((id, ready)) if id == request => ready,
            _ => self.ready(change),
        };
        let Some(mut hold) = runtime.host().try_hold() else {
            self.ready = Some((request, ready));
            return Ok(None);
        };
        let outcome = match ready {
            Step::Share {
                name,
                folder,
                read_only,
            } => self.share(runtime, name, folder, read_only, &mut hold),
            Step::Withdraw { tenure, survivors } => {
                self.withdraw(runtime, tenure, survivors, &mut hold)
            }
            Step::Refuse { message } => FolderOutcome::Refused { message },
        };
        if !outcome.ends() {
            self.tell(runtime)?;
        }
        Ok(Some(outcome))
    }

    /// Have the agent know what is shared now.
    pub(crate) fn tell(&self, runtime: &Runtime) -> Result<(), String> {
        let folders = (self.tenures.iter()).map(|t| {
            let share = t.share();
            (runtime.folder_path(&t.name, &share), share, t.shared())
        });
        let restarts = runtime.mode() == RuntimeMode::Host;
        let brief = prompt::brief(folders, self.changes, restarts);
        let folders = (shared_of(&self.tenures).into_iter())
            .map(|(name, share)| SharedFolder {
                name: name.as_str().to_owned(),
                folder: ral_core::path::shown(&share.folder),
                read_only: share.read_only,
            })
            .collect();
        let brief = Brief { brief, folders };
        (runtime.host().brief(runtime.root(), brief))
            .map_err(|why| format!("The assistant could not be told of its folders: {why}"))
    }

    pub(crate) fn folders(&self) -> Vec<TenureDto> {
        let stopped = self.stopped();
        (self.tenures.iter().enumerate())
            .map(|(index, t)| TenureDto {
                id: index.into(),
                name: t.name.as_str().to_owned(),
                label: t.label(),
                path: t.folder.root().as_path().to_path_buf(),
                read_only: t.read_only,
                withdrawn: (t.withdrawn)
                    .map(|proof| Withdrawal::of(proof, t.name.as_str(), stopped)),
            })
            .collect()
    }
}

/// Start the machine with every folder `opened` gives shared; a failure before the start stops
/// the machine.
fn start_vm(
    product: &'static Product,
    options: StartOptions,
    opened: impl FnOnce() -> Result<Vec<Tenure>, String>,
    booted: (vm_manager::Booted, netgate::Gate),
    config: LaunchConfig,
    provider: Arc<provider::Provider>,
) -> Result<(Guest, Vec<Tenure>), String> {
    let setup = || {
        let tenures = opened()?;
        let system = (product.vm_prompt)(&options, &shared_of(&tenures))?;
        let ceiling = (product.vm_ceiling)(&options)?;
        Ok::<_, String>((tenures, system, ceiling))
    };
    let (tenures, system, ceiling) = match setup() {
        Ok(parts) => parts,
        Err(why) => {
            let (booted, gate) = booted;
            gate.stop();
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
    let (guest, _) = Guest::start(booted, config, system, ceiling, provider, &shared, None)?;
    Ok((guest, tenures))
}

/// The opening tenures, refused once the attempt has stood down so that nothing is shared.
fn unless_stopped(tenures: Vec<Tenure>, stop: &Stop) -> Result<Vec<Tenure>, String> {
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

/// A sharing of the writable folder `dir`, as a start makes it.
#[cfg(test)]
pub(crate) fn opened_for_test(dir: &std::path::Path) -> Tenure {
    let folder = Folder::admit(dir).expect("an admissible folder");
    Tenure {
        name: folder.mint(&[]),
        folder,
        read_only: false,
        withdrawn: None,
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::{WORKSPACE, workshop};
    use exarch::provider::credential::CredentialStore;
    use exarch::provider::identity::{self, Account};
    use exarch::provider::scripted::Script;
    use std::sync::Mutex;

    #[test]
    fn a_start_on_the_remembered_choice_leaves_it_as_saved() {
        let [before, after] = ["remembered", "started"].map(|tag| OwnDir::for_test(tag).unwrap());
        assert!(recalled(&before).is_none());
        let saved = provider::state::State {
            provider: "anthropic".into(),
            provider_name: "anthropic".into(),
            model: "model-a".into(),
            via: Some(provider::Via::parse("deepinfra/fp8").unwrap()),
        };
        provider::state::save(&before, &saved).unwrap();

        let name = identity::ServiceName::declared("anthropic").unwrap();
        let mut service = identity::built_in(&name).unwrap();
        // A credential from the start, there being no key to save here.
        service.key_optional = true;
        let mut store = CredentialStore::default();
        store.declare(Account::of_service(service));
        let choice = recalled(&before).unwrap();
        let pick = select_account(&Mutex::new(store), choice, &WORKSPACE).unwrap();
        let provider = Bureau::scripted([Script::new()])
            .build(&pick.choice, &pick.tuning, None, &provider::unrecorded())
            .unwrap();
        keep(&after, provider.selected());

        assert_eq!(provider::state::load(&after), Some(saved));
    }

    #[test]
    fn an_ended_start_shares_nothing() {
        let dir = workshop("start-ended");
        let opening = || vec![opened_for_test(dir.path())];
        let stop = Stop::default();
        assert!(unless_stopped(opening(), &stop).is_ok());
        stop.stop();
        assert!(unless_stopped(opening(), &stop).is_err());
    }
}
