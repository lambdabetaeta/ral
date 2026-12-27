//! Where an exarchate's shells are, and the folders that it shares with them.

mod brief;

use crate::app::Scratch;
use crate::host::{Ground, Rebind, RebindOutcome};
use crate::house::{House, Workspace};
use crate::policy::Profile;
use crate::prompt::{self, EditScheme};
use crate::provider::state::{self, State};
use crate::record::{Brief, FolderChange, FolderOutcome, Proof, SharedFolder, Survivors};
pub use crate::vm::Folder;
use crate::vm::{Mounts, Shared, Tenure, shared_of};
use ral_core::authority::policy::{Baseline, GrantStack};
use ral_core::path::{CwdPath, FarPath, shown, whereabouts};
use std::path::Path;
use std::sync::Arc;
use vm_manager::{FolderName, MountError, StopEvidence, UnmountError, Withdrawn};

impl House {
    /// Whether this computer can run its machine, which takes no time to tell.
    ///
    /// # Errors
    /// Why it cannot, worded for the person choosing where to run.
    pub fn machine(&self) -> Result<(), String> {
        crate::vm::available(self.app, self.rootfs)
    }

    /// What was last chosen where an app's whose first folder is `first` would run.
    pub fn remembered(&self, first: Option<&Path>) -> Option<State> {
        let first = first.map(self.admit).transpose().ok()?;
        let project = self.app.existing_project(project_of(first.as_ref()));
        state::load(&project.ok()??)
    }

    /// Admit the folder at `path`, for a `machine` or else for shells here, whose sandbox keeps
    /// them from what the apps keep.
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

/// Where an app's whose first folder is `first` keeps its log and its model.
pub(crate) fn project_of(first: Option<&Folder>) -> &Path {
    first.map_or_else(|| NO_FOLDER.as_ref(), |folder| folder.root().as_path())
}

/// The folders `had` of an exarchate that is over, each under its name, for the one in its place;
/// and why any that is gone too, is elsewhere now or is no longer admitted is left out.
pub(crate) fn share_again(
    house: &House,
    had: Vec<SharedFolder>,
    profile: Profile,
    machine: bool,
) -> (Vec<Tenure>, Vec<String>) {
    let again = |had: SharedFolder| -> Result<Tenure, String> {
        let folder = house.admit_chosen(had.folder.as_ref(), machine)?;
        let name = FolderName::new(had.name)?;
        let read_only = profile.holds(had.read_only, machine);
        Ok(Tenure::new(name, folder, read_only))
    };
    let (mut tenures, mut left) = (Vec::new(), Vec::new());
    for had in had {
        match again(had) {
            Ok(tenure) => tenures.push(tenure),
            Err(why) => left.push(format!("A folder is no longer shared. {why}")),
        }
    }
    (tenures, left)
}

pub enum Place {
    Machine(Mounts),
    Here(Here),
}

pub struct Here {
    pub workspace: Workspace,
    pub scratch: Arc<Scratch>,
    /// The host's system reads, beside the stack in judging what the shells can read.
    pub baseline: Baseline,
}

impl Here {
    /// The sandbox of the shells over `shared`, where they start, and the system prompt.
    pub(crate) fn over(
        &self,
        house: &House,
        profile: Profile,
        shared: &Shared,
    ) -> Result<(GrantStack, CwdPath, String), String> {
        let folders: Vec<_> = (shared.values())
            .map(|share| (share.folder.clone(), share.read_only))
            .collect();
        let (stack, cwd) = (self.workspace)(profile, &folders, &self.scratch)?;
        let own = || {
            let edit = EditScheme::Hash;
            prompt::assemble_workspace(&[], &stack, &self.baseline, &cwd, &folders, true, edit)
        };
        let system = (house.prompt)(Some(&cwd), &own)?;
        Ok((stack, cwd, system))
    }
}

pub struct Shares {
    house: &'static House,
    profile: Profile,
    place: Place,
    /// Append-only: places here are the log's.
    tenures: Vec<Tenure>,
    changes: u32,
}

enum Unmade {
    /// Commands left running may hold the folder; nothing changed. Names them.
    Busy(String),
    /// Nothing changed.
    Refused(String),
    /// The shells ended for `why`; `stop` is what is known of their stopping.
    Ended { why: String, stop: StopEvidence },
}

impl Unmade {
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

impl Ground for Shares {
    fn brief(&self, outcome: Option<FolderOutcome>) -> Brief {
        let sharings = (self.tenures.iter()).map(|t| (self.path_of(t), t.share(), t.withdrawn));
        let restarts = matches!(self.place, Place::Here(_));
        let house = self.house;
        Brief {
            brief: brief::brief(sharings, self.changes, restarts),
            folders: self.tenures.iter().map(Tenure::recorded).collect(),
            outcome,
            profile: (house.workspace.is_some() && house.takes_base).then_some(self.profile),
        }
    }

    fn change(&mut self, change: &FolderChange, rebind: &mut Rebind<'_>) -> FolderOutcome {
        match change {
            FolderChange::Share { folder, read_only } => {
                match self.judge(folder.as_ref(), *read_only) {
                    Ok(tenure) => self.share(tenure, rebind),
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
        house: &'static House,
        profile: Profile,
        place: Place,
        tenures: Vec<Tenure>,
    ) -> Self {
        Self {
            house,
            profile,
            place,
            tenures,
            changes: 0,
        }
    }

    fn path_of(&self, tenure: &Tenure) -> String {
        match self.place {
            Place::Machine(_) => FarPath::from_static(guest_abi::layout::WORK)
                .join(tenure.name.as_str())
                .to_string(),
            Place::Here(_) => tenure.folder.root().to_string(),
        }
    }

    fn judge(&self, path: &Path, read_only: bool) -> Result<Tenure, String> {
        let live = || (self.tenures.iter()).filter(|t| t.shared());
        crate::vm::room_for(live().count() + 1)?;
        let machine = matches!(self.place, Place::Machine(_));
        let folder = self.house.admit_chosen(path, machine)?;
        folder.clear_of(live().map(|t| (&t.name, &t.folder)))?;
        // A vacated mount may still pin its folder until the machine is confirmed stopped.
        let pinned = (self.tenures.iter())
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
        Ok(Tenure::new(name, folder, read_only))
    }

    fn share(&mut self, tenure: Tenure, rebind: &mut Rebind<'_>) -> FolderOutcome {
        let label = tenure.folder.root().to_string();
        let share = tenure.share();
        let made = match &self.place {
            Place::Machine(mounts) => {
                (mounts.mount(&tenure.name, &share)).map_err(|error| match error {
                    MountError::Refused(error) => Unmade::refused(&error),
                    MountError::Ended { why, stop } => Unmade::Ended { why, stop },
                })
            }
            Place::Here(here) => {
                let mut next = shared_of(&self.tenures);
                next.insert(tenure.name.clone(), share);
                (self.rebind(here, &next, Survivors::Spare, rebind)).map(drop)
            }
        };
        match made {
            Ok(()) => {
                self.tenures.push(tenure);
                self.changes += 1;
                FolderOutcome::Shared(self.tenures.len() - 1)
            }
            Err(unmade) => {
                let busy = |by| {
                    FolderOutcome::Refused(format!(
                        "`{label}` was not shared: commands or helpers the assistant left running \
                         ({by}) must finish first."
                    ))
                };
                unmade.outcome(busy, Some(label.clone()))
            }
        }
    }

    fn withdraw(
        &mut self,
        at: usize,
        survivors: Survivors,
        rebind: &mut Rebind<'_>,
    ) -> FolderOutcome {
        let Some(current) = self.tenures.get(at) else {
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
            Place::Machine(mounts) => {
                let survivors = match survivors {
                    Survivors::Spare => vm_manager::Survivors::Spare,
                    Survivors::Stop => vm_manager::Survivors::Stop,
                };
                (mounts.unmount(&current.name, survivors))
                    .map(|proof| match proof {
                        Withdrawn::Removed => Proof::Gone,
                        Withdrawn::Vacated => Proof::Vacated,
                    })
                    .map_err(|error| match error {
                        UnmountError::Busy(by) => Unmade::Busy(by),
                        UnmountError::Refused(error) => Unmade::refused(&error),
                        UnmountError::Ended { why, stop } => Unmade::Ended { why, stop },
                    })
            }
            Place::Here(here) => {
                let mut rest = shared_of(&self.tenures);
                rest.remove(&current.name);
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
                self.tenures[at].withdrawn = Some(proof);
                self.changes += 1;
                FolderOutcome::Withdrawn(at)
            }
            Err(unmade) => unmade.outcome(|by| FolderOutcome::Busy { folder: at, by }, None),
        }
    }

    /// Reboot the root's shell over `shared`, returning the stack it now runs under.
    fn rebind(
        &self,
        here: &Here,
        shared: &Shared,
        survivors: Survivors,
        rebind: &mut Rebind<'_>,
    ) -> Result<GrantStack, Unmade> {
        let (stack, cwd, system) =
            (here.over(self.house, self.profile, shared)).map_err(Unmade::Refused)?;
        rebound(rebind(stack.clone(), cwd, system, survivors), stack)
    }
}

fn rebound(outcome: RebindOutcome, stack: GrantStack) -> Result<GrantStack, Unmade> {
    // Only the end of the host certifies a root's teardown, and it comes after this is told.
    let unconfirmed = || StopEvidence::Unconfirmed {
        why: "nothing has yet confirmed that the commands it started have stopped".into(),
    };
    match outcome {
        RebindOutcome::Rebound => Ok(stack),
        RebindOutcome::Ended { teardown_failures } => Err(Unmade::Ended {
            why: "commands from before the change could not be confirmed stopped".into(),
            stop: if teardown_failures.is_empty() {
                unconfirmed()
            } else {
                StopEvidence::Unconfirmed {
                    why: teardown_failures.join("; "),
                }
            },
        }),
        RebindOutcome::Busy { workers } => Err(Unmade::Busy(workers.join(", "))),
        RebindOutcome::Failed(why) => Err(Unmade::Refused(why)),
        RebindOutcome::LogRefused(why) => Err(Unmade::Ended {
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
    use crate::house::HOUSE;
    use crate::policy::for_workspace;

    #[test]
    fn a_folder_into_which_what_the_apps_keep_has_come_is_not_shared_again() {
        let test =
            "ground::tests::a_folder_into_which_what_the_apps_keep_has_come_is_not_shared_again";
        crate::tests::with_xdg_home(test, |home| {
            let had = SharedFolder {
                name: "home".into(),
                folder: Folder::admit(home).unwrap().root().to_string(),
                read_only: true,
                withdrawn: None,
            };
            let (tenures, left) = share_again(&HOUSE, vec![had], Profile::Reasonable, true);
            assert!(tenures.is_empty() && left[0].contains("a machine may not reach"));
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
            for_workspace(profile, &[(kept.clone(), false)], &scratch)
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
        let place = Place::Here(Here {
            workspace: |profile, folders, scratch| {
                for_workspace(profile, folders, scratch).map_err(|e| e.plain())
            },
            scratch: Arc::new(scratch),
            baseline: Baseline::default(),
        });
        let mut shares = Shares::new(&HOUSE, Profile::Dangerous, place, Vec::new());
        let asked = FolderChange::Share {
            folder: shown(&folder),
            read_only: true,
        };
        let outcome = shares.change(&asked, &mut |_, _, _, _| RebindOutcome::Rebound);
        assert!(matches!(outcome, FolderOutcome::Shared(0)), "{outcome:?}");
        assert!(!shares.brief(None).folders[0].read_only);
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
        unmount: impl FnMut(&FolderName, vm_manager::Survivors) -> Result<Withdrawn, UnmountError>
        + Send
        + 'static,
    ) -> (ral_core::own::TestDir, [std::path::PathBuf; 2], Shares) {
        let dir = workshop(tag);
        let folders = ["one", "two"].map(|name| {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).expect("fixture folder");
            real(&folder)
        });
        let place = Place::Machine(Mounts::for_test(mount, unmount));
        let shares = Shares::new(
            &HOUSE,
            Profile::Reasonable,
            place,
            vec![Tenure::for_test(&folders[0])],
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

    fn proofs(shares: &Shares) -> Vec<Option<Proof>> {
        let brief = shares.brief(None);
        brief
            .folders
            .iter()
            .map(|folder| folder.withdrawn)
            .collect()
    }

    #[test]
    fn a_folder_is_taken_back_only_on_the_machines_word() {
        let mut answers = vec![
            Ok(Withdrawn::Removed),
            Err(UnmountError::Busy("sleep (pid 7)".into())),
        ];
        let unmount = move |_: &FolderName, _| answers.pop().expect("asked twice");
        let (_dir, [one, _], mut shares) = in_a_machine("ground-word", |_| Ok(()), unmount);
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
        let vacate = |_: &FolderName, _| Ok(Withdrawn::Vacated);
        let (dir, [one, two], mut shares) = in_a_machine("ground-vacated", |_| Ok(()), vacate);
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
        let (_dir, [_, two], mut shares) = in_a_machine("ground-ended", mount, unmount);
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
            Err(Unmade::Ended {
                stop: StopEvidence::Unconfirmed { ref why },
                ..
            }) if why == "worker survived"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_put_where_the_chosen_folder_was_is_not_shared() {
        let remove = |_: &FolderName, _| Ok(Withdrawn::Removed);
        let (_dir, [one, private], mut shares) = in_a_machine("ground-link", |_| Ok(()), remove);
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
        let opened = crate::vm::opening_folders(recorded, |path| HOUSE.admit_chosen(path, false));
        assert!(opened.is_err_and(|why| why.contains("now leads to")));
    }
}
