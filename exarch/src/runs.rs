//! The exarchates that a project's folder holds, for whoever lists them or takes one up.

use crate::provider::Bureau;
use crate::record::{self, AgentId, SharedFolder, recover};
use crate::{agent, app};
use ral_core::own::OwnDir;
use std::cmp::Reverse;
use std::io;
use std::path::Path;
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

/// Every one of `project`'s that the human may take up, the last used first, `at` being the
/// place that the launch names. It takes no lock and writes nothing there.
///
/// # Errors
/// The project cannot be listed.
pub fn list(project: &OwnDir, at: Option<&str>) -> Result<Vec<Entry>, String> {
    let entry = |name: String| {
        let run = project.dir(&name).ok()?;
        let used = run.stat(record::RECORD)?.mtime;
        let lives = lives(&name);
        let (words, folders, unfit) = match recover::head(&run) {
            Ok(head) if head.returns || (head.words.is_none() && !lives) => return None,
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
            used: used.unwrap_or(SystemTime::UNIX_EPOCH),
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

#[cfg(unix)]
fn lives(run: &str) -> bool {
    crate::window::socket::reach(run).is_ok()
}

#[cfg(not(unix))]
fn lives(_: &str) -> bool {
    false
}

/// Lock, scan and admit `run`, whose shells are to be at the place `at`, or here. Nothing is
/// written, and a refusal releases the lock.
pub(crate) fn claim(
    app: app::App,
    run: OwnDir,
    options: recover::ResumeOptions,
    at: Option<&str>,
) -> Result<Resume, String> {
    let scanned = resumable(&run, at)?.map_err(|why| why.to_string())?;
    admit(app, run, scanned, options, at)
}

fn admit(
    app: app::App,
    run: OwnDir,
    (lock, mut tree): (app::RunLock, recover::ValidatedTree),
    options: recover::ResumeOptions,
    at: Option<&str>,
) -> Result<Resume, String> {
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

/// The run to resume whose shells were at the place `at`, or here. Without a target, an
/// interactive launch passes over headless runs and apps'.
pub(crate) fn select(
    cwd: &Path,
    target: Option<&Path>,
    options: recover::ResumeOptions,
    at: Option<&str>,
) -> Result<Resume, String> {
    if let Some(target) = target {
        let managed = app::ManagedRun::named(target)?;
        let shown = managed.run.to_string();
        return claim(managed.app, managed.run, options, at)
            .map_err(|why| format!("cannot resume {shown}: {why}"));
    }
    let project = app::EXARCH
        .existing_project(cwd)?
        .ok_or("--resume found no state directory for this project")?;
    for name in app::resume_candidates(&project)? {
        let run = match project.dir(&name) {
            Ok(run) => run,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        // An unreadable head is left to the scan, which says what is wrong.
        if !options.headless
            && recover::head(&run).is_ok_and(|head| head.returns || head.folders.is_some())
        {
            continue;
        }
        if let Ok(scanned) = resumable(&run, at)? {
            let shown = run.to_string();
            return admit(app::EXARCH, run, scanned, options, at)
                .map_err(|why| format!("cannot resume {shown}: {why}"));
        }
    }
    let there = at.map_or_else(String::new, |place| format!(" at the place '{place}'"));
    Err(format!(
        "--resume found no published, unlocked, resumable run with an open root{there} under {project}"
    ))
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
            Self::Held => "another exarch holds its lock",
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

pub(crate) type ScanSelection = Result<(app::RunLock, recover::ValidatedTree), RunDeclined>;

fn resumable(run: &OwnDir, at: Option<&str>) -> Result<ScanSelection, String> {
    let scanned = match locked_scan(run)? {
        Ok(scanned) => scanned,
        Err(why) => return Ok(Err(why)),
    };
    let replay = &scanned.1.replay;
    let founder = (replay.forest().get(AgentId::new(0))).map(|node| node.lineage);
    let founded = matches!(founder, Some(record::Lineage::Found { resumable: true }));
    if let Some(why) = declined(founded, replay.place(), at) {
        return Ok(Err(why));
    }
    if !replay
        .forest()
        .iter()
        .any(|(_, node)| node.is_open() && node.lineage.parent().is_none())
    {
        return Ok(Err(RunDeclined::NoOpenRoot));
    }
    Ok(Ok(scanned))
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

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
