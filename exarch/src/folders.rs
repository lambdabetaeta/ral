//! The machine or directory the shells use, and the folders shared with them.

mod brief;

use crate::app::Scratch;
use crate::config::{Stated, change};
use crate::host::{FolderHost, Rebind, RebindOutcome};
use crate::policy::{CapabilityFile, Profile, without_session};
use crate::product::{Product, Shells, Workspace};
use crate::prompt::{self, EditScheme};
use crate::provider::state::{self, State};
use crate::record::{Brief, FolderChange, FolderOutcome, Proof, RecordedFolder, Survivors};
pub use crate::vm::Folder;
use crate::vm::{Mounts, SharedFolder};
use ral_core::authority::grant::freeze::PathBase;
use ral_core::authority::grant::value::Side;
use ral_core::authority::policy::{Baseline, GrantStack};
use ral_core::path::{CwdPath, RemotePath, shown, whereabouts};
use std::path::Path;
use std::sync::Arc;
use vm_manager::{FolderName, MountError, StopEvidence, UnmountError, WithdrawalProof};

impl Product {
    /// Whether this computer can run its machine, which takes no time to tell.
    ///
    /// # Errors
    /// Why it cannot, worded for the person choosing where to run.
    pub fn machine(&self) -> Result<(), String> {
        crate::vm::available(self.app, self.rootfs)
    }

    /// The last model chosen for the project identified by `first`.
    pub fn remembered(&self, first: Option<&Path>) -> Option<State> {
        let first = first.map(self.admit).transpose().ok()?;
        let project = self.app.existing_project(project_of(first.as_ref()));
        state::load(&project.ok()??)
    }

    /// Admit the folder at `path`, for a `machine` or else for shells here, whose sandbox keeps
    /// them, but under `dangerous`, from what the apps keep.
    ///
    /// # Errors
    /// [`Self::admit`]'s, and for a machine [`Folder::clear_of_apps`]'s.
    pub fn open(&self, path: &Path, machine: bool) -> Result<Folder, String> {
        let folder = (self.admit)(path)?;
        if machine {
            folder.clear_of_apps()
        } else {
            Ok(folder)
        }
    }

    /// [`Self::open`], of the folder that was chosen at `path`, which was its own then: since,
    /// an agent may have put a link there.
    ///
    /// # Errors
    /// [`Self::open`]'s, and where the link leads.
    pub fn admit_chosen(&self, path: &Path, machine: bool) -> Result<Folder, String> {
        let folder = self.open(path, machine)?;
        if folder.root().as_path() == path {
            return Ok(folder);
        }
        Err(format!(
            "`{}` now leads to `{}`, which is not the folder that was chosen, so it was not \
             shared. Choose the folder again.",
            shown(path),
            folder.root()
        ))
    }
}

/// Keys the exarchates begun with no folder: relative, so no folder's project is theirs.
const NO_FOLDER: &str = "no-folder";

/// The project key for an app's log and model choice.
pub(crate) fn project_of(first: Option<&Folder>) -> &Path {
    first.map_or_else(|| NO_FOLDER.as_ref(), |folder| folder.root().as_path())
}

/// What was approved of the project in `folder`, for a `product` that takes it: Synod does not.
///
/// # Errors
/// It cannot be read, or a place that it names cannot be found.
pub(crate) fn approved_in(
    product: &Product,
    folder: &Folder,
) -> Result<Option<CapabilityFile>, String> {
    if matches!(product.shells, Shells::MachineOnly) {
        return Ok(None);
    }
    let folder = CwdPath::new(folder.root().as_path().into()).map_err(|why| why.to_string())?;
    let project = product.app.existing_project(folder.as_path())?;
    let approved = change::approved(project.as_ref())?;
    (approved.as_ref().and_then(Stated::granted))
        .map(|read| read.moored(&folder).map_err(|why| why.plain()))
        .transpose()
}

/// All that the config files give shells over `shared`: `config`, and what was approved of each.
pub(crate) fn config_over<'a>(
    config: &[CapabilityFile],
    shared: impl IntoIterator<Item = &'a SharedFolder>,
) -> Vec<CapabilityFile> {
    let approved = shared.into_iter().filter_map(|of| of.approved.clone());
    config.iter().cloned().chain(approved).collect()
}

/// That a machine over `shared` breaks no denial of `config`: it keeps no program from a file of a
/// folder that it has.
///
/// # Errors
/// A denial that would not hold.
pub(crate) fn holds_in_a_machine<'a>(
    config: &[CapabilityFile],
    shared: impl IntoIterator<Item = &'a SharedFolder>,
) -> Result<(), String> {
    let shared: Vec<_> = shared.into_iter().collect();
    let refused = |file: &CapabilityFile, denial: &str, reach: &str, instead: &str| {
        Err(format!(
            "{} denies {denial}, and no machine can hold that: its programs reach every file of \
             {reach}. Run the shells on this computer{instead}, or take the denial out.",
            shown(&file.path)
        ))
    };
    for read in config {
        for (key, place, denial) in read.placed_denials() {
            // Every machine has a scratch, whatever is shared.
            let Some(place) = place.filter(|place| place.base != PathBase::Scratch) else {
                return refused(read, &denial, "its scratch", "");
            };
            for of in &shared {
                if of.read_only && key == "write" {
                    continue;
                }
                let root = of.folder.root();
                let cwd = CwdPath::new(root.as_path().into()).expect("a real path is absolute");
                let at = without_session(&cwd).resolve_path(place);
                if at.map_err(|why| why.plain())?.is_some_and(|at| {
                    whereabouts(at.as_str().as_ref()).map_or(true, |at| at.meets(root))
                }) {
                    let reach = format!("the shared folder {root}");
                    return refused(read, &denial, &reach, ", leave the folder out");
                }
            }
        }
    }
    Ok(())
}

/// The folders `had` of an exarchate that is over, each under its name, for the one in its place;
/// and why any that is gone too, is elsewhere now or is no longer admitted is left out.
pub(crate) fn share_again(
    product: &Product,
    had: Vec<RecordedFolder>,
    profile: Profile,
    machine: bool,
) -> (Vec<SharedFolder>, Vec<String>) {
    let again = |had: RecordedFolder| -> Result<SharedFolder, String> {
        let folder = product.admit_chosen(had.folder.as_ref(), machine)?;
        let name = FolderName::new(had.name)?;
        let read_only = profile.holds(had.read_only, machine);
        Ok(SharedFolder::new(name, folder, read_only))
    };
    let (mut folders, mut left) = (Vec::new(), Vec::new());
    for had in had {
        match again(had) {
            Ok(shared_folder) => folders.push(shared_folder),
            Err(why) => left.push(format!("A folder is no longer shared. {why}")),
        }
    }
    (folders, left)
}

pub enum ShellBackend {
    Machine(Mounts),
    Here(HostShells),
}

pub struct HostShells {
    pub workspace: Workspace,
    pub scratch: Arc<Scratch>,
    /// The host's system reads, beside the stack in judging what the shells can read.
    pub baseline: Baseline,
}

impl HostShells {
    /// The sandbox of the shells over `shared`, in the order chosen, under all of `config`,
    /// where they start, and the system prompt.
    pub(crate) fn grants_for<'a>(
        &self,
        product: &Product,
        profile: Profile,
        config: &[CapabilityFile],
        shared: impl IntoIterator<Item = &'a SharedFolder>,
    ) -> Result<(GrantStack, CwdPath, String), String> {
        let folders: Vec<_> = (shared.into_iter())
            .map(SharedFolder::share)
            .map(|share| (share.folder, share.read_only))
            .collect();
        let (stack, cwd) = (self.workspace)(profile, &folders, &self.scratch, config)?;
        let own = || {
            let roots: Vec<_> = folders.iter().map(|(path, _)| path.as_path()).collect();
            let edit = EditScheme::Hash;
            prompt::assemble(&[], &stack, &self.baseline, &cwd, &roots, true, edit)
        };
        let system = (product.prompt)(&own)?;
        Ok((stack, cwd, system))
    }
}

pub struct Shares {
    product: &'static Product,
    profile: Profile,
    place: ShellBackend,
    /// The config files that hold over every folder.
    config: Vec<CapabilityFile>,
    /// Append-only: places here are the log's.
    folders: Vec<SharedFolder>,
    changes: u32,
}

enum ShareFailure {
    /// Commands left running may hold the folder; nothing changed. Names them.
    Busy(String),
    /// Nothing changed.
    Refused(String),
    /// The shells ended for `why`; `stop` is what is known of their stopping.
    Ended { why: String, stop: StopEvidence },
}

impl ShareFailure {
    fn refused(error: &vm_manager::Error) -> Self {
        Self::Refused(format!("{}.", error.worded(|path| shown(path))))
    }

    fn outcome(
        self,
        busy: impl FnOnce(String) -> FolderOutcome,
        adding: Option<String>,
    ) -> FolderOutcome {
        match self {
            Self::Busy(by) => busy(by),
            Self::Refused(why) => FolderOutcome::Refused(why),
            Self::Ended { why, stop } => FolderOutcome::Ended {
                why,
                unseen: match stop {
                    StopEvidence::Confirmed => None,
                    StopEvidence::Unconfirmed { why } => Some(why),
                },
                adding,
            },
        }
    }
}

impl FolderHost for Shares {
    fn brief(&self, outcome: Option<FolderOutcome>) -> Brief {
        let sharings = (self.folders.iter()).map(|t| (self.path_of(t), t.share(), t.withdrawn));
        let restarts = matches!(self.place, ShellBackend::Here(_));
        let product = self.product;
        Brief {
            brief: brief::brief(sharings, self.changes, restarts),
            folders: self.folders.iter().map(SharedFolder::recorded).collect(),
            outcome,
            profile: (product.shells.is_app() && product.takes_base).then_some(self.profile),
        }
    }

    fn change(&mut self, change: &FolderChange, rebind: &mut Rebind<'_>) -> FolderOutcome {
        match change {
            FolderChange::Share { folder, read_only } => {
                match self.judge(folder.as_ref(), *read_only) {
                    Ok(shared_folder) => self.share(shared_folder, rebind),
                    Err(why) => FolderOutcome::Refused(why),
                }
            }
            FolderChange::Withdraw { folder, survivors } => {
                self.withdraw(*folder, *survivors, rebind)
            }
        }
    }
}

impl Shares {
    #[must_use]
    pub fn new(
        product: &'static Product,
        profile: Profile,
        place: ShellBackend,
        config: Vec<CapabilityFile>,
        folders: Vec<SharedFolder>,
    ) -> Self {
        Self {
            product,
            profile,
            place,
            config,
            folders,
            changes: 0,
        }
    }

    fn path_of(&self, shared_folder: &SharedFolder) -> String {
        match self.place {
            ShellBackend::Machine(_) => RemotePath::from_static(guest_abi::layout::WORK)
                .join(shared_folder.name.as_str())
                .to_string(),
            ShellBackend::Here(_) => shared_folder.folder.root().to_string(),
        }
    }

    fn judge(&self, path: &Path, read_only: bool) -> Result<SharedFolder, String> {
        let live = || (self.folders.iter()).filter(|t| t.shared());
        crate::vm::room_for(live().count() + 1)?;
        let machine = matches!(self.place, ShellBackend::Machine(_));
        let folder = self.product.admit_chosen(path, machine)?;
        folder.clear_of(live().map(|t| (&t.name, &t.folder)))?;
        // A vacated mount may still pin its folder until the machine is confirmed stopped.
        let pinned = (self.folders.iter())
            .find(|t| t.withdrawn == Some(Proof::Vacated) && folder.meets(&t.folder));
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
        let read_only = self.profile.holds(read_only, machine);
        let mut new = SharedFolder::new(name, folder, read_only);
        new.approved = approved_in(self.product, &new.folder)?;
        if machine && self.profile != Profile::Dangerous {
            let all = || live().chain([&new]);
            holds_in_a_machine(&config_over(&self.config, all()), all())?;
            if let Some(read) = &new.approved
                && read.machine_denials() != Side::default()
            {
                return Err(format!(
                    "`{}` was not shared: {} denies more than files, which holds in a machine only \
                     from its start. Begin a new conversation with that folder.",
                    new.folder.root(),
                    shown(&read.path)
                ));
            }
        }
        Ok(new)
    }

    fn share(&mut self, shared_folder: SharedFolder, rebind: &mut Rebind<'_>) -> FolderOutcome {
        let label = shared_folder.folder.root().to_string();
        let share = shared_folder.share();
        let made = match &self.place {
            ShellBackend::Machine(mounts) => {
                (mounts.mount(&shared_folder.name, &share)).map_err(|error| match error {
                    MountError::Refused(error) => ShareFailure::refused(&error),
                    MountError::Ended { why, stop } => ShareFailure::Ended { why, stop },
                })
            }
            ShellBackend::Here(here) => {
                let live = self.folders.iter().filter(|of| of.shared());
                let next: Vec<_> = live.chain([&shared_folder]).collect();
                (self.rebind(here, &next, Survivors::Spare, rebind)).map(drop)
            }
        };
        match made {
            Ok(()) => {
                self.folders.push(shared_folder);
                self.changes += 1;
                FolderOutcome::Shared(self.folders.len() - 1)
            }
            Err(failure) => {
                let busy = |by| {
                    FolderOutcome::Refused(format!(
                        "`{label}` was not shared: commands or helpers the assistant left running \
                         ({by}) must finish first."
                    ))
                };
                failure.outcome(busy, Some(label.clone()))
            }
        }
    }

    fn withdraw(
        &mut self,
        at: usize,
        survivors: Survivors,
        rebind: &mut Rebind<'_>,
    ) -> FolderOutcome {
        let Some(current) = self.folders.get(at) else {
            return FolderOutcome::Refused(
                "There is no record of that folder here, so nothing changed. Look at the shared \
                 folders again."
                    .into(),
            );
        };
        if !current.shared() {
            return FolderOutcome::Refused(format!(
                "\u{201c}{}\u{201d} is no longer shared; nothing changed.",
                current.name.as_str()
            ));
        }
        let made = match &self.place {
            ShellBackend::Machine(mounts) => {
                let survivors = match survivors {
                    Survivors::Spare => vm_manager::Survivors::Spare,
                    Survivors::Stop => vm_manager::Survivors::Stop,
                };
                (mounts.unmount(&current.name, survivors))
                    .map(|proof| match proof {
                        WithdrawalProof::Removed => Proof::Gone,
                        WithdrawalProof::Vacated => Proof::Vacated,
                    })
                    .map_err(|error| match error {
                        UnmountError::Busy(by) => ShareFailure::Busy(by),
                        UnmountError::Refused(error) => ShareFailure::refused(&error),
                        UnmountError::Ended { why, stop } => ShareFailure::Ended { why, stop },
                    })
            }
            ShellBackend::Here(here) => {
                let rest = (self.folders.iter().enumerate())
                    .filter(|(other, of)| *other != at && of.shared());
                let rest: Vec<_> = rest.map(|(_, of)| of).collect();
                (self.rebind(here, &rest, survivors, rebind)).map(|stack| {
                    if reads(&stack, &here.baseline, current.folder.root().as_path()) {
                        Proof::Readable
                    } else {
                        Proof::Gone
                    }
                })
            }
        };
        match made {
            Ok(proof) => {
                self.folders[at].withdrawn = Some(proof);
                self.changes += 1;
                FolderOutcome::Withdrawn(at)
            }
            Err(failure) => failure.outcome(|by| FolderOutcome::Busy { folder: at, by }, None),
        }
    }

    /// Reboot the root's shell over `shared`, returning the stack it now runs under.
    fn rebind(
        &self,
        here: &HostShells,
        shared: &[&SharedFolder],
        survivors: Survivors,
        rebind: &mut Rebind<'_>,
    ) -> Result<GrantStack, ShareFailure> {
        let shared = || shared.iter().copied();
        let config = config_over(&self.config, shared());
        let (stack, cwd, system) = (here.grants_for(self.product, self.profile, &config, shared()))
            .map_err(ShareFailure::Refused)?;
        rebound(rebind(stack.clone(), cwd, system, survivors), stack)
    }
}

fn rebound(outcome: RebindOutcome, stack: GrantStack) -> Result<GrantStack, ShareFailure> {
    // Only the end of the host certifies a root's teardown, and it comes after this is told.
    let unconfirmed = || StopEvidence::Unconfirmed {
        why: "nothing has yet confirmed that the commands it started have stopped".into(),
    };
    match outcome {
        RebindOutcome::Rebound => Ok(stack),
        RebindOutcome::Ended { teardown_failures } => Err(ShareFailure::Ended {
            why: "commands from before the change could not be confirmed stopped".into(),
            stop: if teardown_failures.is_empty() {
                unconfirmed()
            } else {
                StopEvidence::Unconfirmed {
                    why: teardown_failures.join("; "),
                }
            },
        }),
        RebindOutcome::Busy { workers } => Err(ShareFailure::Busy(workers.join(", "))),
        RebindOutcome::Failed(why) => Err(ShareFailure::Refused(why)),
        RebindOutcome::LogRefused(why) => Err(ShareFailure::Ended {
            why: format!("the conversation's log refused the new instructions: {why}"),
            stop: unconfirmed(),
        }),
    }
}

/// Whether `stack` admits reading `folder` or anything in it; a folder that cannot be walked is not
/// proved unread.
fn reads(stack: &GrantStack, baseline: &Baseline, folder: &Path) -> bool {
    whereabouts(folder).map_or(true, |trace| stack.read_region(baseline).reaches(&trace))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::agent::testkit::tmp as workshop;
    use crate::app::EXARCH;
    use crate::policy::for_workspace;
    use crate::product::EXARCH_PRODUCT;
    use ral_core::authority::grant::value::{Grant, Target, listed};

    #[test]
    fn a_folder_into_which_what_the_apps_keep_has_come_is_not_shared_again() {
        let test =
            "folders::tests::a_folder_into_which_what_the_apps_keep_has_come_is_not_shared_again";
        crate::tests::with_xdg_home(test, |home| {
            let had = RecordedFolder {
                name: "home".into(),
                folder: Folder::admit(home).unwrap().root().to_string(),
                read_only: true,
                withdrawn: None,
            };
            let (folders, left) =
                share_again(&EXARCH_PRODUCT, vec![had], Profile::Reasonable, true);
            assert!(folders.is_empty() && left[0].contains("a machine may not reach"));
        });
    }

    #[test]
    fn a_withdrawn_folder_is_unread_only_where_the_new_stack_says_so() {
        let dir = workshop("runtime-reads");
        let (kept, gone) = (dir.path().join("kept"), dir.path().join("gone"));
        for folder in [&kept, &gone] {
            std::fs::create_dir(folder).expect("fixture folder");
        }
        let scratch = Scratch::for_test(EXARCH, "runtime-reads").expect("scratch");
        let stack = |profile| {
            for_workspace(profile, &[(kept.clone(), false)], &scratch, &[])
                .expect("a workspace stack")
                .0
        };
        let baseline = Baseline::default();
        let confined = stack(Profile::Confined);
        assert!(reads(&confined, &baseline, &kept));
        assert!(!reads(&confined, &baseline, &gone));
        assert!(reads(&stack(Profile::Dangerous), &baseline, &gone));
        assert!(
            reads(&confined, &baseline, dir.path()),
            "it holds one that is read"
        );
    }

    #[test]
    fn a_dangerous_host_holds_no_folder_read_only() {
        let dir = workshop("dangerous-read-only");
        let folder = real(dir.path());
        let scratch = Scratch::for_test(EXARCH, "dangerous-read-only").expect("scratch");
        let place = ShellBackend::Here(HostShells {
            workspace: |profile, folders, scratch, config| {
                for_workspace(profile, folders, scratch, config).map_err(|e| e.plain())
            },
            scratch: Arc::new(scratch),
            baseline: Baseline::default(),
        });
        let mut shares = Shares::new(&EXARCH_PRODUCT, Profile::Dangerous, place, vec![], vec![]);
        let asked = FolderChange::Share {
            folder: shown(&folder),
            read_only: true,
        };
        let outcome = shares.change(&asked, &mut |_, _, _, _| RebindOutcome::Rebound);
        assert!(matches!(outcome, FolderOutcome::Shared(0)), "{outcome:?}");
        assert!(!shares.brief(None).folders[0].read_only);
    }

    #[test]
    fn the_shells_start_in_the_folder_chosen_first_and_not_the_first_by_name() {
        let dir = workshop("chosen-order");
        let folders: Vec<_> = ["b", "a"]
            .map(|name| {
                let path = dir.path().join(name);
                std::fs::create_dir(&path).expect("fixture folder");
                SharedFolder::for_test(&real(&path))
            })
            .into();
        let here = HostShells {
            workspace: |profile, folders, scratch, config| {
                for_workspace(profile, folders, scratch, config).map_err(|e| e.plain())
            },
            scratch: Arc::new(Scratch::for_test(EXARCH, "chosen-order").expect("scratch")),
            baseline: Baseline::default(),
        };
        let (_, cwd, _) = here
            .grants_for(&EXARCH_PRODUCT, Profile::Reasonable, &[], &folders)
            .expect("grants over two folders");
        assert!(cwd.as_path().ends_with("b"), "{cwd:?}");
    }

    fn share(folder: &Path) -> FolderChange {
        FolderChange::Share {
            folder: shown(folder),
            read_only: false,
        }
    }

    fn withdraw(folder: usize, survivors: Survivors) -> FolderChange {
        FolderChange::Withdraw { folder, survivors }
    }

    fn in_a_machine(
        tag: &str,
        mount: impl FnMut(&FolderName) -> Result<(), MountError> + Send + 'static,
        unmount: impl FnMut(&FolderName, vm_manager::Survivors) -> Result<WithdrawalProof, UnmountError>
        + Send
        + 'static,
    ) -> (ral_core::own::TestDir, [std::path::PathBuf; 2], Shares) {
        let dir = workshop(tag);
        let folders = ["one", "two"].map(|name| {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).expect("fixture folder");
            real(&folder)
        });
        let place = ShellBackend::Machine(Mounts::for_test(mount, unmount));
        let shares = Shares::new(
            &EXARCH_PRODUCT,
            Profile::Reasonable,
            place,
            vec![],
            vec![SharedFolder::for_test(&folders[0])],
        );
        (dir, folders, shares)
    }

    fn real(folder: &Path) -> std::path::PathBuf {
        let admitted = Folder::admit(folder).expect("an admissible folder");
        admitted.root().as_path().to_path_buf()
    }

    fn made(shares: &mut Shares, change: &FolderChange) -> FolderOutcome {
        shares.change(change, &mut |_, _, _, _| panic!("a machine's shells stay"))
    }

    fn denies(deny: Side) -> CapabilityFile {
        CapabilityFile {
            path: "config.ral".into(),
            uses: vec![],
            grant: Grant {
                deny,
                ..Grant::default()
            },
            before: Vec::new(),
        }
    }

    fn proofs(shares: &Shares) -> Vec<Option<Proof>> {
        let brief = shares.brief(None);
        brief
            .folders
            .iter()
            .map(|folder| folder.withdrawn)
            .collect()
    }

    #[test]
    fn a_denial_that_no_machine_holds_keeps_the_folder_out_of_it() {
        let refuses = |_: &FolderName, _| panic!("nothing is taken back");
        let (_dir, [one, two], mut shares) = in_a_machine("folders-denied", |_| Ok(()), refuses);
        let place = |folder: &Path, name| {
            let place = PathBase::Cwd.path(name);
            let at = CwdPath::new(folder.into()).unwrap();
            (
                at,
                Side {
                    read: listed([place]),
                    ..Side::default()
                },
            )
        };
        let (at, inside) = place(&two, ".env");
        shares.config = vec![denies(inside).moored(&at).unwrap()];
        let refused = made(&mut shares, &share(&two));
        assert!(
            matches!(&refused, FolderOutcome::Refused(why) if why.contains(".env")),
            "{refused:?}"
        );
        let live = [SharedFolder::for_test(&one)];
        holds_in_a_machine(&shares.config, &live).expect("it lies in no shared folder");
        let writes = |read_only| {
            let folder = Folder::admit(&one).unwrap();
            let shared = SharedFolder::new(folder.mint(&[]), folder, read_only);
            let side = Side {
                write: listed([PathBase::Cwd.path("x")]),
                ..Side::default()
            };
            holds_in_a_machine(&[denies(side)], [&shared])
        };
        assert!(writes(true).is_ok() && writes(false).is_err());
    }

    #[test]
    fn a_denial_of_the_scratch_keeps_every_machine_away() {
        let dir = workshop("scratch-denied");
        let folder = Folder::admit(dir.path()).unwrap();
        let read_only = SharedFolder::new(folder.mint(&[]), folder, true);
        let place = || PathBase::Scratch.path("x");
        let sides = [
            Side {
                read: listed([place()]),
                ..Side::default()
            },
            Side {
                write: listed([place()]),
                ..Side::default()
            },
            Side {
                run: listed([Target::Dir(place())]),
                ..Side::default()
            },
        ];
        for side in sides {
            let config = [denies(side)];
            for shared in [vec![&read_only], vec![]] {
                let why = holds_in_a_machine(&config, shared).expect_err("it would not hold");
                assert!(why.contains("`scratch 'x'"), "{why}");
            }
        }
    }

    #[test]
    fn an_approved_denial_keeps_its_folder_out_of_a_machine_of_exarchs_own() {
        crate::tests::with_xdg_home(
            "folders::tests::an_approved_denial_keeps_its_folder_out_of_a_machine_of_exarchs_own",
            |_| {
                let refuses = |_: &FolderName, _| panic!("nothing is taken back");
                let mounts = |_: &FolderName| panic!("nothing is shared");
                let (_dir, [_, two], mut shares) =
                    in_a_machine("folders-approved", mounts, refuses);
                std::fs::create_dir(two.join(".exarch")).unwrap();
                let source = "return [deny: [read: [`cwd .env]]]";
                std::fs::write(two.join(".exarch/config.ral"), source).unwrap();
                let at = CwdPath::new(two.clone()).unwrap();
                let (mut yes, mut out) = (&b"y\n"[..], Vec::new());
                let app = EXARCH_PRODUCT.app;
                change::ask(app, &at, false, |_| Ok(()), &mut yes, &mut out).unwrap();
                let refused = made(&mut shares, &share(&two));
                assert!(
                    matches!(&refused, FolderOutcome::Refused(why) if why.contains(".env")),
                    "{refused:?}"
                );
            },
        );
    }

    #[test]
    fn a_folder_is_taken_back_only_on_the_machines_word() {
        let mut answers = vec![
            Ok(WithdrawalProof::Removed),
            Err(UnmountError::Busy("sleep (pid 7)".into())),
        ];
        let unmount = move |_: &FolderName, _| answers.pop().expect("asked twice");
        let (_dir, [one, _], mut shares) = in_a_machine("folders-word", |_| Ok(()), unmount);
        let busy = made(&mut shares, &withdraw(0, Survivors::Spare));
        assert!(matches!(busy, FolderOutcome::Busy { folder: 0, by } if by.contains("pid 7")));
        assert_eq!(proofs(&shares), [None]);

        let gone = made(&mut shares, &withdraw(0, Survivors::Stop));
        assert_eq!(gone, FolderOutcome::Withdrawn(0));
        assert_eq!(proofs(&shares), [Some(Proof::Gone)]);
        assert!(shares.brief(None).brief.contains("No longer shared"));
        for at in [0, 9] {
            let again = made(&mut shares, &withdraw(at, Survivors::Stop));
            assert!(matches!(again, FolderOutcome::Refused(_)), "{again:?}");
        }
        assert_eq!(made(&mut shares, &share(&one)), FolderOutcome::Shared(1));
        assert_eq!(proofs(&shares), [Some(Proof::Gone), None]);
    }

    #[test]
    fn a_vacated_folder_is_not_shared_again_with_that_machine() {
        let vacate = |_: &FolderName, _| Ok(WithdrawalProof::Vacated);
        let (dir, [one, two], mut shares) = in_a_machine("folders-vacated", |_| Ok(()), vacate);
        assert_eq!(
            made(&mut shares, &withdraw(0, Survivors::Spare)),
            FolderOutcome::Withdrawn(0)
        );
        assert_eq!(proofs(&shares), [Some(Proof::Vacated)]);
        for folder in [&one, &real(dir.path())] {
            let refused = made(&mut shares, &share(folder));
            assert!(
                matches!(&refused, FolderOutcome::Refused(why) if why.contains("only in a new")),
                "{refused:?}"
            );
        }
        assert_eq!(made(&mut shares, &share(&two)), FolderOutcome::Shared(1));
    }

    #[test]
    fn a_change_that_the_machine_cannot_confirm_ends_it_and_says_if_it_was_seen_to_stop() {
        let mount = |_: &FolderName| {
            Err(MountError::Ended {
                why: "no answer".into(),
                stop: StopEvidence::Confirmed,
            })
        };
        let unmount = |_: &FolderName, _| {
            Err(UnmountError::Ended {
                why: "no answer".into(),
                stop: StopEvidence::Unconfirmed {
                    why: "no reply".into(),
                },
            })
        };
        let (_dir, [_, two], mut shares) = in_a_machine("folders-ended", mount, unmount);
        let ended = |unseen: Option<&str>, adding| FolderOutcome::Ended {
            why: "no answer".into(),
            unseen: unseen.map(str::to_owned),
            adding,
        };
        assert_eq!(
            made(&mut shares, &share(&two)),
            ended(None, Some(shown(&two)))
        );
        assert_eq!(
            made(&mut shares, &withdraw(0, Survivors::Stop)),
            ended(Some("no reply"), None)
        );
        assert_eq!(proofs(&shares), [None], "nothing was proved of it");
    }

    #[test]
    fn an_uncertified_retirement_is_an_ended_change() {
        let teardown_failures = vec!["worker survived".into()];
        let outcome = RebindOutcome::Ended { teardown_failures };
        let ended = rebound(outcome, GrantStack::default());
        assert!(matches!(
            ended,
            Err(ShareFailure::Ended {
                stop: StopEvidence::Unconfirmed { ref why },
                ..
            }) if why == "worker survived"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_put_where_the_chosen_folder_was_is_not_shared() {
        let remove = |_: &FolderName, _| Ok(WithdrawalProof::Removed);
        let (_dir, [one, private], mut shares) = in_a_machine("folders-link", |_| Ok(()), remove);
        let sub = one.join("sub");
        std::fs::create_dir(&sub).expect("fixture folder");
        let asked = [withdraw(0, Survivors::Spare), share(&sub)];
        std::fs::remove_dir(&sub).expect("the agent removes it");
        std::os::unix::fs::symlink(&private, &sub).expect("and links elsewhere");
        let [gone, refused] = asked.map(|change| made(&mut shares, &change));
        assert_eq!(gone, FolderOutcome::Withdrawn(0));
        assert!(
            matches!(&refused, FolderOutcome::Refused(why) if why.contains("now leads to")),
            "{refused:?}"
        );
        assert_eq!(proofs(&shares), [Some(Proof::Gone)]);
        // Nor is it when a conversation starts again with its folders.
        let recorded = [(sub.as_path(), false)];
        let opened =
            crate::vm::opening_folders(recorded, |path| EXARCH_PRODUCT.admit_chosen(path, false));
        assert!(opened.is_err_and(|why| why.contains("now leads to")));
    }
}
