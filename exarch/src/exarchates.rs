//! The exarchates that a project's folder holds, for whoever lists them or takes one up.

use crate::failure::one_line;
use crate::policy::Profile;
use crate::product::{Product, Shells};
use crate::provider::{ProviderSource, state::STATE_FILE};
use crate::record::{self, RecordedFolder, Sandbox, ShellLocation, recover};
use crate::site::{Silent, site};
use crate::window::socket;
use crate::{agent, app, policy};
use ral_core::own::{Entry as Stored, OwnDir, download};
use ral_core::path::{CwdPath, Kind, XdgKind, file_name, shown, spelled, walk_dir};
use ral_core::syntax::quoted_any;
use std::cmp::Reverse;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// One of them, as the beginning of its log tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The name of its folder.
    pub name: String,
    /// Its folder, spelled as `Window::dir` spells it.
    pub dir: String,
    /// Its shells are in a virtual machine.
    pub machine: bool,
    /// The profile that an app shared under.
    pub profile: Option<Profile>,
    /// The first message, if there has been one.
    pub words: Option<String>,
    /// When its log was last written, or it was made if that is not known.
    pub used: SystemTime,
    /// Folders an app shared before the first message; `None` for exarchates not started by an app.
    pub folders: Option<Vec<RecordedFolder>>,
    /// It lives here, and listens.
    pub lives: bool,
    /// Why it cannot be resumed, as far as the first line tells.
    pub unfit: Option<String>,
}

/// An exarchate claimed to be resumed: locked, scanned and admitted.
pub(crate) struct Resume {
    pub(crate) dir: OwnDir,
    pub(crate) lock: app::ExarchateLock,
    /// `None` of one at a place or in a machine, whose scratch is there.
    pub(crate) scratch: Option<app::CheckedScratch>,
    pub(crate) tree: recover::ValidatedTree,
    pub(crate) admitted: recover::ResumeEvidence,
    pub(crate) options: recover::ResumeOptions,
}

/// `app`'s exarchates in `project` that the human may take up, the last used first; with `headless`
/// those too that had no window.
///
/// `launched` is the location of the launch, and `None` finds no location unfit. It takes no lock
/// and writes nothing there.
///
/// # Errors
/// The project cannot be listed.
pub(crate) fn list(
    app: app::App,
    project: &OwnDir,
    headless: bool,
    launched: Option<&ShellLocation>,
) -> Result<Vec<Summary>, String> {
    let entry = |name: String| {
        let log = (project.dir(&name)).and_then(|dir| Ok((dir.try_stat(record::RECORD)?, dir)));
        let (used, head) = match log {
            Ok((Some(stat), dir)) => (stat.mtime, recover::launch_header(&dir)),
            Ok((None, _)) => return None,
            Err(why) if why.kind() == io::ErrorKind::NotFound => return None,
            Err(why) => (None, Err(why.into())),
        };
        let made = || Duration::from_secs(app::parse_dir_name(&name).map_or(0, |(made, ..)| made));
        let mut entry = Summary {
            dir: shown(project.path().join(&name)),
            lives: socket::reach(app, &name).is_ok(),
            machine: false,
            profile: None,
            words: None,
            used: used.unwrap_or_else(|| SystemTime::UNIX_EPOCH + made()),
            folders: None,
            unfit: None,
            name,
        };
        match head {
            Ok(head) if head.returns && !headless || head.unsaid() && !entry.lives => return None,
            Ok(head) => {
                let declined = launched.and_then(|launched| declined(&head.location, launched));
                entry.unfit = declined.map(|why| why.to_string());
                entry.machine = head.location == ShellLocation::Machine;
                (entry.profile, entry.words, entry.folders) =
                    (head.profile, head.words, head.folders);
            }
            Err(why) => {
                entry.unfit = Some(match why.kind() {
                    // The latter where the first line was torn before its newline.
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => {
                        "made by another version, or damaged".into()
                    }
                    _ => format!("it cannot be read: {why}"),
                });
            }
        }
        Some(entry)
    };
    let names = app::resume_candidates(project)?.into_iter();
    let mut entries: Vec<_> = names.filter_map(entry).collect();
    entries.sort_by_key(|entry| Reverse(entry.used));
    Ok(entries)
}

/// [`list`] of all the projects of the app `product`: in exarch's state, which the terminal shares,
/// only those that an app began. One that worked where the product does not is unfit.
///
/// # Errors
/// The state folder cannot be opened or listed; a project that cannot be is told and passed over.
pub fn of_app(product: &Product) -> Result<Vec<Summary>, String> {
    let app = product.app;
    let Some(state) = OwnDir::xdg_existing(app.name(), XdgKind::State)? else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    let projects = state.list()?.into_iter();
    for Stored { name, .. } in projects.filter(|entry| entry.stat.kind == Kind::Dir) {
        match state.dir(&name) {
            // It has gone since.
            Err(why) if why.kind() == io::ErrorKind::NotFound => {}
            project => match (project.map_err(String::from))
                .and_then(|project| list(app, &project, false, None))
            {
                Ok(listed) => entries.extend(listed),
                Err(why) => ral_core::errln!("exarch: passed over: {}", one_line(&why)),
            },
        }
    }
    entries.sort_by_key(|entry| Reverse(entry.used));
    entries.retain(|entry| app != app::EXARCH || entry.folders.is_some());
    if matches!(product.shells, Shells::MachineOnly) {
        for entry in entries.iter_mut().filter(|entry| !entry.machine) {
            entry.unfit.get_or_insert_with(|| {
                format!(
                    "it worked on this computer, outside the virtual machine, so {} can no \
                     longer open it",
                    product.name
                )
            });
        }
    }
    Ok(entries)
}

/// Remove for good the exarchate of the folder `dir`, and what it left in its scratch.
///
/// # Errors
/// It lives, `dir` is no exarchate's folder, or something cannot be removed: of what is left in
/// scratch, once all else is gone.
pub fn remove(dir: &str) -> Result<(), String> {
    let found = app::ExarchateDir::named(dir.as_ref())?;
    let name = crate::name_of(&found.dir);
    let gone = || {
        let lock = app::ExarchateLock::by(&found.dir, app::ExarchateLock::deadline())?;
        let swept = app::sweep_dead(found.app)?;
        // What it was given goes first (up to 1 GB): while any of it is left, it is still listed.
        found.dir.remove(app::FILES)?;
        // Then this, since without it the folder is no exarchate's.
        found.dir.remove(record::RECORD)?;
        // Windows removes no file or folder that is held.
        drop((lock, found.dir));
        found.project.remove(&name)?;
        Ok(swept)
    };
    let swept = gone().map_err(|why: io::Error| {
        format!("It could not be removed: {why}. One that is open is to be closed first.")
    })?;
    socket::forget(found.app, &name);
    swept.map_err(|why| format!("It is removed, but {why}"))
}

/// Save the file `name`, which the exarchate of the folder `dir` gave, into `downloads`: the name
/// that it has there.
///
/// # Errors
/// It cannot be read or saved: a sentence for the user.
pub fn save(dir: &str, name: &str, downloads: &Path) -> Result<String, String> {
    let bytes = app::ExarchateDir::named(dir.as_ref())
        .and_then(|found| Ok(found.dir.dir(app::FILES)?.read(name)?))
        .map_err(|why| format!("The file could not be read from this conversation: {why}"))?;
    site!(Silent::Download, download(downloads, name, &bytes)).map_err(|why| {
        let denied = why.kind() == io::ErrorKind::PermissionDenied;
        let allow = if denied && cfg!(target_os = "macos") {
            ". You can allow it in System Settings, Privacy & Security, Files and Folders."
        } else {
            ""
        };
        format!("The file could not be saved in Downloads: {why}{allow}")
    })
}

/// Lock, scan and admit `dir` for a launch of the location `launched`. Nothing is written, and a
/// refusal releases the lock.
pub(crate) fn claim(
    app: app::App,
    dir: OwnDir,
    options: recover::ResumeOptions,
    launched: &ShellLocation,
    deadline: Instant,
) -> Result<Resume, String> {
    let (lock, mut tree) = resumable(&dir, launched, deadline)?.map_err(|why| why.to_string())?;
    let admitted = admit_resume(&mut tree, &options).map_err(|e| e.to_string())?;
    let scratch = matches!(launched, ShellLocation::Here | ShellLocation::Chat)
        .then(|| app::Scratch::check_resume(app, &dir))
        .transpose()
        .map_err(|e| format!("its scratch directory cannot be used: {e}"))?;
    Ok(Resume {
        dir,
        lock,
        scratch,
        tree,
        admitted,
        options,
    })
}

impl Resume {
    /// The profile that an app's had, to be its `--base` again. `None` for an app that takes no
    /// `--base`, and for exarch, which restores the whole [`sandbox`](Self::sandbox).
    ///
    /// # Errors
    /// Its log records none, and none is guessed.
    pub(crate) fn base(&self, product: &Product) -> Result<Option<String>, String> {
        if !product.shells.is_app() || !product.takes_base {
            return Ok(None);
        }
        let profile = self.tree.replay.profile().ok_or_else(|| {
            format!(
                "{} cannot be reopened: its log does not record the permissions it worked under. \
                 Begin a new one, or name them with --base.",
                self.dir
            )
        })?;
        Ok(Some(profile.to_string()))
    }

    /// The sandbox that it had, if its folder is still there, and not through a link.
    pub(crate) fn sandbox(&self) -> Result<Sandbox, String> {
        let replay = &self.tree.replay;
        let (why, flags) = match replay.sandbox() {
            Some(had) if !gone(had.cwd.as_path()) => return Ok(had.clone()),
            Some(had) => {
                let flag = |name, read: &policy::CapabilityFile| {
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
        Err(format!(
            "{why}. To go on with it, type in the folder where it is to work: \
             exarch{} --resume {} --base {flags}",
            replay.location().flag(),
            quoted_any(&self.dir.to_string())
        ))
    }

    /// Whether each open human root's recorded selection has an account with a credential.
    pub(crate) fn runnable(&self, provider_source: &ProviderSource) -> Result<(), String> {
        let replay = &self.tree.replay;
        replay.forest().open_roots().try_for_each(|id| {
            let saved = replay.control(id).model().selected();
            provider_source.account_for(saved).map(drop)
        })
    }
}

/// The exarchate that `--resume` means: `target`, or the last used that its header does not rule
/// out. It takes no lock, so one that is held or damaged is chosen, and refused when it is opened.
/// Without a target, an interactive launch passes over headless runs and apps'.
pub(crate) fn chosen(
    cwd: &Path,
    target: Option<&Path>,
    headless: bool,
    launched: &ShellLocation,
) -> Result<(app::App, OwnDir), String> {
    if let Some(target) = target {
        let managed = app::ExarchateDir::named(target)?;
        return Ok((managed.app, managed.dir));
    }
    let project = app::EXARCH
        .existing_project(cwd)?
        .ok_or("--resume found no state directory for this project")?;
    for entry in list(app::EXARCH, &project, headless, Some(launched))? {
        if !headless && entry.folders.is_some() {
            continue;
        }
        let dir = match project.dir(&entry.name) {
            // It has gone since.
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            dir => dir?,
        };
        let passed = match recover::launch_header(&dir) {
            Ok(head) => head.unsaid() || declined(&head.location, launched).is_some(),
            // It has gone since.
            Err(why) => why.kind() == io::ErrorKind::NotFound,
        };
        if !passed {
            return Ok((app::EXARCH, dir));
        }
    }
    Err(format!(
        "exarch{} --resume found no exarchate under {project} that it can resume",
        launched.flag()
    ))
}

/// Where the shells of a launch from `here` are to work: where the exarchate that it resumes had
/// them, if its log says and the folder is there. What else is wrong with it, the resume says.
pub(crate) fn works_in(dir: Option<&OwnDir>, here: &CwdPath) -> CwdPath {
    dir.and_then(recover::worked_in)
        .filter(|had| !gone(had.as_path()))
        .unwrap_or_else(|| here.clone())
}

/// Claim the exarchate that `--resume` means.
pub(crate) fn select(
    cwd: &Path,
    target: Option<&Path>,
    options: recover::ResumeOptions,
    launched: &ShellLocation,
    deadline: Instant,
) -> Result<Resume, String> {
    let (app, dir) = chosen(cwd, target, options.headless, launched)?;
    let shown = dir.to_string();
    claim(app, dir, options, launched, deadline).map_err(|why| cannot_resume(&shown, &why))
}

fn cannot_resume(dir: &str, why: &dyn std::fmt::Display) -> String {
    format!("cannot resume {dir}: {why}")
}

/// Wait here for `dir`'s lock, on behalf of a process about to be started to take it: that one
/// would wait anew.
pub(crate) fn released(dir: &OwnDir, deadline: Instant) -> Result<(), String> {
    match app::ExarchateLock::by(dir, deadline) {
        Err(why) if why.kind() == io::ErrorKind::WouldBlock => {
            Err(cannot_resume(&dir.to_string(), &Unfit::Held))
        }
        // What else is wrong, the one that takes it says.
        _ => Ok(()),
    }
}

/// Admit `tree` for a resume: every open root must be reopenable.
pub(crate) fn admit_resume(
    tree: &mut recover::ValidatedTree,
    options: &recover::ResumeOptions,
) -> io::Result<recover::ResumeEvidence> {
    recover::admit(tree, options, agent::recover::reopenable)
}

#[derive(Debug)]
pub(crate) enum Unfit {
    Unpublished,
    /// Nothing was said in it, or only a last line that is damaged.
    Unbegun,
    Held,
    /// The launch is for another location than this, its own.
    Elsewhere(ShellLocation),
}

impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Elsewhere(location) => {
                let (worked, with) = match location {
                    ShellLocation::Here => (
                        "its shells were on this machine",
                        "out --at, --vm or --chat",
                    ),
                    ShellLocation::At(_) => ("its shells were at a place", &*location.flag()),
                    ShellLocation::Machine => ("its shells were in a virtual machine", " --vm"),
                    ShellLocation::Chat => ("it is a chat, without shells", " --chat"),
                };
                return write!(f, "{worked}: resume it with{with}");
            }
            Self::Unpublished => "it has no log yet",
            Self::Unbegun => "nothing was ever said to it that can still be read",
            Self::Held => {
                "another exarch holds its lock: if `exarch list` names it, `exarch attach` opens it"
            }
        })
    }
}

/// Why one that worked in the location `was` is not to be resumed by a launch of `launched`.
fn declined(was: &ShellLocation, launched: &ShellLocation) -> Option<Unfit> {
    (was != launched).then(|| Unfit::Elsewhere(was.clone()))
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

pub(crate) type ScanSelection = Result<(app::ExarchateLock, recover::ValidatedTree), Unfit>;

fn resumable(
    dir: &OwnDir,
    launched: &ShellLocation,
    deadline: Instant,
) -> Result<ScanSelection, String> {
    // Before the lock, which one that is not wanted may hold for long.
    if let Ok(head) = recover::launch_header(dir)
        && let Some(why) = declined(&head.location, launched)
    {
        return Ok(Err(why));
    }
    Ok(locked_scan(dir, deadline)?.and_then(|scanned| {
        if scanned.1.replay.spoken() == 0 {
            Err(Unfit::Unbegun)
        } else {
            Ok(scanned)
        }
    }))
}

pub(crate) fn locked_scan(dir: &OwnDir, deadline: Instant) -> Result<ScanSelection, String> {
    // First, so that no scan takes the lock from an exarchate being started.
    if dir.try_stat(record::RECORD)?.is_none() {
        return Ok(Err(Unfit::Unpublished));
    }
    let lock = match app::ExarchateLock::by(dir, deadline) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            return Ok(Err(Unfit::Held));
        }
        Err(error) => return Err(format!("could not lock {dir}: {error}")),
    };
    let file = dir.open_update(record::RECORD).map_err(|e| e.to_string())?;
    let tree = recover::scan(file, dir)
        .map_err(|e| format!("could not validate {dir}/{}: {e}", record::RECORD))?;
    Ok(Ok((lock, tree)))
}

/// Files a launch creates besides the log.
const BEFORE_LOG: [&str; 5] = [
    app::LOCK,
    app::BINDING,
    app::ENGINE_LOG,
    app::STDERR_LOG,
    app::STDOUT_LOG,
];

/// Remove the folder `name` of `project` if nothing was said in it, and tell what was written there
/// instead; whether nothing was.
fn clear_unbegun(project: &OwnDir, name: &str) -> bool {
    let Ok(folder) = project.dir(name) else {
        return false;
    };
    let known = |entry: &Stored| {
        entry.name == record::RECORD
            || BEFORE_LOG.contains(&entry.name.as_str())
            || entry.is_half_made()
    };
    let unsaid = || {
        (folder.list()).is_ok_and(|left| left.iter().all(known))
            && (matches!(folder.try_stat(record::RECORD), Ok(None)) || recover::unsaid(&folder))
    };
    // Asked first, so that no exarchate with words is locked; and again under the lock.
    if !unsaid() {
        return false;
    }
    // On Windows a folder that was held is left without its lock.
    let Ok(lock) = app::ExarchateLock::try_acquire(&folder) else {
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
    // Listed under the lock: a log that comes later is another's.
    let left = folder.list().unwrap_or_default();
    // Windows removes no file that is held.
    drop(lock);
    for left in left.iter().filter(|left| known(left)) {
        let _ = folder.remove(&left.name);
    }
    // Windows removes no folder that is held.
    drop(folder);
    let _ = project.remove_empty(name);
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
        let old = app::parse_dir_name(&name).is_some_and(|(made, ..)| made + YOUNG < now);
        if old && clear_unbegun(&project, &name) {
            socket::forget(app, &name);
        }
    }
}

/// The folder of a new exarchate, which goes again if nothing is said in it.
pub(crate) struct NewDir {
    app: app::App,
    cwd: PathBuf,
    name: String,
}

impl NewDir {
    /// The folder `dir` of `app`'s project at `cwd`.
    pub(crate) fn of(app: app::App, cwd: &Path, dir: &OwnDir) -> Option<Self> {
        let name = file_name(dir.path()).map(shown)?;
        let cwd = cwd.to_owned();
        Some(Self { app, cwd, name })
    }
}

impl Drop for NewDir {
    fn drop(&mut self) {
        let Ok(Some(project)) = self.app.existing_project(&self.cwd) else {
            return;
        };
        // One that was never started has not chosen the model that is saved.
        let started = (project.dir(&self.name))
            .is_ok_and(|dir| matches!(dir.try_stat(record::RECORD), Ok(Some(_))));
        let cleared = clear_unbegun(&project, &self.name);
        if cleared && started && app::resume_candidates(&project).is_ok_and(|left| left.is_empty())
        {
            let _ = project.remove(STATE_FILE);
        }
        drop(project);
        if cleared && let Ok(Some(state)) = OwnDir::xdg_existing(self.app.name(), XdgKind::State) {
            let _ = state.remove_empty(&app::project_slug(&self.cwd));
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
