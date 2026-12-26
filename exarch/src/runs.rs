//! The exarchates that a project's folder holds, for whoever lists them or takes one up.

use crate::failure::one_line;
use crate::provider::{Bureau, state::STATE_FILE};
use crate::record::{self, Sandbox, SharedFolder, recover};
use crate::window::socket;
use crate::{agent, app, policy};
use ral_core::own::{Entry as Stored, OwnDir};
use ral_core::path::{XdgKind, file_name, shown, spelled, walk_dir};
use ral_core::syntax::quoted_any;
use std::cmp::Reverse;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One of them, as the beginning of its log tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The name of its folder.
    pub name: String,
    /// The first message, if there has been one.
    pub words: Option<String>,
    /// When its log was last written.
    pub used: SystemTime,
    /// What an app shared before the first message; `None` of one that no app began.
    pub folders: Option<Vec<SharedFolder>>,
    /// It lives here, and listens.
    pub lives: bool,
    /// Why it cannot be resumed, as far as the first line tells.
    pub unfit: Option<String>,
}

/// A run claimed to be resumed: locked, scanned and admitted.
pub(crate) struct Resume {
    pub(crate) run: OwnDir,
    pub(crate) lock: app::RunLock,
    /// `None` of one at a place, whose scratch is there.
    pub(crate) scratch: Option<app::CheckedScratch>,
    pub(crate) tree: recover::ValidatedTree,
    pub(crate) admitted: recover::Admitted,
    pub(crate) options: recover::ResumeOptions,
}

/// Every one of `project`'s that the human may take up, the last used first; with `headless` those
/// too that had no window.
///
/// `at` is the place that the launch names. It takes no lock and writes nothing there.
///
/// # Errors
/// The project cannot be listed.
pub fn list(project: &OwnDir, headless: bool, at: Option<&str>) -> Result<Vec<Entry>, String> {
    let entry = |name: String| {
        let run = project.dir(&name).ok()?;
        let used = (run.stat(record::RECORD)?.mtime).unwrap_or(SystemTime::UNIX_EPOCH);
        let lives = lives(&name);
        let (words, folders, unfit) = match recover::head(&run) {
            Ok(head) if head.returns && !headless || head.unsaid() && !lives => return None,
            Ok(head) => {
                let declined = declined(head.resumable, head.place.as_deref(), at);
                (
                    head.words,
                    head.folders,
                    declined.map(|why| why.to_string()),
                )
            }
            Err(_) => {
                let why = "recorded by an older exarch, or damaged";
                (None, None, Some(why.into()))
            }
        };
        Some(Entry {
            name,
            words,
            used,
            folders,
            lives,
            unfit,
        })
    };
    let mut entries: Vec<_> = (app::resume_candidates(project)?.into_iter())
        .filter_map(entry)
        .collect();
    entries.sort_by_key(|entry| Reverse(entry.used));
    Ok(entries)
}

fn lives(run: &str) -> bool {
    socket::reach(app::EXARCH, run).is_ok()
}

/// Lock, scan and admit `run`, whose shells are to be at the place `at`, or here. Nothing is
/// written, and a refusal releases the lock.
pub(crate) fn claim(
    app: app::App,
    run: OwnDir,
    options: recover::ResumeOptions,
    at: Option<&str>,
) -> Result<Resume, String> {
    let (lock, mut tree) = resumable(&run, at)?.map_err(|why| why.to_string())?;
    let admitted = admit_resume(&mut tree, &options).map_err(|e| e.to_string())?;
    let scratch = (at.is_none().then(|| app::Scratch::check_resume(app, &run)))
        .transpose()
        .map_err(|e| format!("its scratch directory cannot be used: {e}"))?;
    Ok(Resume {
        run,
        lock,
        scratch,
        tree,
        admitted,
        options,
    })
}

impl Resume {
    /// The sandbox that it had, if its folder is still there, and not through a link.
    pub(crate) fn sandbox(&self) -> Result<Sandbox, String> {
        let replay = &self.tree.replay;
        let (why, flags) = match replay.sandbox() {
            Some(had) if !gone(had.cwd.as_path()) => return Ok(had.clone()),
            Some(had) => {
                let flag = |name, read: &policy::Read| {
                    format!(" --{name} {}", quoted_any(&shown(&read.path)))
                };
                let extend = had.extend.iter().map(|read| flag("extend", read));
                let restrict = had.restrict.iter().map(|read| flag("restrict", read));
                let files: String = extend.chain(restrict).collect();
                let why = format!(
                    "its folder {} is gone, or is reached through a link now",
                    shown(&had.cwd)
                );
                (why, format!("{}{files}", had.base))
            }
            None => (
                "its log does not say what sandbox it had, which is `reasonable` if you gave it \
                 no --base"
                    .into(),
                "reasonable".into(),
            ),
        };
        let at = (replay.place()).map_or_default(|place| format!(" --at {}", quoted_any(place)));
        Err(format!(
            "{why}. To go on with it, type in the folder where it is to work: \
             exarch{at} --resume {} --base {flags}",
            quoted_any(&self.run.to_string())
        ))
    }

    /// Whether each open human root's recorded selection has an account with a credential.
    pub(crate) fn runnable(&self, bureau: &Bureau) -> Result<(), String> {
        let replay = &self.tree.replay;
        (replay.forest().iter())
            .filter(|(_, node)| node.is_open() && node.lineage.parent().is_none())
            .try_for_each(|(id, _)| {
                let saved = replay.control(id).model().selected();
                bureau.account_for(saved).map(drop)
            })
    }
}

/// The run that `--resume` means: `target`, or the last used that is fit for the place `at`, or for
/// here. One that is held or damaged is not passed over for an older one, but refused when it is
/// opened. Without a target, an interactive launch passes over headless runs and apps'.
pub(crate) fn chosen(
    cwd: &Path,
    target: Option<&Path>,
    headless: bool,
    at: Option<&str>,
) -> Result<(app::App, OwnDir), String> {
    if let Some(target) = target {
        let managed = app::ManagedRun::named(target)?;
        return Ok((managed.app, managed.run));
    }
    let project = app::EXARCH
        .existing_project(cwd)?
        .ok_or("--resume found no state directory for this project")?;
    for entry in list(&project, headless, at)? {
        if !headless && entry.folders.is_some() {
            continue;
        }
        // It may have gone since.
        let Ok(run) = project.dir(&entry.name) else {
            continue;
        };
        let unfit = if entry.lives {
            entry.unfit.is_some() || entry.words.is_none()
        } else {
            drop(app::RunLock::soon(&run));
            matches!(resumable(&run, at), Ok(Err(why)) if !matches!(why, RunDeclined::Held))
        };
        if !unfit {
            return Ok((app::EXARCH, run));
        }
    }
    let there = at.map_or_else(String::new, |place| format!(" at the place '{place}'"));
    Err(format!(
        "--resume found no published, resumable run with an open root{there} under {project}"
    ))
}

/// Claim the run that `--resume` means.
pub(crate) fn select(
    cwd: &Path,
    target: Option<&Path>,
    options: recover::ResumeOptions,
    at: Option<&str>,
) -> Result<Resume, String> {
    let (app, run) = chosen(cwd, target, options.headless, at)?;
    let shown = run.to_string();
    drop(app::RunLock::soon(&run));
    claim(app, run, options, at).map_err(|why| format!("cannot resume {shown}: {why}"))
}

/// Admit `tree` for a resume: every open root must be reopenable.
pub(crate) fn admit_resume(
    tree: &mut recover::ValidatedTree,
    options: &recover::ResumeOptions,
) -> io::Result<recover::Admitted> {
    recover::admit(tree, options, |id, replay| {
        agent::recover::reopenable(id, replay, options).map(drop)
    })
}

#[derive(Debug)]
pub(crate) enum RunDeclined {
    Unpublished,
    /// Nothing was said in it.
    Unbegun,
    Held,
    NonResumable,
    /// Its shells were at the place given, or here.
    Elsewhere(Option<String>),
    NoOpenRoot,
}

impl std::fmt::Display for RunDeclined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Elsewhere(None) => {
                "its shells were on this machine, not at a place: resume it without --at"
            }
            Self::Elsewhere(Some(place)) => {
                return write!(
                    f,
                    "its shells were at the place '{place}': resume it with --at '{place}'"
                );
            }
            Self::Unpublished => "it has no log yet",
            Self::Unbegun => "nothing was ever said to it",
            Self::Held => {
                "another exarch holds its lock: if `exarch list` names it, `exarch attach` opens it"
            }
            Self::NonResumable => {
                "it ran in a virtual machine or without tools, so it cannot be resumed"
            }
            Self::NoOpenRoot => "every agent in it was closed",
        })
    }
}

/// Why one that was founded so, at the place `place` or here, is not to be resumed at `at`.
fn declined(resumable: bool, place: Option<&str>, at: Option<&str>) -> Option<RunDeclined> {
    if !resumable {
        Some(RunDeclined::NonResumable)
    } else if place != at {
        Some(RunDeclined::Elsewhere(place.map(str::to_owned)))
    } else {
        None
    }
}

/// Whether no folder is at `folder`, or a link now leads to it. One that may not be looked at may
/// be there.
fn gone(folder: &Path) -> bool {
    spelled(folder).is_ok_and(|at| match walk_dir(&at) {
        // Unix names a process's folder without links; Windows as it was typed.
        Ok(dir) => cfg!(unix) && !dir.trace().passed().is_empty(),
        Err(why) => why.kind() != io::ErrorKind::PermissionDenied,
    })
}

pub(crate) type ScanSelection = Result<(app::RunLock, recover::ValidatedTree), RunDeclined>;

fn resumable(run: &OwnDir, at: Option<&str>) -> Result<ScanSelection, String> {
    // Before the lock, which one that is not wanted may hold for long.
    if let Ok(head) = recover::head(run)
        && let Some(why) = declined(head.resumable, head.place.as_deref(), at)
    {
        return Ok(Err(why));
    }
    Ok(locked_scan(run)?.and_then(|scanned| {
        let replay = &scanned.1.replay;
        if !replay.forest().answers() {
            Err(RunDeclined::NoOpenRoot)
        } else if recover::unsaid(run) {
            Err(RunDeclined::Unbegun)
        } else {
            Ok(scanned)
        }
    }))
}

pub(crate) fn locked_scan(run: &OwnDir) -> Result<ScanSelection, String> {
    // First, so that no scan takes the lock from a run being founded.
    if run.try_stat(record::RECORD)?.is_none() {
        return Ok(Err(RunDeclined::Unpublished));
    }
    let lock = match app::RunLock::try_existing(run) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            return Ok(Err(RunDeclined::Held));
        }
        Err(error) => return Err(format!("could not lock {run}: {error}")),
    };
    let file = run.open_update(record::RECORD).map_err(|e| e.to_string())?;
    let tree = recover::scan(file, run)
        .map_err(|e| format!("could not validate {run}/{}: {e}", record::RECORD))?;
    Ok(Ok((lock, tree)))
}

/// What every launch leaves in its run's folder beside the log.
const BEFORE_LOG: [&str; 5] = [
    app::RUN_LOCK,
    app::BINDING,
    app::ENGINE_LOG,
    app::STDERR_LOG,
    app::STDOUT_LOG,
];

/// Remove the folder `run` of `project` if nothing was said in it, and tell what was written there
/// instead; whether nothing was.
fn clear_unbegun(project: &OwnDir, run: &str) -> bool {
    let Ok(folder) = project.dir(run) else {
        return false;
    };
    let known =
        |entry: &Stored| entry.name == record::RECORD || BEFORE_LOG.contains(&entry.name.as_str());
    let unsaid = || {
        (folder.list()).is_ok_and(|left| left.iter().all(known))
            && (matches!(folder.try_stat(record::RECORD), Ok(None)) || recover::unsaid(&folder))
    };
    // Asked first, so that no run with words is locked; and again under the lock.
    if !unsaid() {
        return false;
    }
    // On Windows a folder that was held is left without its lock.
    let Ok(lock) = app::RunLock::try_acquire(&folder) else {
        return false;
    };
    if !unsaid() {
        return false;
    }
    for name in [app::ENGINE_LOG, app::STDERR_LOG] {
        let said = folder.read(name).unwrap_or_default();
        for line in String::from_utf8_lossy(&said).lines() {
            ral_core::errln!("{}", one_line(line));
        }
    }
    let _ = folder.remove(record::RECORD);
    // Windows removes no file that is held.
    drop(lock);
    for name in BEFORE_LOG {
        let _ = folder.remove(name);
    }
    // Windows removes no folder that is held.
    drop(folder);
    let _ = project.remove_empty(run);
    true
}

/// Clear the folders of `app`'s launches in `cwd` that were killed before anything was said.
pub fn sweep_unbegun(app: app::App, cwd: &Path) {
    // A folder this young may not have its lock yet.
    const YOUNG: u64 = 60;
    let Ok(Some(project)) = app.existing_project(cwd) else {
        return;
    };
    let now = app::now_secs();
    for name in app::resume_candidates(&project).into_iter().flatten() {
        let old = app::parse_run_name(&name).is_some_and(|(made, ..)| made + YOUNG < now);
        if old && clear_unbegun(&project, &name) {
            socket::forget(app, &name);
        }
    }
}

/// The folder of a new run, which goes again if nothing is said in it.
pub(crate) struct Unbegun {
    cwd: PathBuf,
    run: String,
}

impl Unbegun {
    /// The folder `run` of the project at `cwd`.
    pub(crate) fn of(cwd: &Path, run: &OwnDir) -> Option<Self> {
        let run = file_name(run.path()).map(shown)?;
        let cwd = cwd.to_owned();
        Some(Self { cwd, run })
    }
}

impl Drop for Unbegun {
    fn drop(&mut self) {
        let Ok(Some(project)) = app::EXARCH.existing_project(&self.cwd) else {
            return;
        };
        // One that was never founded has not chosen the model that is saved.
        let founded = (project.dir(&self.run))
            .is_ok_and(|run| matches!(run.try_stat(record::RECORD), Ok(Some(_))));
        let cleared = clear_unbegun(&project, &self.run);
        if cleared && founded && app::resume_candidates(&project).is_ok_and(|runs| runs.is_empty())
        {
            let _ = project.remove(STATE_FILE);
        }
        drop(project);
        if cleared && let Ok(Some(state)) = OwnDir::xdg_existing(app::EXARCH.name(), XdgKind::State)
        {
            let _ = state.remove_empty(&app::project_slug(&self.cwd));
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
