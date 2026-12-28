//! A share reaches `/work/<name>` only through the root-only stage, so no unprivileged process
//! ever sees the idle share or learns its mark.
//! The guest has one mount namespace: a non-lazy unmount certifies that nothing holds a folder.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use guest_abi::layout::WORK;
use guest_abi::mounts::{FolderName, IdleMark, Reply, Survivors, Tag};
use rustix::fs::{Mode, OFlags, mkdir, open, rmdir, statfs, syncfs};
use rustix::io::Errno;
use rustix::mount::{MountFlags, UnmountFlags, mount_move};

use crate::engine::ENGINE_CGROUP;
use crate::maintenance::{self, FROZEN_BUDGET, PULSE};
use crate::mount::{ALIAS, STAGE};

/// The folders PID 1 has mounted under `/work`.
pub(crate) type MountedFolders = BTreeSet<FolderName>;

/// A hot-added device appears some time after the host's call returns.
const ARRIVAL: Duration = Duration::from_secs(10);
const VIRTIOFS: &str = "/sys/fs/virtiofs";

/// A reply other than `Done`.
pub(crate) enum FolderError {
    /// Survivors may hold the folder; nothing changed.
    Busy(String),
    /// Nothing changed.
    Failed(String),
    /// The guest's state is unknown; PID 1 powers off after replying.
    InDoubt(String),
}

impl From<FolderError> for Reply {
    fn from(refusal: FolderError) -> Self {
        match refusal {
            FolderError::Busy(text) => Self::Busy(text),
            FolderError::Failed(text) => Self::Failed(text),
            FolderError::InDoubt(text) => Self::InDoubt(text),
        }
    }
}

/// With `idle` (VZ), a staged share that shows the mark is the idle share: the host's change did
/// not take.
pub(crate) fn mount(
    shared: &mut MountedFolders,
    tag: &Tag,
    name: &FolderName,
    read_only: bool,
    idle: Option<&IdleMark>,
) -> Result<(), FolderError> {
    let taken = exists(&alias(name)).map_err(|err| {
        FolderError::Failed(format!(
            "could not inspect `{}`: {err}",
            view(name).display()
        ))
    })?;
    if shared.contains(name) || taken {
        return Err(FolderError::Failed(format!(
            "a folder named \u{201c}{}\u{201d} is already shared at `{}`",
            name.as_str(),
            view(name).display()
        )));
    }
    arrive(tag).map_err(FolderError::Failed)?;
    stage(tag, read_only).map_err(FolderError::Failed)?;
    if let Some(mark) = idle
        && let Err(why) = applied(tag, name, mark)
    {
        unstage()?;
        return Err(FolderError::Failed(why));
    }
    place(name)?;
    shared.insert(name.clone());
    siblings(shared, Some(name))
}

/// The staged share must not show the mark.
fn applied(tag: &Tag, name: &FolderName, mark: &IdleMark) -> Result<(), String> {
    match shows(mark) {
        Ok(false) => Ok(()),
        Ok(true) => Err(format!(
            "the hypervisor did not apply the share: tag `{}` still serves the idle share, not \
             the folder \u{201c}{}\u{201d}",
            tag.as_str(),
            name.as_str()
        )),
        Err(err) => Err(format!(
            "could not tell whether tag `{}` serves the folder \u{201c}{}\u{201d} or the idle share: {err}",
            tag.as_str(),
            name.as_str()
        )),
    }
}

/// After a withdrawal (VZ): a fresh mount of `tag` must show the mark.
pub(crate) fn vacated(
    shared: &MountedFolders,
    tag: &Tag,
    idle: &IdleMark,
) -> Result<(), FolderError> {
    stage(tag, true).map_err(|why| {
        FolderError::InDoubt(format!(
            "{why}, so the guest cannot confirm that the host withdrew it"
        ))
    })?;
    let shown = shows(idle);
    unstage()?;
    match shown {
        Ok(true) => siblings(shared, None),
        Ok(false) => Err(FolderError::InDoubt(format!(
            "the host withdrew the share `{}`, yet a fresh mount of it still serves a folder \
             rather than the idle share",
            tag.as_str()
        ))),
        Err(err) => Err(FolderError::InDoubt(format!(
            "could not tell whether the share `{}` serves the idle share after its withdrawal: \
             {err}",
            tag.as_str()
        ))),
    }
}

/// `freeze` runs under the table lock and is `None` once the machine is stopping; `thaw` resumes
/// admission only once the engines have thawed.
pub(crate) fn unmount(
    shared: &mut MountedFolders,
    name: &FolderName,
    survivors: Survivors,
    freeze: impl FnOnce() -> Option<io::Result<()>>,
    thaw: impl FnOnce() -> Result<(), String>,
) -> Result<(), FolderError> {
    if !shared.contains(name) {
        return Err(FolderError::Failed(format!(
            "no folder named \u{201c}{}\u{201d} is shared, so there is nothing to withdraw",
            name.as_str()
        )));
    }
    let view = view(name);
    flush(&view).map_err(|err| {
        FolderError::Failed(format!("could not flush the folder to the host: {err}"))
    })?;
    frozen(freeze, thaw, |since| {
        match survivors {
            Survivors::Spare => {}
            Survivors::Stop => maintenance::stop_survivors().map_err(FolderError::Failed)?,
        }
        flush(&view).map_err(|err| {
            FolderError::Failed(format!(
                "could not flush the folder to the host with the engines frozen: {err}"
            ))
        })?;
        let frozen_for = since.elapsed();
        if frozen_for > FROZEN_BUDGET {
            return Err(FolderError::Failed(format!(
                "the engines had been frozen for {:.1} s, past the {} s budget, before the \
                 folder could be released, so they were thawed first",
                frozen_for.as_secs_f64(),
                FROZEN_BUDGET.as_secs()
            )));
        }
        match rustix::mount::unmount(&view, UnmountFlags::empty()) {
            Ok(()) => {
                shared.remove(name);
                rmdir(alias(name)).map_err(|err| {
                    FolderError::InDoubt(format!(
                        "unmounted the folder \u{201c}{}\u{201d}, then could not remove its mountpoint: {err}",
                        name.as_str()
                    ))
                })
            }
            Err(Errno::BUSY) => Err(in_use(&view)),
            Err(err) => Err(FolderError::InDoubt(format!(
                "could not unmount the folder \u{201c}{}\u{201d} from `{}`: {err}",
                name.as_str(),
                view.display()
            ))),
        }
    })
}

/// Runs `work` with every engine frozen and thaws on every path; a failed thaw is `InDoubt`.
fn frozen(
    freeze: impl FnOnce() -> Option<io::Result<()>>,
    thaw: impl FnOnce() -> Result<(), String>,
    work: impl FnOnce(Instant) -> Result<(), FolderError>,
) -> Result<(), FolderError> {
    let outcome = match freeze() {
        None => {
            return Err(FolderError::Failed(
                "the machine is stopping, and folders are not withdrawn while it does".to_owned(),
            ));
        }
        Some(Err(err)) => Err(FolderError::Failed(format!(
            "could not freeze the engines through `{ENGINE_CGROUP}/cgroup.freeze`: {err}"
        ))),
        Some(Ok(())) => {
            let since = Instant::now();
            maintenance::await_frozen()
                .map_err(FolderError::Failed)
                .and_then(|()| work(since))
        }
    };
    thaw().map_err(FolderError::InDoubt)?;
    outcome
}

/// `EBUSY` is `Busy` only when every holder found is a survivor, so stopping them may free it.
/// `Busy` lists the survivors alone, each with what it holds; the host words the rest.
fn in_use(view: &Path) -> FolderError {
    let holders = holders(view);
    let survivors = match maintenance::survivors() {
        Ok(survivors) => survivors,
        Err(why) => return FolderError::Failed(format!("the folder is in use, and {why}")),
    };
    let strangers = holders
        .iter()
        .filter(|&(pid, _)| !survivors.contains(pid))
        .collect::<Vec<_>>();
    if !strangers.is_empty() {
        let engines = maintenance::engines().unwrap_or_default();
        let listed = strangers
            .iter()
            .map(|&(pid, holds)| {
                let role = if engines.contains(pid) { "engine " } else { "" };
                format!("{role}{} through {}", process(*pid), holds.join(", "))
            })
            .collect::<Vec<_>>()
            .join("; ");
        return FolderError::Failed(format!(
            "the folder is in use by {listed}, {}, so stopping the commands under `ral-exec` cannot free \
             it; engines are never stopped to free a folder, so let {} finish with it and \
             withdraw it again",
            if strangers.len() == 1 {
                "which is not under `ral-exec`"
            } else {
                "none of which is under `ral-exec`"
            },
            if strangers.len() == 1 { "it" } else { "them" },
        ));
    }
    if survivors.is_empty() {
        return FolderError::Failed(
            "the folder is in use, yet nothing under `ral-exec` runs and no process's working \
             directory, root or open file lies inside it; a memory mapping may hold it"
                .to_owned(),
        );
    }
    FolderError::Busy(
        survivors
            .iter()
            .map(|&pid| match holders.get(&pid) {
                Some(holds) => format!("{} (holds it through {})", process(pid), holds.join(", ")),
                None => process(pid),
            })
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// How each process whose working directory, root or open file lies inside `view` holds it.
fn holders(view: &Path) -> BTreeMap<u32, Vec<String>> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let holds = holds(pid, view);
            (!holds.is_empty()).then_some((pid, holds))
        })
        .collect()
}

/// A process that exits meanwhile holds nothing.
fn holds(pid: u32, view: &Path) -> Vec<String> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let inside = |link: &Path| {
        fs::read_link(link)
            .ok()
            .filter(|target| target.starts_with(view))
    };
    let places = [("cwd", "its working directory"), ("root", "its root")]
        .into_iter()
        .filter_map(|(link, what)| inside(&proc.join(link)).map(|_| what.to_owned()));
    let files = fs::read_dir(proc.join("fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|fd| {
            inside(&fd.path()).map(|target| {
                format!(
                    "fd {} on `{}`",
                    fd.file_name().to_string_lossy(),
                    target.display()
                )
            })
        });
    places.chain(files).collect()
}

/// The pid and command line, cut short.
fn process(pid: u32) -> String {
    const SHOWN: usize = 60;
    let line = fs::read(format!("/proc/{pid}/cmdline")).map_or_default(|bytes| {
        String::from_utf8_lossy(&bytes)
            .split('\0')
            .filter(|arg| !arg.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    });
    match line.len() {
        0 => format!("pid {pid}"),
        n if n <= SHOWN => format!("pid {pid} `{line}`"),
        _ => format!("pid {pid} `{}…`", &line[..line.floor_char_boundary(SHOWN)]),
    }
}

/// `statfs` sees a broken session, not handles a hypervisor revoked behind a live one.
fn siblings(shared: &MountedFolders, changed: Option<&FolderName>) -> Result<(), FolderError> {
    shared
        .iter()
        .filter(|other| Some(*other) != changed)
        .try_for_each(|other| {
            statfs(view(other)).map(drop).map_err(|err| {
                FolderError::InDoubt(format!(
                    "changing one folder broke another: the folder \u{201c}{}\u{201d} at `{}` no longer \
                     answers ({err})",
                    other.as_str(),
                    view(other).display()
                ))
            })
        })
}

fn arrive(tag: &Tag) -> Result<(), String> {
    let deadline = Instant::now() + ARRIVAL;
    loop {
        let present = tags();
        if present.iter().any(|seen| seen == tag.as_str()) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the host's share `{}` did not reach the guest within {} s: no virtio-fs device \
                 in `{VIRTIOFS}` carries that tag (present: {})",
                tag.as_str(),
                ARRIVAL.as_secs(),
                if present.is_empty() {
                    "none".to_owned()
                } else {
                    present
                        .iter()
                        .map(|tag| format!("`{tag}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ));
        }
        std::thread::sleep(PULSE);
    }
}

/// Unreadable devices are skipped: one may be leaving.
fn tags() -> Vec<String> {
    fs::read_dir(VIRTIOFS)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|device| fs::read_to_string(device.path().join("tag")).ok())
        .map(|tag| tag.trim_end_matches('\n').to_owned())
        .collect()
}

fn stage(tag: &Tag, read_only: bool) -> Result<(), String> {
    let access = if read_only {
        MountFlags::RDONLY
    } else {
        MountFlags::empty()
    };
    rustix::mount::mount(
        tag.as_str(),
        STAGE,
        "virtiofs",
        MountFlags::NOSUID | MountFlags::NODEV | access,
        None,
    )
    .map_err(|err| {
        format!(
            "could not mount the host's share `{}` privately: {err}",
            tag.as_str()
        )
    })
}

fn unstage() -> Result<(), FolderError> {
    rustix::mount::unmount(STAGE, UnmountFlags::empty()).map_err(|err| {
        FolderError::InDoubt(format!(
            "could not unmount the private stage `{STAGE}`: {err}; the guest cannot tell what it \
             still serves"
        ))
    })
}

/// Whether the staged root holds the mark. Neither the mark nor the listing is ever reported.
fn shows(mark: &IdleMark) -> io::Result<bool> {
    exists(&Path::new(STAGE).join(mark.as_str()))
}

/// Moves the stage onto `/work/<name>`; its mount flags travel with it.
fn place(name: &FolderName) -> Result<(), FolderError> {
    let (alias, view) = (alias(name), view(name));
    if let Err(err) = mkdir(&alias, Mode::from_raw_mode(0o755)) {
        unstage()?;
        return Err(FolderError::Failed(format!(
            "could not create the mountpoint `{}`: {err}",
            view.display()
        )));
    }
    if let Err(err) = mount_move(STAGE, &view) {
        unstage()?;
        rmdir(&alias).map_err(|cleanup| {
            FolderError::InDoubt(format!(
                "could not remove the unused mountpoint `{}`: {cleanup}",
                view.display()
            ))
        })?;
        return Err(FolderError::Failed(format!(
            "could not move the folder \u{201c}{}\u{201d} into `{}`: {err}",
            name.as_str(),
            view.display()
        )));
    }
    Ok(())
}

fn flush(view: &Path) -> Result<(), Errno> {
    let folder = open(
        view,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    syncfs(&folder)
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn alias(name: &FolderName) -> PathBuf {
    Path::new(ALIAS).join(name.as_str())
}

fn view(name: &FolderName) -> PathBuf {
    Path::new(WORK).join(name.as_str())
}
