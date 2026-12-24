//! `PATH` search: a bare command name's candidates, each walked.
//!
//! `$PATH` is a list of directories tried in turn, so a candidate is a
//! directory joined with the name (on Windows, with each `%PATHEXT%` suffix),
//! reached by [`walk()`](crate::path::walk()) as any other spelling is.
//! Dispatch arrives via `shell::exec::command`.

use std::ffi::OsStr;
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use super::lex::{anchor_on, fold_dots};
#[cfg(windows)]
use super::site::Silent;
use super::{CwdPath, LeafMode, LexicalPath, Located, walk};
#[cfg(windows)]
use crate::site::site;

/// A command's file as a launch reaches it: its spelling, and the walk of it.
pub(crate) struct Candidate {
    /// What the program sees as `argv[0]`.
    pub(crate) spelled: LexicalPath,
    /// Links followed, as `execve` follows them.
    pub(crate) walked: io::Result<Located>,
}

impl Candidate {
    /// `file` walked; `None` where it is not absolute, so names nothing.
    pub(crate) fn walk(file: &Path) -> Option<Self> {
        let spelled = LexicalPath::absolute(file)?;
        let walked = walk(&spelled, LeafMode::Follow);
        Some(Self { spelled, walked })
    }

    /// For ordering alone: no judgment has read it.
    fn holds_program(&self) -> bool {
        self.walked.as_ref().is_ok_and(Located::holds_program)
    }
}

/// The first program on `path_value` for the bare `name`: what a launch
/// under no grant runs. Relative entries are read against `cwd`.
pub fn locate(name: &str, path_value: Option<&str>, cwd: Option<&CwdPath>) -> Option<PathBuf> {
    first_program(&candidate_paths(name, path_value?, cwd))
}

/// The first of bare `name`'s `PATH` candidates `judge` takes, each walked
/// once; else what `judge` made of each candidate, in `PATH` order.
pub(crate) fn search<T, C>(
    name: &str,
    path_value: Option<&str>,
    cwd: Option<&CwdPath>,
    mut judge: impl FnMut(Candidate) -> ControlFlow<T, C>,
) -> Result<T, Vec<C>> {
    let paths = path_value.map(|path| candidate_paths(name, path, cwd));
    let mut passed = Vec::new();
    for path in paths.unwrap_or_default() {
        match Candidate::walk(&path).map(&mut judge) {
            Some(ControlFlow::Break(taken)) => return Ok(taken),
            Some(ControlFlow::Continue(verdict)) => passed.push(verdict),
            None => {}
        }
    }
    Err(passed)
}

/// The first program named `name` in `dirs`.
#[cfg(target_os = "linux")]
pub(crate) fn locate_in(name: &str, dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    first_program(
        &dirs
            .into_iter()
            .map(|dir| dir.join(name))
            .collect::<Vec<_>>(),
    )
}

fn first_program(paths: &[PathBuf]) -> Option<PathBuf> {
    let program = |path: &&PathBuf| Candidate::walk(path).is_some_and(|it| it.holds_program());
    paths.iter().find(program).cloned()
}

fn candidate_paths(name: &str, path_value: &str, cwd: Option<&CwdPath>) -> Vec<PathBuf> {
    let files = path_dirs(path_value, cwd)
        .into_iter()
        .map(|dir| dir.join(name));
    #[cfg(windows)]
    let files = {
        let suffixes = windows_pathext_suffixes();
        files.flat_map(move |file| windows_command_candidates(&file, &suffixes))
    };
    files.collect()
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
fn windows_command_candidates(base: &Path, suffixes: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if base.extension().is_some() {
        out.push(base.to_path_buf());
    }
    out.extend(
        suffixes
            .iter()
            .map(|ext| super::lex::with_appended_suffix(base, ext.as_str())),
    );
    out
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
        let got = windows_command_candidates(Path::new("build.ps1"), &suffixes);
        assert_eq!(
            got,
            vec![
                PathBuf::from("build.ps1"),
                PathBuf::from("build.ps1.EXE"),
                PathBuf::from("build.ps1.BAT"),
            ],
        );
        assert!(
            !got.contains(&PathBuf::from("build.exe")),
            "a suffixed name must never become a sibling extension: {got:?}",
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

    #[cfg(target_os = "linux")]
    #[test]
    fn locate_in_takes_the_first_executable_file_in_the_given_order() {
        let (_tmp, dirs) = shadowed_tool();
        assert_eq!(locate_in("tool", dirs.clone()), Some(dirs[2].join("tool")));
        assert_eq!(locate_in("tool", dirs[..2].to_vec()), None);
    }

    /// A search hands its judge a file `locate` passes over as no program.
    #[test]
    fn a_search_hands_the_judge_a_non_executable_file() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("noexec"), 0o644);
        let path_value = tmp.path().to_str();

        assert_eq!(locate("noexec", path_value, None), None);
        let passed = search("noexec", path_value, None, |candidate| {
            ControlFlow::<(), _>::Continue(candidate.spelled.as_path().to_path_buf())
        });
        assert_eq!(passed, Err(vec![tmp.path().join("noexec")]));
    }
}
