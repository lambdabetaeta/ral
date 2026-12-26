//! One conversation, begun in a machine or on this computer.

use super::accounts::select_account;
use super::stop::Stop;
use crate::product::{Product, RuntimeMode, StartOptions};
use crate::wire::{Choice, ChosenFolder, Opening, Preparation};
use exarch::app::RunLock;
use exarch::ground::{Place, Shares};
use exarch::host::{Ground, HELPER_IDLE, Host, LaunchConfig, LaunchEngine};
use exarch::provider::{self, Bureau, Holdings};
use exarch::record::AgentId;
use exarch::vm::{Folder, Guest, Tenure, shared_of};
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::shown;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Keys the runs begun with no folder: relative, so no folder's project is theirs.
const NO_FOLDER: &str = "no-folder";

/// Where a conversation whose first folder is `first` keeps its run and its model.
fn project_of(first: Option<&Folder>) -> &Path {
    first.map_or_else(|| NO_FOLDER.as_ref(), |folder| folder.root().as_path())
}

/// The model last chosen where a conversation sharing `first` first would run.
pub(crate) fn remembered(product: &'static Product, first: Option<&Path>) -> Option<Choice> {
    let first = first.map(product.house.admit).transpose().ok()?;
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
    pub(crate) product: &'static Product,
}

pub(crate) enum Runtime {
    Vm(Guest, RunLock),
    Host(Host),
}

impl Runtime {
    pub(crate) fn host(&self) -> &Host {
        match self {
            Self::Vm(guest, _) => guest.host(),
            Self::Host(host) => host,
        }
    }

    pub(crate) fn mode(&self) -> RuntimeMode {
        match self {
            Self::Vm(..) => RuntimeMode::Vm,
            Self::Host(_) => RuntimeMode::Host,
        }
    }

    pub(crate) fn root(&self) -> AgentId {
        self.host().children()[0]
    }

    fn end(self) -> Result<(), String> {
        match self {
            Self::Vm(guest, lock) => guest.end(lock),
            Self::Host(host) => {
                let failures = host.end();
                if failures.is_empty() {
                    Ok(())
                } else {
                    Err(failures.join("\n"))
                }
            }
        }
    }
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
        let held = options.holds_read_only();
        let tenures = exarch::vm::opening_folders(
            folders
                .iter()
                .map(|c| (c.path.as_ref(), c.read_only && held)),
            |path| (product.house).admit_chosen(path, options.runtime == RuntimeMode::Vm),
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

        let cwd = project_of(tenures.first().map(|tenure| &tenure.folder));
        exarch::runs::sweep_unbegun(product.app, cwd);
        let (run_dir, run_lock) = product.app.new_run(cwd)?;
        let project = (product.app.project(cwd))
            .map_err(|e| format!("could not open this folder's settings: {e}"))?;

        let bureau = Arc::new(Bureau::Live(holdings.clone()));
        let provider = bureau.build(&chosen, &tuning, None, &provider::unrecorded())?;
        let opening = Opening::from(provider.selected());
        let selected = provider.selected().clone();

        let mut config = LaunchConfig {
            stop: None,
            run_dir,
            resume_on_reset: false,
            returns: false,
            ground: None,
            sandbox: None,
            helper_idle: HELPER_IDLE,
            tools: provider::Toolset::offered(false),
            disk_warn_bytes,
            fuel: exarch::host::SPAWN_FUEL,
            search: policy.search,
            bureau,
            max_tokens: None,
            roles: provider::roles::Roles::default(),
        };

        let runtime = if let Some(hypervisor) = hypervisor {
            standing(stop)?;
            progress(Preparation::Booting);
            let booted = exarch::vm::boot(product.app, &*hypervisor, policy)?;
            progress(Preparation::Readying);
            let opened = || unless_stopped(tenures, stop);
            let guest = start_vm(product, options, opened, booted, config, provider)?;
            Runtime::Vm(guest, run_lock)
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
            let (grants, cwd) = (product.house.host_workspace)(options.profile, &shared, &scratch)?;
            let system = (product.house.host_prompt)(options.profile, &shared, &grants, &cwd)?;
            let engine =
                LaunchEngine::home(Arc::clone(&scratch), cwd, grants, TerminalState::default())
                    .map_err(|e| e.plain())?;
            let place = Place::Here { scratch, baseline };
            config.ground = Some(ground(product, options, place, tenures));
            let (host, _) = Host::start(
                config,
                system,
                engine,
                provider,
                ral_core::protocol::RecordedGrants::default(),
                None,
            )
            .map_err(|e| e.to_string())?;
            Runtime::Host(host)
        };

        // Only once the run has started.
        keep(&project, &selected);
        let conversation = Self {
            runtime,
            project,
            product,
        };
        Ok((conversation, opening))
    }

    pub(crate) fn end(self) -> Result<(), String> {
        self.runtime.end()
    }
}

fn ground(
    product: &'static Product,
    options: StartOptions,
    place: Place,
    tenures: Vec<Tenure>,
) -> Mutex<Box<dyn Ground>> {
    let shares = Shares::new(&product.house, options.profile, place, tenures);
    Mutex::new(Box::new(shares))
}

/// Start the machine with every folder `opened` gives shared; a failure before the start stops
/// the machine.
fn start_vm(
    product: &'static Product,
    options: StartOptions,
    opened: impl FnOnce() -> Result<Vec<Tenure>, String>,
    booted: (vm_manager::Booted, netgate::Gate),
    mut config: LaunchConfig,
    provider: Arc<provider::Provider>,
) -> Result<Guest, String> {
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
    let begin = |mounts, engine| {
        config.ground = Some(ground(product, options, Place::Machine(mounts), tenures));
        let grants = ral_core::protocol::RecordedGrants::default();
        Host::start(config, system, engine, provider, grants, None)
    };
    Guest::start(booted, ceiling, &shared, begin).map(|(guest, _)| guest)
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

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::{WORKSPACE, workshop};
    use exarch::provider::credential::CredentialStore;
    use exarch::provider::identity;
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
        let store = CredentialStore::of(&[service]);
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
        let opening = || vec![Tenure::for_test(dir.path())];
        let stop = Stop::default();
        assert!(unless_stopped(opening(), &stop).is_ok());
        stop.stop();
        assert!(unless_stopped(opening(), &stop).is_err());
    }
}
