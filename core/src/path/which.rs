//! `PATH` search: a bare command name's candidates, in directories each walked
//! once for a name.
//!
//! `$PATH` is a list of directories tried in turn, so a candidate is an entry
//! of one: the name (on Windows, with each `%PATHEXT%` suffix), reached from
//! the directory as [`walk()`](crate::path::walk()) reaches any other spelling.
//! A command's lookup takes every candidate, for the grants judge a miss too; a
//! grant, which seeks many names, takes the programs alone.

use std::cell::{LazyCell, OnceCell};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::lex::{anchor_on, fold_dots};
#[cfg(windows)]
use super::site::Silent;
use super::{
    CwdPath, DirFailureTrace, EntryName, LeafMode, LexicalPath, Located, Trace, Walked,
    failure_trace, walk, walk_dir,
};
#[cfg(windows)]
use crate::site::site;

/// A command's file as a launch reaches it: its spelling, and the walk of it.
pub(crate) struct Candidate {
    /// What the program sees as `argv[0]`.
    pub(crate) spelled: LexicalPath,
    /// Links followed, as `execve` follows them.
    pub(crate) walked: Result<Located, WalkFailure>,
}

/// A failed walk's error, and what it leaves to judge before that is told:
/// its [`failure_trace`], `None` where nothing was walked.
pub(crate) struct WalkFailure {
    pub(crate) error: Rc<io::Error>,
    pub(crate) trace: Option<Trace>,
}

impl Candidate {
    /// `file` walked; `None` where it is not absolute, so names nothing.
    pub(crate) fn walk(file: &Path) -> Option<Self> {
        let spelled = LexicalPath::absolute(file)?;
        let walked = walk(&spelled, LeafMode::Follow).map_err(|error| WalkFailure {
            trace: failure_trace(&spelled, &error).ok(),
            error: Rc::new(error),
        });
        Some(Self { spelled, walked })
    }

    /// Its spelling and what is there, where that is a program.
    pub(crate) fn program(self) -> Option<(LexicalPath, Located)> {
        let found = self.walked.ok()?;
        found.holds_program().then_some((self.spelled, found))
    }
}

/// The first program on `path_value` for the bare `name`: what a launch
/// under no grant runs. Relative entries are read against `cwd`.
pub fn locate(name: &str, path_value: Option<&str>, cwd: Option<&CwdPath>) -> Option<PathBuf> {
    let path = SearchPath::of(path_value?, cwd);
    let (file, _) = path.candidates(name).find_map(Candidate::program)?;
    Some(file.as_path().to_path_buf())
}

/// The folders of a `PATH`, in order, each with what it holds once that is asked.
pub(crate) struct SearchPath(Vec<(LexicalPath, OnceCell<Holds>)>);

/// The [`EntryName::collision_key`]s of what a folder holds; `None` where it does not tell.
type Holds = Option<HashSet<Vec<u8>>>;

impl SearchPath {
    /// Relative entries are read against `cwd`, or dropped without one.
    pub(crate) fn of(path_value: impl AsRef<OsStr>, cwd: Option<&CwdPath>) -> Self {
        let dirs = path_dirs(path_value, cwd);
        let folders = dirs.iter().filter_map(|dir| LexicalPath::absolute(dir));
        Self(folders.map(|dir| (dir, OnceCell::new())).collect())
    }

    /// The candidates for the bare `name` in `PATH` order, those that are not there too. Nothing
    /// is remembered.
    pub(crate) fn candidates(&self, name: &str) -> impl Iterator<Item = Candidate> {
        let names = spellings(name);
        (self.0.iter()).flat_map(move |(dir, _)| entries(dir, names.clone()))
    }

    /// The programs among the [`candidates`](Self::candidates), each as the walk that found it.
    /// Each folder is listed once for all names, and walked again only for one that it may hold: to
    /// ask each for all costs seconds on Windows, where a name has a dozen spellings.
    pub(crate) fn programs<W: Walked>(&self, name: &str) -> impl Iterator<Item = (LexicalPath, W)> {
        let names = spellings(name);
        self.0.iter().flat_map(move |(dir, holds)| {
            let holds = holds.get_or_init(|| list(dir)).as_ref();
            let may_hold = move |name: &EntryName| {
                holds.is_none_or(|keys| keys.contains(name.collision_key().as_ref()))
            };
            let held = LazyCell::new(move || walk_dir(dir).ok());
            names
                .clone()
                .into_iter()
                .filter(may_hold)
                .filter_map(move |name| {
                    let program = W::program((*held).as_ref()?, &name)?;
                    Some((spelled_in(dir, &name), program))
                })
        })
    }
}

/// What `dir` holds; one that cannot be entered holds nothing.
fn list(dir: &LexicalPath) -> Holds {
    let Ok(dir) = walk_dir(dir) else {
        return Some(HashSet::new());
    };
    let names = dir.answers()?.into_iter();
    Some(names.map(|name| name.collision_key().into()).collect())
}

fn spelled_in(dir: &LexicalPath, name: &EntryName) -> LexicalPath {
    LexicalPath::from_lexed(dir.as_path().join(name.as_os_str()))
}

/// The entries `names` of `dir`, which is walked once, and not at all for no name.
fn entries(dir: &LexicalPath, names: Vec<EntryName>) -> impl Iterator<Item = Candidate> {
    let held = LazyCell::new(move || {
        walk_dir(dir).map_err(|error| {
            let trace = DirFailureTrace::of(dir, &error).ok();
            Box::new((Rc::new(error), trace))
        })
    });
    names.into_iter().map(move |name| {
        let spelled = spelled_in(dir, &name);
        let walked = match &*held {
            Ok(held) => (held.walk_on(&name, LeafMode::Follow)).map_err(|error| WalkFailure {
                trace: held.failure_on(&name, &error).ok(),
                error: Rc::new(error),
            }),
            Err(missed) => Err(WalkFailure {
                error: Rc::clone(&missed.0),
                trace: missed.1.as_ref().map(|trace| trace.entry(&name)),
            }),
        };
        Candidate { spelled, walked }
    })
}

/// The entries that the bare `name` may be in a directory, in order; none for
/// what names no entry, as `..` does.
fn spellings(name: &str) -> Vec<EntryName> {
    #[cfg(unix)]
    let spelled = [name];
    #[cfg(windows)]
    let spelled = windows_spellings(name, &windows_pathext_suffixes());
    spelled
        .iter()
        .filter_map(|name| EntryName::parse(OsStr::new(name)).ok())
        .collect()
}

/// `PATH` directories anchored to `cwd`; relative entries are dropped when
/// it is absent. Dot components are folded for literal profile matching.
pub fn path_dirs(path_value: impl AsRef<OsStr>, cwd: Option<&CwdPath>) -> Vec<PathBuf> {
    path_entries(path_value.as_ref())
        .filter_map(|dir| anchor_on(cwd, &dir))
        .map(|dir| fold_dots(&dir))
        .collect()
}

/// Nonempty `PATH` entries in order, split using the host's rules. Searching
/// the current directory requires an explicit `.`.
pub fn path_entries(path_value: &OsStr) -> impl Iterator<Item = PathBuf> + '_ {
    std::env::split_paths(path_value).filter(|dir| !dir.as_os_str().is_empty())
}

/// The resolver's fallback when `%PATHEXT%` is unset;
/// [`WINDOWS_EXEC_EXTENSIONS`](super::lex::WINDOWS_EXEC_EXTENSIONS) is its
/// stripped twin, the agreement pinned below.
#[cfg(windows)]
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// The Windows resolver's `%PATHEXT%` suffixes, leading dots stripped, with
/// the resolver's own default when the variable is unset.  An entry that is
/// not Unicode is dropped, since a suffix is appended as text.
#[cfg(windows)]
fn windows_pathext_suffixes() -> Vec<String> {
    let pathext = site!(Silent::Pathext, std::env::var_os("PATHEXT"))
        .unwrap_or_else(|| OsStr::new(DEFAULT_PATHEXT).to_os_string());
    pathext
        .as_encoded_bytes()
        .split(|&b| b == b';')
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|ext| ext.trim_start_matches('.').to_owned())
        .collect()
}

/// Mirror the Windows resolver's `%PATHEXT%` fallback, so
/// `locate("python")` finds `python.exe`.  `authority::policy::exec` keeps its
/// own copy of the default list to strip suffixes off command names.
///
/// The resolver *appends* each suffix; it never substitutes one.  Building the
/// candidates with `Path::with_extension` — which replaces — resolved a bare
/// `build.ps1` to whatever `build.exe` sat first on `PATH`, a different program
/// than the user named.  Appending to the literal as written (`build.ps1.EXE`)
/// is what `cmd.exe` itself does, and is pinned by
/// `windows_tests::pathext_appends_never_replaces`.
#[cfg(windows)]
fn windows_spellings(name: &str, suffixes: &[String]) -> Vec<String> {
    let as_written = super::extension(name).map(|_| name.to_owned());
    let suffixed = suffixes.iter().map(|ext| format!("{name}.{ext}"));
    as_written.into_iter().chain(suffixed).collect()
}

/// `file` with each executable extension added, walked. Used to suggest the
/// extension a user left off a path that names nothing.
#[cfg(windows)]
pub(crate) fn with_exec_extensions(file: &Path) -> impl Iterator<Item = (&'static str, Candidate)> {
    super::lex::WINDOWS_EXEC_EXTENSIONS
        .iter()
        .filter_map(|&ext| {
            Candidate::walk(&super::lex::with_appended_suffix(file, ext)).map(|found| (ext, found))
        })
}

/// The Windows resolver's own rules: `%PATHEXT%` suffixes append to the name
/// the user wrote, and never stand in for one they did.
#[cfg(test)]
#[cfg(windows)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod windows_tests {
    use super::*;
    use crate::host::test_support::with_var;
    use crate::path::lex::WINDOWS_EXEC_EXTENSIONS;

    /// `%PATHEXT%`'s fallback and the name-key strip list are twin copies of
    /// one fact; they may only drift together.
    #[test]
    fn name_key_extensions_agree_with_the_resolver_default_pathext() {
        let from_pathext: Vec<String> = DEFAULT_PATHEXT
            .split(';')
            .map(|e| e.trim_start_matches('.').to_lowercase())
            .collect();
        assert_eq!(from_pathext, WINDOWS_EXEC_EXTENSIONS);
    }

    #[test]
    fn pathext_appends_never_replaces() {
        let suffixes = ["EXE".to_owned(), "BAT".to_owned()];
        assert_eq!(
            windows_spellings("build.ps1", &suffixes),
            ["build.ps1", "build.ps1.EXE", "build.ps1.BAT"],
            "a suffixed name must never become a sibling extension",
        );
    }

    #[test]
    fn a_suffixed_name_does_not_resolve_to_a_sibling_extension() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("build.exe"), b"MZ").unwrap();
        let path_value = tmp.path().to_str().unwrap().to_owned();

        with_var("PATHEXT", Some(".EXE"), || {
            assert_eq!(
                locate("build.ps1", Some(&path_value), None),
                None,
                "`build.ps1` names a PowerShell script, not whatever build.exe is first on PATH",
            );
            assert!(locate("build", Some(&path_value), None).is_some());
        });
    }

    /// `C:bin` on a `PATH` of ral's cwd drive is read against ral's cwd, not
    /// left for the process's per-drive directory to answer: `Path::join`
    /// would hand back `C:bin` unchanged.
    #[test]
    fn a_drive_relative_entry_on_the_cwd_drive_anchors_to_the_cwd() {
        let cwd = CwdPath::new(PathBuf::from(r"C:\w\p")).unwrap();
        assert_eq!(
            path_dirs(r"C:bin;C:.\tool", Some(&cwd)),
            [PathBuf::from(r"C:\w\p\bin"), PathBuf::from(r"C:\w\p\tool")],
        );
    }
}

#[cfg(test)]
#[cfg(unix)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::path::Excluded;
    use std::os::unix::fs::PermissionsExt;

    fn cwd_at(dir: &Path) -> CwdPath {
        CwdPath::new(dir.to_path_buf()).expect("a fixture cwd is absolute")
    }

    fn touch(p: &Path, mode: u32) {
        std::fs::write(p, b"#!/bin/sh\n").unwrap();
        let mut perms = std::fs::metadata(p).unwrap().permissions();
        perms.set_mode(mode);
        std::fs::set_permissions(p, perms).unwrap();
    }

    #[test]
    fn path_dirs_drops_empties_anchors_relatives_and_keeps_absolutes() {
        let dirs = path_dirs("/usr/bin::./a/../b:/abs", Some(&cwd_at(Path::new("/w"))));
        assert_eq!(
            dirs,
            [Path::new("/usr/bin"), Path::new("/w/b"), Path::new("/abs")]
        );
    }

    #[test]
    fn a_relative_path_entry_is_read_only_against_a_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("bin")).unwrap();
        touch(&tmp.path().join("bin/tool"), 0o755);
        assert_eq!(locate("tool", Some("bin"), None), None);
        assert_eq!(
            locate("tool", Some("bin"), Some(&cwd_at(tmp.path()))),
            Some(tmp.path().join("bin/tool"))
        );
        let path = format!("bin:{}", tmp.path().display());
        assert_eq!(path_dirs(path, None), [tmp.path()]);
    }

    /// Dirs holding, in order, a non-executable `tool`, a directory `tool`,
    /// and two executable ones; the third dir's is the first hit.
    fn shadowed_tool() -> (tempfile::TempDir, Vec<PathBuf>) {
        let tmp = tempfile::tempdir().unwrap();
        let dirs: Vec<PathBuf> = ["noexec", "dir", "first", "second"]
            .map(|d| tmp.path().join(d))
            .into();
        for d in &dirs {
            std::fs::create_dir(d).unwrap();
        }
        touch(&dirs[0].join("tool"), 0o644);
        std::fs::create_dir(dirs[1].join("tool")).unwrap();
        touch(&dirs[2].join("tool"), 0o755);
        touch(&dirs[3].join("tool"), 0o755);
        (tmp, dirs)
    }

    #[test]
    fn locate_takes_the_first_executable_file_in_path_order() {
        let (_tmp, dirs) = shadowed_tool();
        let path = std::env::join_paths(&dirs).unwrap();
        assert_eq!(
            locate("tool", path.to_str(), None),
            Some(dirs[2].join("tool"))
        );
    }

    /// From its directory, held or not, a candidate is what a walk of its whole
    /// spelling finds. A failed walk's steps are left out: a loop is met more
    /// often where the directory's links count apart.
    #[test]
    fn a_candidate_is_what_its_own_walk_finds() {
        use std::os::unix::fs::symlink;
        let tmp = crate::own::OwnDir::for_test("which").unwrap();
        let at = |name: &str| tmp.path().join(name);
        for dir in ["bin", "bin/tool-dir", "locked"] {
            std::fs::create_dir(at(dir)).unwrap();
        }
        touch(&at("file"), 0o755);
        touch(&at("bin/tool"), 0o755);
        for (target, link) in [
            ("bin", "link"),
            ("gone", "dangling"),
            ("gone/deeper", "far"),
            ("gone/../bin", "cut"),
            ("loop", "loop"),
            ("../file", "bin/up"),
            ("../gone", "bin/lost"),
            ("round", "bin/round"),
        ] {
            symlink(target, at(link)).unwrap();
        }
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(at("locked"), mode(0o000)).unwrap();

        let found = |Candidate { spelled, walked }: Candidate| {
            let walked = walked.map(|located| (located.trace().clone(), located.holds_program()));
            let real = |trace: Trace| (trace.real().clone(), trace.kind());
            let failed = |e: WalkFailure| (e.error.to_string(), e.trace.map(real));
            (spelled, walked.map_err(failed))
        };
        let names = ["tool", "tool-dir", "up", "lost", "round", "none"];
        let dirs = [
            "bin", "link", "file", "absent", "dangling", "far", "cut", "loop", "locked",
        ];
        for (dir, name) in dirs
            .iter()
            .flat_map(|dir| names.map(|name| (at(dir), name)))
        {
            let path = SearchPath::of(&dir, None);
            let searched: Vec<_> = path.candidates(name).map(found).collect();
            let alone = Candidate::walk(&dir.join(name)).map(found);
            assert_eq!(searched, Vec::from_iter(alone), "{name} in {dir:?}");
        }
        std::fs::set_permissions(at("locked"), mode(0o755)).unwrap();
    }

    /// A folder's list hides no program, whether it can be listed or not.
    #[test]
    fn the_programs_are_those_among_the_candidates() {
        use std::os::unix::fs::symlink;
        let tmp = crate::own::OwnDir::for_test("listed").unwrap();
        let at = |name: &str| tmp.path().join(name);
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        for dir in ["empty", "plain", "full", "unlisted", "locked"] {
            std::fs::create_dir(at(dir)).unwrap();
        }
        touch(&at("plain/tool"), 0o644);
        for dir in ["full", "unlisted", "locked"] {
            touch(&at(dir).join("tool"), 0o755);
        }
        symlink("tool", at("full/linked")).unwrap();
        symlink("gone", at("full/lost")).unwrap();
        std::fs::set_permissions(at("unlisted"), mode(0o300)).unwrap();
        std::fs::set_permissions(at("locked"), mode(0o000)).unwrap();

        let dirs = ["absent", "empty", "plain", "full", "unlisted", "locked"].map(at);
        let path = std::env::join_paths(dirs).unwrap();
        let path = SearchPath::of(path, None);
        let spelled = |(file, _)| file;
        for name in ["tool", "linked", "lost", "none"] {
            let programs: Vec<_> = path.programs::<Trace>(name).map(|(file, _)| file).collect();
            let excluded = path.programs::<Excluded>(name).map(|(file, _)| file);
            assert_eq!(programs, Vec::from_iter(excluded), "{name}");
            let candidates = path.candidates(name).filter_map(Candidate::program);
            assert_eq!(programs, Vec::from_iter(candidates.map(spelled)), "{name}");
            let there = matches!(name, "tool" | "linked");
            assert_eq!(!programs.is_empty(), there, "{name}");
        }
        std::fs::set_permissions(at("locked"), mode(0o755)).unwrap();
        std::fs::set_permissions(at("unlisted"), mode(0o755)).unwrap();
    }

    /// The links to the directory leave none for a walk of the whole spelling,
    /// which would lose the name that the grants must judge.
    #[test]
    fn the_links_to_a_folder_count_apart_from_those_in_it() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap();
        std::fs::create_dir(real.join("0")).unwrap();
        symlink(real.join("gone/tool"), real.join("0/tool")).unwrap();
        touch(&real.join("0/real"), 0o755);
        symlink("real", real.join("0/linked")).unwrap();
        for hop in 1..=40 {
            symlink((hop - 1).to_string(), real.join(hop.to_string())).unwrap();
        }
        let path = SearchPath::of(real.join("40"), None);
        let failed = path.candidates("tool").next().unwrap().walked.err();
        let trace = failed.unwrap().trace.unwrap();
        assert_eq!(trace.real().as_path(), real.join("gone/tool"));
        assert_eq!(path.programs::<Trace>("linked").count(), 1);
    }

    /// A file that `locate` passes over as no program is a candidate.
    #[test]
    fn a_non_executable_file_is_a_candidate() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("noexec"), 0o644);

        assert_eq!(locate("noexec", tmp.path().to_str(), None), None);
        let path = SearchPath::of(tmp.path(), None);
        let spelled = path.candidates("noexec").map(|file| file.spelled);
        let spelled: Vec<_> = spelled.map(|at| at.as_path().to_path_buf()).collect();
        assert_eq!(spelled, [tmp.path().join("noexec")]);
    }
}
