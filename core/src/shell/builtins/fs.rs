//! Filesystem queries, temp-path minting, and the `exists` / `is-file` /
//! `is-dir` / `is-link` / `is-readable` / `is-writable` predicates.
//!
//! Every path routes through [`Shell::locate`], [`Shell::locate_dir`] or
//! [`Shell::locate_existing`], so a probe answers about the `within [dir: …]`
//! cwd, not the OS cwd — bare `Path::exists` would miss a file a redirect just
//! wrote there.  `absolute-path` is exempt: lexical, with no filesystem to
//! gate.

use crate::error::Error;
use crate::fact::{DirEntry, FileInfo};
use crate::fact::{InvalidCause, IoOperation, IoSubject, PathFailure, PathFailureGlob};
use crate::ir::ValClos;
use crate::path::tree::Glob;
use crate::path::{
    Dir, EntryName, Kind, LeafMode, Located, Reading, Visibility, Writing, file_name, shown,
    to_text,
};
use crate::shell::exec::command::would_run;
use crate::shell::runtime::invalid;
use crate::shell::runtime::{Mooring, Settled, Shell};
use crate::text::quote_native;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

pub(super) fn builtin_list_dir(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    let rp = shell.resolve(args[0].as_str("list-dir")?);
    let dir = shell.locate_dir::<Reading>(&rp)?;
    let region = shell.context.grants.read_region(shell.baseline());
    let mut entries: Vec<DirEntry> = Vec::new();
    for entry in dir
        .read_dir()
        .map_err(|e| io_err("list-dir", dir.real().as_path(), &e))?
    {
        // `locate_dir` admitted the directory; each entry is a distinct
        // position the region judges, by what the listing saw of it.  Drop a
        // denied entry rather than abort, as `grep-files` and `explore-dir`
        // do, and one the listing could not state: a listing is not a manifest.
        let Ok(seen) = entry.seen() else { continue };
        if region.admits(&entry) {
            entries.push(DirEntry::of(entry.name(), &seen.stat));
        }
    }
    entries.sort_by(|a, b| a.name().cmp(b.name()));
    Ok(ValClos::list(
        entries.into_iter().map(ValClos::from_datum).collect(),
    ))
}

/// The system temp directory, located and authorised for writing: what a
/// fresh temp entry is created inside.
///
/// Refused, before anything is created, unless its real path is UTF-8: the
/// entry is kept and handed back as a string, which a name no string holds
/// would leave naming some other path, and the entry itself unreachable.
fn writable_temp_dir(ctx: &str, shell: &mut Shell) -> Settled<Dir<Writing>> {
    let rp = shell.anchor(&crate::host::temp_dir());
    let dir = shell.locate_dir::<Writing>(&rp)?;
    crate::path::utf8(dir.real().as_path())
        .map_err(|e| invalid(ctx, InvalidCause::Path((&e).into())))?;
    Ok(dir)
}

/// A fresh entry of `parent`, made by `make`, as the text it is returned as.
/// Each name is invented, then judged as the absent leaf it is, and tried
/// again under another where it is taken: each retry judged anew, since each
/// is a different position.
fn made_in(
    ctx: &str,
    operation: IoOperation,
    shell: &mut Shell,
    parent: &Dir<Writing>,
    make: impl Fn(Located<Writing>) -> io::Result<String>,
) -> Settled<ValClos> {
    loop {
        let name = EntryName::fresh("ral-tmp-").map_err(|e| {
            Error::io(
                operation,
                IoSubject::Path(quote_native(parent.real().as_path().as_os_str())),
                &e.into(),
            )
            .with_context(ctx)
        })?;
        let target = parent.absent(name);
        let target = shell.judge::<Writing>(target)?;
        let subject = IoSubject::Path(quote_native(target.real().as_path().as_os_str()));
        match make(target) {
            Ok(made) => return Ok(ValClos::string(made)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(operation, subject, &e).with_context(ctx).into()),
        }
    }
}

fn require_rm(ctx: &str, mooring: &Mooring, shell: &mut Shell) -> Settled<()> {
    would_run("rm", mooring, shell).map_err(|refusal| {
        refusal.map_error(|error| {
            error.with_hint(format!(
                "`{ctx}` makes only what it can remove, so it needs `rm`, bundled or on `PATH`, and admitted by the active grant (`` `name rm `` in its exec allow-list)"
            ))
        })
    })
}

pub(super) fn builtin_temp_dir(
    _args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    require_rm("temp-dir", mooring, shell)?;
    let parent = writable_temp_dir("temp-dir", shell)?;
    temp_dir_in(shell, &parent)
}

pub(super) fn builtin_temp_file(
    _args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    require_rm("temp-file", mooring, shell)?;
    let parent = writable_temp_dir("temp-file", shell)?;
    temp_file_in(shell, &parent)
}

fn temp_dir_in(shell: &mut Shell, parent: &Dir<Writing>) -> Settled<ValClos> {
    made_in(
        "temp-dir",
        IoOperation::CreateDirectory,
        shell,
        parent,
        |target| {
            target
                .create_dir(Visibility::Private)
                .map(|dir| shown(dir.real().as_path()))
        },
    )
}

fn temp_file_in(shell: &mut Shell, parent: &Dir<Writing>) -> Settled<ValClos> {
    made_in(
        "temp-file",
        IoOperation::CreateFile,
        shell,
        parent,
        |target| {
            let made = shown(target.real().as_path());
            target.create_file(Visibility::Private)?;
            Ok(made)
        },
    )
}

/// Glob, preserving the pattern's shape: a cwd-relative pattern yields
/// cwd-relative matches, a sigil-rooted or absolute one absolute matches.
pub(super) fn builtin_glob(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    let raw = args[0].as_str("glob")?;
    let glob = Glob::parse(raw).map_err(|cause| {
        let failure = PathFailureGlob {
            pattern: raw.into(),
            cause,
        };
        invalid("glob", InvalidCause::Path(PathFailure::Glob(failure)))
    })?;
    let mut hits = Vec::new();
    if let Some(mut walk) = shell.admitted_walk(glob.prefix(), "glob", |root| glob.walk(root))? {
        while let Some(entry) = walk.next()? {
            let entry = entry.map_err(|e| {
                e.with_hint(
                    "`glob` returns all matches or fails: make this readable, or change the \
                     pattern so that it does not enter it, e.g. by listing the folders to \
                     search: `src/{lib,bin}/**/*.rs`",
                )
            })?;
            if glob.matches(&entry) {
                hits.push(walk.name(&entry)?);
            }
        }
    }
    hits.sort();
    Ok(ValClos::list(
        hits.into_iter().map(ValClos::string).collect(),
    ))
}

/// `path` as the string a builtin returns.
fn text(ctx: &str, path: &Path) -> Settled<String> {
    Ok(to_text(path).map_err(|e| invalid(ctx, InvalidCause::Path((&e).into())))?)
}

/// Label an `io::Error` with the operation and the path that provoked it.
fn io_err(ctx: &str, path: &Path, e: &std::io::Error) -> Error {
    Error::io(
        IoOperation::List,
        IoSubject::Path(quote_native(path.as_os_str())),
        e,
    )
    .with_context(ctx)
}

/// Portable per-path metadata: the `stat` fields `std::fs::Metadata` carries
/// everywhere — mode bits, uid/gid, nlink and inode would want a `cfg(unix)`
/// companion.  Stats the link itself, not its target; compose with
/// `resolve-path` for the latter.
pub(super) fn builtin_file_info(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    let raw = args[0].as_str("file-info")?;
    let rp = shell.resolve(raw);
    let path = rp.as_path().to_path_buf();
    let missing = || {
        Error::io(
            IoOperation::Stat,
            IoSubject::Path(quote_native(OsStr::new(raw))),
            &io::ErrorKind::NotFound.into(),
        )
        .with_context("file-info")
    };
    let located = shell
        .locate_existing::<Reading>(&rp, LeafMode::NoFollow)?
        .ok_or_else(missing)?;
    let stat = located.stat().ok_or_else(missing)?;
    let target = (stat.kind == Kind::Symlink)
        .then(|| located.read_link().ok())
        .flatten()
        .map(|p| text("file-info", &p))
        .transpose()?;
    let name = file_name(&path).unwrap_or(path.as_os_str());
    Ok(ValClos::from_datum(FileInfo::of(name, stat, target)))
}

pub(super) fn builtin_resolve_path(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    let s = args[0].as_str("resolve-path")?;
    let rp = shell.resolve(s);
    let located = shell
        .locate_existing::<Reading>(&rp, LeafMode::Follow)?
        .ok_or_else(|| {
            Error::io(
                IoOperation::Stat,
                IoSubject::Path(quote_native(OsStr::new(s))),
                &io::ErrorKind::NotFound.into(),
            )
            .with_context("resolve-path")
        })?;
    Ok(ValClos::string(text(
        "resolve-path",
        located.real().as_path(),
    )?))
}

/// Lexical sibling of `resolve-path`: same anchoring, then the lexical fold
/// where `resolve-path` reads the disk, so symlinks stand and the path need
/// not exist — and no grant is asked, since that guard covers a stat this
/// never does.
pub(super) fn builtin_absolute_path(args: &[ValClos], shell: &Shell) -> Settled<ValClos> {
    let resolved = shell.resolve(args[0].as_str("absolute-path")?).folded();
    Ok(ValClos::string(text("absolute-path", resolved.as_path())?))
}

pub(super) fn builtin_abbreviate_home(args: &[ValClos], shell: &Shell) -> Settled<ValClos> {
    Ok(ValClos::string(crate::path::abbreviate_home(
        args[0].as_str("abbreviate-home")?,
        shell.context.home().as_deref(),
    )))
}

/// Shared predicate body.  `leaf` is the whole difference between the two
/// families: `Follow` gives `test -f`/`test -d`/`test -r` semantics, where a
/// link to a file is `is-file` and a dangling link fails every probe;
/// `NoFollow` gives `exists`/`is-link`, where a dangling link still exists and
/// a link is a link.  Every predicate answers `false` where nothing is at the
/// name rather than raising.
fn fs_probe(
    name: &str,
    args: &[ValClos],
    shell: &mut Shell,
    leaf: LeafMode,
    probe: impl FnOnce(&Located<Reading>) -> bool,
) -> Settled<ValClos> {
    let rp = shell.resolve(args[0].as_str(name)?);
    let held = shell.locate_existing::<Reading>(&rp, leaf)?;
    Ok(ValClos::bool(held.is_some_and(|located| probe(&located))))
}

/// A predicate on the kind the probe stated.
fn is_kind(kind: Kind) -> impl FnOnce(&Located<Reading>) -> bool {
    move |located| located.stat().is_some_and(|stat| stat.kind == kind)
}

pub(super) fn builtin_exists(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    fs_probe("exists", args, shell, LeafMode::NoFollow, |_| true)
}

pub(super) fn builtin_is_file(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    fs_probe(
        "is-file",
        args,
        shell,
        LeafMode::Follow,
        is_kind(Kind::File),
    )
}

pub(super) fn builtin_is_dir(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    fs_probe("is-dir", args, shell, LeafMode::Follow, is_kind(Kind::Dir))
}

pub(super) fn builtin_is_link(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    fs_probe(
        "is-link",
        args,
        shell,
        LeafMode::NoFollow,
        is_kind(Kind::Symlink),
    )
}

pub(super) fn builtin_is_readable(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    fs_probe("is-readable", args, shell, LeafMode::Follow, |located| {
        located.may_read().is_ok()
    })
}

pub(super) fn builtin_is_writable(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    fs_probe("is-writable", args, shell, LeafMode::Follow, |located| {
        located.may_write().is_ok()
    })
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// The directory is held when it is judged, and what is made is made in it
    /// by that handle: renamed away since, with a link put at its name, the
    /// entries still land in the directory, not where its name leads now.
    #[test]
    fn temp_entries_are_made_in_the_directory_held_not_where_its_name_leads_now() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir(root.join("held")).unwrap();
        let mut shell = crate::test_helper::core_shell();
        let held = shell.anchor(&root.join("held"));
        let Ok(parent) = shell.locate_dir::<Writing>(&held) else {
            panic!("a fresh directory is writable");
        };
        std::fs::rename(root.join("held"), root.join("moved")).unwrap();
        std::fs::create_dir(root.join("elsewhere")).unwrap();
        symlink(root.join("elsewhere"), root.join("held")).unwrap();

        assert!(temp_dir_in(&mut shell, &parent).is_ok());
        assert!(temp_file_in(&mut shell, &parent).is_ok());

        let names = |dir: &str| -> Vec<String> {
            std::fs::read_dir(root.join(dir))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        };
        let moved = names("moved");
        assert_eq!(moved.len(), 2, "{moved:?}");
        assert!(moved.iter().all(|name| name.starts_with("ral-tmp-")));
        assert_eq!(names("elsewhere"), Vec::<String>::new());
    }

    /// `pattern` globbed by `shell`, as text.
    fn glob(shell: &mut Shell, pattern: &str) -> Vec<String> {
        let found = builtin_glob(&[ValClos::string(pattern)], shell).unwrap();
        let items = found.as_list("glob").expect("a glob is a list");
        items
            .iter()
            .map(|v| v.as_str("test").unwrap().to_owned())
            .collect()
    }

    /// A shell at a fresh directory laid with `dirs`, then `files`.
    fn laid(dirs: &[&str], files: &[&str]) -> (tempfile::TempDir, std::path::PathBuf, Shell) {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        for dir in dirs {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in files {
            std::fs::write(root.join(file), "").unwrap();
        }
        let mut shell = crate::test_helper::core_shell();
        shell.seed_cwd(crate::path::CwdPath::new(root.clone()).unwrap());
        (tmp, root, shell)
    }

    /// A pattern is matched by the names the walk reached entries by, so a
    /// link in the root leads elsewhere and the matches are still named
    /// through it; a directory link beneath a wildcard is matched by its name.
    #[test]
    fn a_glob_matches_by_traversal_name_through_links() {
        let (_tmp, root, mut shell) = laid(&["elsewhere", "repo"], &["elsewhere/a.txt"]);
        symlink(root.join("elsewhere"), root.join("repo/link")).unwrap();
        let repo = shown(root.join("repo"));
        assert_eq!(
            glob(&mut shell, &format!("{repo}/link/*.txt")),
            [format!("{repo}/link/a.txt")]
        );
        assert_eq!(
            glob(&mut shell, &format!("{repo}/*")),
            [format!("{repo}/link")]
        );
    }

    /// No match is named by nothing: the cwd is `.`, and only a pattern that
    /// spells it matches it.
    #[test]
    fn a_glob_names_the_cwd_dot_and_only_when_spelled() {
        let (_tmp, _root, mut shell) = laid(&[], &["f"]);
        assert_eq!(glob(&mut shell, ""), Vec::<String>::new());
        assert_eq!(glob(&mut shell, "."), ["."]);
        assert_eq!(glob(&mut shell, "**"), ["f"]);
        assert_eq!(glob(&mut shell, "./**"), [".", "f"]);
    }

    /// A name the pattern follows with a separator is a directory, a link to
    /// one included, as the kernel reads the same spelling: a trailing
    /// separator asks for one, and so does a `**` after it that matches
    /// nothing.
    #[test]
    fn a_trailing_separator_matches_directories_alone() {
        let (_tmp, root, mut shell) = laid(&["d"], &["f"]);
        symlink(root.join("d"), root.join("to-d")).unwrap();
        symlink(root.join("nowhere"), root.join("dangling")).unwrap();
        assert_eq!(glob(&mut shell, "*/"), ["d", "to-d"]);
        for not_a_dir in ["f/", "dangling/"] {
            assert_eq!(
                glob(&mut shell, not_a_dir),
                Vec::<String>::new(),
                "{not_a_dir}"
            );
        }
        assert_eq!(glob(&mut shell, "dangling"), ["dangling"]);
        assert_eq!(glob(&mut shell, "f/**"), Vec::<String>::new());
        assert_eq!(glob(&mut shell, "*/**"), ["d", "to-d"]);
    }

    /// `**` names a link but never passes beneath it; a wildcard that takes
    /// a link by its name does.
    #[test]
    fn double_star_never_passes_beneath_a_link() {
        let (_tmp, root, mut shell) = laid(&["real"], &["real/x.txt"]);
        symlink(root.join("real"), root.join("link")).unwrap();
        assert_eq!(glob(&mut shell, "**/*.txt"), ["real/x.txt"]);
        assert_eq!(glob(&mut shell, "**"), ["link", "real", "real/x.txt"]);
        assert_eq!(glob(&mut shell, "*/x.txt"), ["link/x.txt", "real/x.txt"]);
    }

    /// A head the grant denies is refused, as `list-dir` refuses it, never
    /// read as empty.
    #[test]
    fn a_denied_head_is_refused_not_empty() {
        use crate::authority::policy::{Capabilities, FsPolicy};
        use crate::path::FrozenPath;
        let (_tmp, root, mut shell) = laid(&["secret"], &["secret/a.txt"]);
        let place = |p: &std::path::Path| FrozenPath::from_surface(&shown(p));
        let grant = crate::test_helper::layer(Capabilities {
            fs: Some(FsPolicy {
                read_prefixes: vec![place(&root)],
                write_prefixes: Vec::new(),
                deny_paths: vec![place(&root.join("secret"))],
            }),
            ..Capabilities::default()
        });
        let denied = shell.with_layer(grant, |shell| {
            builtin_glob(&[ValClos::string("secret/*")], shell)
        });
        assert!(matches!(
            denied,
            Err(crate::shell::runtime::Break::Error(error)) if matches!(error.reason, crate::fact::Reason::Denied(_))
        ));
    }

    /// A name ral invents is made private, whatever the umask: as `mktemp(1)`
    /// makes it.
    #[test]
    fn temp_entries_are_private_under_a_lax_umask() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let mut shell = crate::test_helper::core_shell();
        let Ok(parent) = shell.locate_dir::<Writing>(&shell.anchor(tmp.path())) else {
            panic!("a fresh directory is writable");
        };
        // SAFETY: `umask` only swaps the process mask, restored below.
        let before = unsafe { libc::umask(0o022) };
        let dir = temp_dir_in(&mut shell, &parent);
        let file = temp_file_in(&mut shell, &parent);
        unsafe { libc::umask(before) };

        let mode = |made: Settled<ValClos>| {
            let made = made.unwrap();
            let meta = std::fs::metadata(made.as_str("test").unwrap()).unwrap();
            meta.permissions().mode() & 0o777
        };
        assert_eq!(mode(dir), 0o700);
        assert_eq!(mode(file), 0o600);
    }

    /// The permission predicates ask the host, not the stat: a file with no
    /// permission bits exists yet is neither readable nor writable.
    #[test]
    fn permission_predicates_answer_for_the_caller_not_for_existence() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            crate::errln!("skipped: running as root");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f");
        std::fs::write(&file, "").unwrap();
        let mut shell = crate::test_helper::core_shell();
        let arg = [ValClos::string(shown(&file))];
        let mut ask = |mode: u32| {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            let truth = |v: Settled<ValClos>| {
                v.is_ok_and(|v| matches!(v.view(), crate::ir::View::Bool(true)))
            };
            [
                truth(builtin_exists(&arg, &mut shell)),
                truth(builtin_is_readable(&arg, &mut shell)),
                truth(builtin_is_writable(&arg, &mut shell)),
            ]
        };
        assert_eq!(ask(0o000), [true, false, false]);
        assert_eq!(ask(0o400), [true, true, false]);
        assert_eq!(ask(0o200), [true, false, true]);
    }
}

#[cfg(test)]
mod typed_failure_tests {
    use super::*;

    #[test]
    fn missing_paths_and_invalid_globs_keep_distinct_reasons() {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = crate::test_helper::core_shell();
        let path = shown(dir.path().join("missing"));
        for (result, operation) in [
            (
                builtin_file_info(&[ValClos::string(path.clone())], &mut shell),
                "file-info",
            ),
            (
                builtin_resolve_path(&[ValClos::string(path.clone())], &mut shell),
                "resolve-path",
            ),
        ] {
            let Err(crate::shell::runtime::Break::Error(error)) = result else {
                panic!("missing path")
            };
            assert_eq!(error.context(), Some(operation));
            assert!(
                matches!(error.reason, crate::fact::Reason::Io(f) if f.operation == IoOperation::Stat && f.subject == IoSubject::Path(quote_native(OsStr::new(&path))) && matches!(f.cause.leaf.as_ref(), crate::fact::IoLeaf::Os(os) if os.kind == crate::fact::IoKind::NotFound))
            );
        }
        let Err(crate::shell::runtime::Break::Error(error)) =
            builtin_glob(&[ValClos::string("*/..")], &mut shell)
        else {
            panic!("invalid glob")
        };
        assert!(
            matches!(error.reason, crate::fact::Reason::Invalid(f) if matches!(&f.cause, InvalidCause::Path(PathFailure::Glob(PathFailureGlob { pattern, cause: crate::fact::GlobFailure::ParentAfterWildcard })) if pattern == "*/.."))
        );
    }
}
