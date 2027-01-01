//! Filesystem queries and temporary files, relative to the shell's cwd.

use crate::error::Error;
use crate::fact::{DirEntry, FileInfo};
use crate::fact::{GlobFailure, InvalidCause, IoOperation, IoSubject, PathFailure};
use crate::path::tree::Glob;
use crate::path::{
    Dir, EntryName, Kind, LeafMode, LexicalPath, Located, Reading, Visibility, Writing, file_name,
    shown, to_text,
};
use crate::shell::exec::command::would_run;
use crate::shell::runtime::{Mooring, Settled, Shell, Value};
use crate::text::quote_native;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

/// The path that `arg` of `who` names. An empty one, a variable left unset say, would name the cwd.
fn path_of(who: &str, arg: &Value, shell: &Shell) -> Settled<LexicalPath> {
    match arg.as_str(who)? {
        "" => Err(Error::invalid(who, InvalidCause::EmptyPath).into()),
        path => Ok(shell.resolve(path)),
    }
}

pub(super) fn builtin_list_dir(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let rp = path_of("list-dir", &args[0], shell)?;
    let dir = shell.locate_dir::<Reading>(&rp)?;
    let region = shell.dynamic.ambient.grants.read_region(shell.baseline());
    let mut entries: Vec<DirEntry> = Vec::new();
    let listing = dir
        .read_dir()
        .map_err(|e| io_err("list-dir", dir.real().as_path(), &e))?;
    // An admitted directory's entries are judged individually.
    for entry in listing.filter(|entry| region.admits(entry)) {
        let stat = match entry.shown_stat() {
            Ok(stat) => stat,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(io_err("list-dir", entry.real().as_path(), e).into()),
        };
        let name = text("list-dir", entry.name().as_os_str().as_ref())?;
        entries.push(DirEntry::of(name, stat));
    }
    entries.sort_by(|a, b| a.name().cmp(b.name()));
    Ok(Value::list(
        entries.into_iter().map(Value::from_datum).collect(),
    ))
}

/// The shell's temp directory, located and authorised for writing: what a
/// fresh temp entry is created inside.
///
/// Refused, before anything is created, unless its real path is UTF-8: the
/// entry is kept and handed back as a string, which a name no string holds
/// would leave naming some other path, and the entry itself unreachable.
fn writable_temp_dir(ctx: &str, shell: &mut Shell) -> Settled<Dir<Writing>> {
    let rp = shell.anchor(&shell.env_overrides().temp_dir());
    let dir = shell.locate_dir::<Writing>(&rp)?;
    crate::path::utf8(dir.real().as_path())
        .map_err(|e| Error::invalid(ctx, InvalidCause::Path((&e).into())))?;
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
) -> Settled<Value> {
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
            Ok(made) => return Ok(Value::string(made)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(operation, subject, &e).with_context(ctx).into()),
        }
    }
}

fn require_rm(ctx: &str, mooring: &Mooring, shell: &mut Shell) -> Settled<()> {
    would_run("rm", mooring, shell).map_err(|refusal| {
        refusal.map_error(|error| {
            error.with_hint(format!(
                "`{ctx}` makes only what it can remove, so it needs `rm`, bundled or on `PATH`, and admitted by the active grant (`` `name rm `` in its `allow: [run: …]`)"
            ))
        })
    })
}

pub(super) fn builtin_temp_dir(
    _args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    require_rm("temp-dir", mooring, shell)?;
    let parent = writable_temp_dir("temp-dir", shell)?;
    temp_dir_in(shell, &parent)
}

pub(super) fn builtin_temp_file(
    _args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    require_rm("temp-file", mooring, shell)?;
    let parent = writable_temp_dir("temp-file", shell)?;
    temp_file_in(shell, &parent)
}

fn temp_dir_in(shell: &mut Shell, parent: &Dir<Writing>) -> Settled<Value> {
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

fn temp_file_in(shell: &mut Shell, parent: &Dir<Writing>) -> Settled<Value> {
    made_in(
        "temp-file",
        IoOperation::CreateFile,
        shell,
        parent,
        |target| {
            let made = shown(target.real().as_path());
            target.create_new(Visibility::Private)?;
            Ok(made)
        },
    )
}

pub(super) fn builtin_glob(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    glob("glob", false, &args[0], shell)
}

/// [`builtin_glob`], whose wildcards match hidden names too.
pub(super) fn builtin_glob_all(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    glob("glob-all", true, &args[0], shell)
}

/// Glob, preserving the pattern's shape: a cwd-relative pattern yields
/// cwd-relative matches, an absolute one absolute matches.
fn glob(who: &'static str, hidden_too: bool, arg: &Value, shell: &mut Shell) -> Settled<Value> {
    let raw = arg.as_str(who)?;
    let refused = |cause| {
        let pattern = raw.into();
        Error::invalid(
            who,
            InvalidCause::Path(PathFailure::Glob { pattern, cause }),
        )
    };
    let glob = Glob::parse(raw).map_err(refused)?.hidden_too(hidden_too);
    if let Some(path) = glob.unmatched_path()
        && (shell.locate_if_admitted::<Reading>(&shell.resolve(path), LeafMode::NoFollow))
            .is_some_and(|located| located.stat().is_some())
    {
        return Err(refused(GlobFailure::PassesOver(path.into())).into());
    }
    let mut hits = Vec::new();
    if let Some(mut walk) = shell.admitted_walk(glob.prefix(), who, |root| glob.walk(root))? {
        while let Some(entry) = walk.next()? {
            let entry = entry.map_err(|e| {
                e.with_hint(
                    "every match is returned, or none: make this readable, or change the \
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
    Ok(Value::list(hits.into_iter().map(Value::string).collect()))
}

/// `path` as the string a builtin returns.
fn text(ctx: &str, path: &Path) -> Settled<String> {
    Ok(to_text(path).map_err(|e| Error::invalid(ctx, InvalidCause::Path((&e).into())))?)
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
pub(super) fn builtin_file_info(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let raw = args[0].as_str("file-info")?;
    let rp = path_of("file-info", &args[0], shell)?;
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
    let name = text("file-info", name.as_ref())?;
    Ok(Value::from_datum(FileInfo::of(name, stat, target)))
}

pub(super) fn builtin_resolve_path(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let s = args[0].as_str("resolve-path")?;
    let rp = path_of("resolve-path", &args[0], shell)?;
    // Not `locate_existing`, to which a path through a file is merely absent.
    let located = shell
        .locate_for::<Reading, Located>(IoOperation::Stat, &rp)
        .map_err(|e| e.with_context("resolve-path"))?;
    if located.stat().is_none() {
        return Err(Error::io(
            IoOperation::Stat,
            IoSubject::Path(quote_native(OsStr::new(s))),
            &io::ErrorKind::NotFound.into(),
        )
        .with_context("resolve-path")
        .into());
    }
    Ok(Value::string(text(
        "resolve-path",
        located.real().as_path(),
    )?))
}

/// Lexical sibling of `resolve-path`: same anchoring, then the lexical fold
/// where `resolve-path` reads the disk, so symlinks stand and the path need
/// not exist — and no grant is asked, since that guard covers a stat this
/// never does.
pub(super) fn builtin_absolute_path(args: &[Value], shell: &Shell) -> Settled<Value> {
    let resolved = path_of("absolute-path", &args[0], shell)?.folded();
    Ok(Value::string(text("absolute-path", resolved.as_path())?))
}

pub(super) fn builtin_abbreviate_home(args: &[Value], shell: &Shell) -> Settled<Value> {
    Ok(Value::string(crate::path::abbreviate_home(
        args[0].as_str("abbreviate-home")?,
        shell.dynamic.ambient.home().as_deref(),
    )))
}

/// A missing object is false. `NoFollow` probes a dangling link itself.
fn fs_probe(
    name: &str,
    args: &[Value],
    shell: &mut Shell,
    leaf: LeafMode,
    probe: impl FnOnce(&Located<Reading>) -> bool,
) -> Settled<Value> {
    let rp = path_of(name, &args[0], shell)?;
    let held = shell.locate_existing::<Reading>(&rp, leaf)?;
    Ok(Value::bool(held.is_some_and(|located| probe(&located))))
}

/// A predicate on the kind the probe stated.
fn is_kind(kind: Kind) -> impl FnOnce(&Located<Reading>) -> bool {
    move |located| located.stat().is_some_and(|stat| stat.kind == kind)
}

pub(super) fn builtin_exists(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    fs_probe("exists", args, shell, LeafMode::NoFollow, |_| true)
}

pub(super) fn builtin_is_file(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    fs_probe(
        "is-file",
        args,
        shell,
        LeafMode::Follow,
        is_kind(Kind::File),
    )
}

pub(super) fn builtin_is_dir(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    fs_probe("is-dir", args, shell, LeafMode::Follow, is_kind(Kind::Dir))
}

pub(super) fn builtin_is_link(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    fs_probe(
        "is-link",
        args,
        shell,
        LeafMode::NoFollow,
        is_kind(Kind::Symlink),
    )
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::PathBuf;

    /// A shell at a fresh directory holding `dirs`, `files`, and `links` from
    /// the first name to the second.
    fn laid(
        dirs: &[&str],
        files: &[&str],
        links: &[(&str, &str)],
    ) -> (tempfile::TempDir, PathBuf, Shell) {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        for dir in dirs {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in files {
            std::fs::write(root.join(file), "").unwrap();
        }
        for (from, to) in links {
            symlink(root.join(to), root.join(from)).unwrap();
        }
        let mut shell = crate::test_helper::core_shell();
        shell.seed_cwd(crate::path::CwdPath::new(root.clone()).unwrap());
        (tmp, root, shell)
    }

    fn writable(shell: &mut Shell, path: &Path) -> Dir<Writing> {
        let Ok(dir) = shell.locate_dir::<Writing>(&shell.anchor(path)) else {
            panic!("a fresh directory is writable");
        };
        dir
    }

    /// The directory is held when it is judged: renamed away since, with a
    /// link put at its name, the entries still land in it, not where its name
    /// leads now.
    #[test]
    fn temp_entries_are_made_in_the_directory_held_not_where_its_name_leads_now() {
        let (_tmp, root, mut shell) = laid(&["held", "elsewhere"], &[], &[]);
        let parent = writable(&mut shell, &root.join("held"));
        std::fs::rename(root.join("held"), root.join("moved")).unwrap();
        symlink(root.join("elsewhere"), root.join("held")).unwrap();

        assert!(temp_dir_in(&mut shell, &parent).is_ok());
        assert!(temp_file_in(&mut shell, &parent).is_ok());

        let count = |dir: &str| std::fs::read_dir(root.join(dir)).unwrap().count();
        assert_eq!((count("moved"), count("elsewhere")), (2, 0));
    }

    /// As `mktemp(1)` makes it, whatever the umask.
    #[test]
    fn temp_entries_are_private_under_a_lax_umask() {
        let (_tmp, root, mut shell) = laid(&[], &[], &[]);
        let parent = writable(&mut shell, &root);
        // SAFETY: `umask` only swaps the process mask, restored below.
        let before = unsafe { libc::umask(0o022) };
        let made = [
            temp_dir_in(&mut shell, &parent),
            temp_file_in(&mut shell, &parent),
        ];
        unsafe { libc::umask(before) };
        let modes = made.map(|made| {
            let made = made.unwrap();
            let meta = std::fs::metadata(made.as_str("test").unwrap()).unwrap();
            meta.permissions().mode() & 0o777
        });
        assert_eq!(modes, [0o700, 0o600]);
    }

    /// A match is named by the names the walk reached it by. `**` names a link
    /// but never passes beneath one; a wildcard that takes a link by its name
    /// does. A name followed by a separator is a directory, or a link to one.
    #[test]
    fn a_glob_names_what_its_pattern_spells() {
        let (_tmp, root, mut shell) = laid(
            &["d"],
            &["f", "d/x.txt"],
            &[("link", "d"), ("dangling", "nowhere")],
        );
        let mut glob = |pattern: &str| -> Vec<String> {
            let found = builtin_glob(&[Value::string(pattern)], &mut shell).unwrap();
            let found = found.as_list("glob").unwrap();
            found.iter().map(ToString::to_string).collect()
        };
        for (pattern, matches) in [
            ("", &[][..]),
            (".", &["."]),
            ("./**", &[".", "d", "d/x.txt", "dangling", "f", "link"]),
            ("**", &["d", "d/x.txt", "dangling", "f", "link"]),
            ("**/*.txt", &["d/x.txt"]),
            ("*/x.txt", &["d/x.txt", "link/x.txt"]),
            ("*/", &["d", "link"]),
            ("f/", &[]),
            ("f/**", &[]),
            ("dangling/", &[]),
            ("dangling", &["dangling"]),
        ] {
            assert_eq!(glob(pattern), matches, "{pattern:?}");
        }
        let through = shown(root.join("link"));
        assert_eq!(
            glob(&format!("{through}/*.txt")),
            [format!("{through}/x.txt")]
        );
    }

    /// A path that the pattern spells and does not match refuses the glob, a
    /// dangling link too; one that a grant withholds is as absent.
    #[test]
    fn a_glob_never_passes_over_a_path_it_spells() {
        use crate::authority::grant::value::{Grant, Side, listed};
        use crate::test_helper::absolute;
        let (_tmp, root, mut shell) = laid(
            &["c[1]", "c1", "h1", "w?"],
            &[
                "c[1]/right",
                "c1/wrong",
                "h1/x",
                "w?/x",
                "[id].tsx",
                "i.tsx",
            ],
            &[("l[1]", "c1"), ("h[1]", "nowhere")],
        );
        let glob = |pattern: &str, shell: &mut Shell| {
            builtin_glob(&[Value::string(pattern)], shell).map(|found| found.to_string())
        };
        let absolute_pattern = format!("{}/c[1]/*", shown(&root));
        for pattern in [
            "c[1]/*",
            "c[1]/",
            "l[1]/*",
            "h[1]",
            "[id].tsx",
            &absolute_pattern,
        ] {
            let Err(crate::shell::runtime::Break::Error(error)) = glob(pattern, &mut shell) else {
                panic!("{pattern} passed over the path it spells")
            };
            assert!(error.to_string().contains("exists"), "{error}");
        }
        for (pattern, matches) in [
            ("{c[1]}/*", "[c1/wrong]"),
            ("{[id].tsx}", "[i.tsx]"),
            ("h[12]/*", "[h1/x]"),
            ("w?/*", "[w?/x]"),
            (&"[a-z]".repeat(60), "[]"),
        ] {
            assert_eq!(glob(pattern, &mut shell).unwrap(), matches, "{pattern}");
        }
        let grant = crate::test_helper::layer(Grant {
            allow: Side {
                read: listed([absolute(&root)]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(root.join("c[1]"))]),
                ..Side::default()
            },
        });
        let withheld = shell.with_layer(grant, |shell| glob("c[1]/*", shell));
        assert_eq!(withheld.unwrap(), "[c1/wrong]");
    }

    /// A head the grant denies is refused, as `list-dir` refuses it, never
    /// read as empty.
    #[test]
    fn a_denied_head_is_refused_not_empty() {
        use crate::authority::grant::value::{Grant, Side, listed};
        use crate::test_helper::absolute;
        let (_tmp, root, mut shell) = laid(&["secret"], &["secret/a.txt"], &[]);
        let grant = crate::test_helper::layer(Grant {
            allow: Side {
                read: listed([absolute(&root)]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(root.join("secret"))]),
                ..Side::default()
            },
        });
        let denied = shell.with_layer(grant, |shell| {
            builtin_glob(&[Value::string("secret/*")], shell)
        });
        assert!(matches!(
            denied,
            Err(crate::shell::runtime::Break::Error(error)) if matches!(error.reason, crate::fact::Reason::Denied(_))
        ));
    }

    #[test]
    fn a_missing_path_is_named_by_the_builtin_that_wanted_it() {
        let (_tmp, _root, mut shell) = laid(&[], &[], &[]);
        let missing = [Value::string("missing")];
        for (stat, name) in [
            (builtin_file_info(&missing, &mut shell), "file-info"),
            (builtin_resolve_path(&missing, &mut shell), "resolve-path"),
        ] {
            let Err(crate::shell::runtime::Break::Error(error)) = stat else {
                panic!("{name} found a missing path")
            };
            let absent = io::ErrorKind::NotFound.into();
            let subject = IoSubject::Path(quote_native(OsStr::new("missing")));
            assert_eq!(error.context(), Some(name));
            assert_eq!(
                error.reason,
                Error::io(IoOperation::Stat, subject, &absent).reason
            );
        }
    }
}
