//! The per-run host scratch, its binding, and its two locks.

use super::{App, RunLock};
use ral_core::data::json::{from_datum_slice, to_datum_vec};
use ral_core::environ::EnvVars;
#[cfg(any(test, feature = "test-util"))]
use ral_core::own::TestDir;
use ral_core::own::{Entry, OwnDir};
use ral_core::path::{
    GuestPath, Kind, LeafMode, NotUtf8, Visibility, XdgKind, join_slash, shown, spelled,
    walk_lenient,
};
use std::convert::Infallible;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

const BINDING: &str = "scratch";
const NAMESPACE_LOCK: &str = ".scratch.lock";
const LOCK_SUFFIX: &str = ".lock";
const RUN_PREFIX: &str = "run-";
const RETIRED_PREFIX: &str = "retired-";

/// The engine reads this environment variable by name.
pub const SCRATCH_VAR: &str = "EXARCH_SCRATCH";

/// The fresh host directory named to the engine under [`SCRATCH_VAR`].
pub struct Scratch {
    spelling: String,
    env: EnvVars,
    #[cfg_attr(
        not(any(test, feature = "test-util")),
        expect(dead_code, reason = "the guard retires scratch on drop")
    )]
    hold: Hold,
}

#[expect(dead_code, reason = "the run variant's guard is used through Drop")]
enum Hold {
    Run(RunHold),
    #[cfg(any(test, feature = "test-util"))]
    Test(TestDir),
}

struct RunHold {
    root: OwnDir,
    item: String,
    lock: Option<File>,
    _run: RunLock,
}

impl Drop for RunHold {
    fn drop(&mut self) {
        let Ok(_namespace) = lock_namespace(&self.root) else {
            return;
        };
        // No directory handle owned by this scratch is open here, even on Windows.
        if retire(&self.root, &self.item).is_ok() {
            drop(self.lock.take());
            let _ = self.root.remove(&lock_name(&self.item));
        }
    }
}

struct Binding {
    root: PathBuf,
    position: PathBuf,
    stem: String,
}

ral_core::record!(Binding {
    root: "root",
    position: "position",
    stem: "stem"
});

impl Scratch {
    /// Make private scratch for `run` and publish its stable binding before founding.
    ///
    /// # Errors
    /// If the cache, scratch, binding or their locks cannot be prepared.
    pub fn found(app: App, run: &OwnDir, lock: RunLock) -> io::Result<Self> {
        let root = cache(app)?.make_dir(BINDING)?;
        let (scratch, stem) = {
            let _namespace = lock_namespace(&root)?;
            let stem = vacant_stem(&root)?;
            let scratch = Self::bind(&root, lock, &stem, false)?;
            (scratch, stem)
        };
        let binding = Binding {
            root: root.path().to_owned(),
            position: root.position().as_path().to_owned(),
            stem,
        };
        run.publish(BINDING, &to_datum_vec(binding), Visibility::Private)?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ScratchBound);
        Ok(scratch)
    }

    /// Retire the bound scratch and make a fresh directory at the same spelling.
    ///
    /// # Errors
    /// If the binding is invalid or has moved, the scratch is in use, or the old
    /// directory cannot be retired (including sharing refusals on Windows).
    pub fn resumed(app: App, run: &OwnDir, lock: RunLock) -> io::Result<Self> {
        let binding = read_binding(app, run)?;
        let root = cache(app)?.make_dir(BINDING)?;
        if root.path().as_os_str() != binding.root.as_os_str()
            || root.position().as_path() != binding.position
        {
            return Err(moved(&binding, root.position().as_path()));
        }
        let _namespace = lock_namespace(&root)?;
        Self::bind(&root, lock, &binding.stem, true)
    }

    /// Validate the binding before provider setup, without creating anything.
    pub(crate) fn check_resume(app: App, run: &OwnDir) -> io::Result<()> {
        read_binding(app, run).map(drop)
    }

    fn bind(root: &OwnDir, run: RunLock, stem: &str, replace: bool) -> io::Result<Self> {
        let item = format!("{RUN_PREFIX}{stem}");
        let path = root.path().join(&item);
        let spelling = ral_core::path::utf8(&path).map_err(non_unicode)?.to_owned();
        let env = scratch_env(&path).map_err(non_unicode)?;
        if replace
            && root
                .try_stat(&item)?
                .is_some_and(|stat| stat.kind != Kind::Dir)
        {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!(
                    "bound scratch {} is not a directory; move the entry aside before resuming",
                    shown(&path)
                ),
            ));
        }
        let lock = lock_item(root, &item)?;
        if replace {
            retire(root, &item).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot retire scratch {}: {error}; close programs holding it and retry",
                        shown(&path)
                    ),
                )
            })?;
        }
        let dir = root.create_dir(&item)?;
        let tmp = dir.create_dir("tmp");
        drop(dir);
        if let Err(error) = tmp {
            if retire(root, &item).is_ok() {
                drop(lock);
                let _ = root.remove(&lock_name(&item));
            }
            return Err(error.into());
        }
        drop(tmp);
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ScratchMade);
        sweep(root, &item);
        Ok(Self {
            spelling,
            env,
            hold: Hold::Run(RunHold {
                root: root.clone(),
                item,
                lock: Some(lock),
                _run: run,
            }),
        })
    }

    /// The environment's exact spelling of the scratch directory.
    pub fn path(&self) -> &Path {
        self.spelling.as_ref()
    }

    /// The scratch path as used by the agent and by grant resolution.
    pub fn spelling(&self) -> &str {
        &self.spelling
    }

    /// The process environment supplied to the engine.
    pub fn env(&self) -> &EnvVars {
        &self.env
    }

    /// An isolated scratch deleted by the test directory's guard.
    ///
    /// # Errors
    /// The directory could not be made, or its name is not Unicode.
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub fn for_test(app: App, tag: &str) -> io::Result<Self> {
        let root = OwnDir::for_test(&format!("{}-{tag}", app.name()))?;
        let dir = root.create_dir(BINDING)?;
        dir.create_dir("tmp")?;
        Ok(Self {
            spelling: ral_core::path::utf8(dir.path())
                .map_err(non_unicode)?
                .to_owned(),
            env: scratch_env(dir.path()).map_err(non_unicode)?,
            hold: Hold::Test(root),
        })
    }

    /// A directory with the same test lifetime, but outside the scratch.
    ///
    /// # Errors
    /// This is not a test scratch, or the directory could not be made.
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub fn test_sibling(&self, name: &str) -> io::Result<OwnDir> {
        let Hold::Test(root) = &self.hold else {
            return Err(io::Error::other("only a test scratch has room beside it"));
        };
        Ok(root.make_dir(name)?)
    }

    /// Install the same environment a root engine's attach receives.
    #[cfg(any(test, feature = "test-util"))]
    pub fn install_into(&self, shell: &mut ral_core::Shell) {
        shell.overlay_env(&self.env);
    }
}

fn non_unicode(error: NotUtf8) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn read_binding(app: App, run: &OwnDir) -> io::Result<Binding> {
    let invalid = |why| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{run}/{BINDING}: {why}"),
        )
    };
    let binding: Binding =
        from_datum_slice(&run.read(BINDING)?).map_err(|error| invalid(error.to_string()))?;
    if !valid_stem(&binding.stem) {
        return Err(invalid(
            "expected a scratch stem of 32 lowercase hex digits".into(),
        ));
    }
    let cache_path = app
        .xdg_dir(XdgKind::Cache)
        .ok_or(ral_core::own::OwnError::NoXdgBaseDir(XdgKind::Cache))?;
    let root = cache_path.join(BINDING);
    if root.as_os_str() != binding.root.as_os_str() {
        return Err(io::Error::other(format!(
            "scratch for {run} was bound under {}, not {}; restore the original XDG cache setting",
            shown(&binding.root),
            shown(&root)
        )));
    }
    let held = OwnDir::xdg_existing(app.name(), XdgKind::Cache)?;
    let position = if let Some(cache) = held {
        match cache.dir(BINDING) {
            Ok(root) => root.position().as_path().to_owned(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                cache.position().as_path().join(BINDING)
            }
            Err(error) => return Err(error.into()),
        }
    } else {
        // The strict walk already found absence. Compare where making it would land.
        let spelling = spelled(&cache_path).map_err(|error| io::Error::other(error.describe()))?;
        walk_lenient(&spelling, LeafMode::Follow)?
            .real()
            .as_path()
            .join(BINDING)
    };
    if position != binding.position {
        return Err(moved(&binding, &position));
    }
    Ok(binding)
}

fn moved(binding: &Binding, position: &Path) -> io::Error {
    io::Error::other(format!(
        "scratch root {} now reaches {}, not {}; restore its original location before resuming",
        shown(&binding.root),
        shown(position),
        shown(&binding.position)
    ))
}

fn cache(app: App) -> io::Result<OwnDir> {
    Ok(OwnDir::xdg_fresh(app.name(), XdgKind::Cache)?)
}

fn lock_name(item: &str) -> String {
    format!("{item}{LOCK_SUFFIX}")
}

fn lock_namespace(root: &OwnDir) -> io::Result<File> {
    let file = root.open_write(NAMESPACE_LOCK)?;
    file.lock().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot lock scratch namespace {root}/{NAMESPACE_LOCK}: {error}"),
        )
    })?;
    Ok(file)
}

fn lock_item(root: &OwnDir, item: &str) -> io::Result<File> {
    let name = lock_name(item);
    let file = root.open_write(&name)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("scratch {root}/{item} is held by another exarch"),
        )),
        Err(TryLockError::Error(error)) => Err(io::Error::new(
            error.kind(),
            format!("cannot lock scratch {root}/{name}: {error}"),
        )),
    }
}

fn valid_stem(stem: &str) -> bool {
    stem.len() == 32 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn random_stem() -> io::Result<String> {
    let mut bits = [0; 16];
    getrandom::fill(&mut bits).map_err(|error| {
        io::Error::other(format!("cannot choose a private scratch name: {error}"))
    })?;
    Ok(format!("{:032x}", u128::from_be_bytes(bits)))
}

fn vacant_stem(root: &OwnDir) -> io::Result<String> {
    loop {
        let stem = random_stem()?;
        let item = format!("{RUN_PREFIX}{stem}");
        if root.try_stat(&item)?.is_none() && root.try_stat(&lock_name(&item))?.is_none() {
            return Ok(stem);
        }
    }
}

fn retire(root: &OwnDir, item: &str) -> io::Result<()> {
    if root.try_stat(item)?.is_none() {
        return Ok(());
    }
    loop {
        let retired = format!("{RETIRED_PREFIX}{}", random_stem()?);
        match root.rename_dir_vacant(item, &retired) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            result => {
                result?;
                #[cfg(any(test, feature = "test-util"))]
                crate::crash::hit(crate::crash::Point::ScratchRetired);
                return Ok(());
            }
        }
    }
}

fn sweep(root: &OwnDir, mine: &str) {
    let Ok(entries) = root.list() else { return };
    for Entry { name, stat } in entries {
        match stat.kind {
            Kind::Dir if name.strip_prefix(RETIRED_PREFIX).is_some_and(valid_stem) => {
                let _ = root.remove(&name);
            }
            Kind::Dir if name != mine && is_item(&name) => sweep_item(root, &name),
            Kind::File => {
                if let Some(item) = name.strip_suffix(LOCK_SUFFIX)
                    && item != mine
                    && is_item(item)
                    && matches!(root.try_stat(item), Ok(None))
                {
                    sweep_item(root, item);
                }
            }
            _ => {}
        }
    }
}

fn is_item(name: &str) -> bool {
    name.strip_prefix(RUN_PREFIX).is_some_and(valid_stem)
}

fn sweep_item(root: &OwnDir, item: &str) {
    let name = lock_name(item);
    let lock = match root.open_update(&name) {
        Ok(file) if file.try_lock().is_ok() => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        _ => return,
    };
    if root.remove(item).is_ok() {
        drop(lock);
        let _ = root.remove(&name);
    }
}

#[derive(Clone, Copy)]
enum Home {
    Dir(&'static str),
    Flag(&'static str, &'static str),
}

impl Home {
    fn value<E>(self, under: impl Fn(&'static str) -> Result<String, E>) -> Result<String, E> {
        match self {
            Self::Dir(sub) => under(sub),
            Self::Flag(prefix, sub) => under(sub).map(|dir| format!("{prefix}{dir}")),
        }
    }
}

const TOOL_HOMES: &[(&str, Home)] = &[
    ("TMPDIR", Home::Dir("tmp")),
    ("XDG_CACHE_HOME", Home::Dir("xdg-cache")),
    ("CARGO_HOME", Home::Dir("cargo")),
    ("GRADLE_USER_HOME", Home::Dir("gradle")),
    ("GOPATH", Home::Dir("go")),
    ("GOMODCACHE", Home::Dir("go/pkg/mod")),
    ("npm_config_cache", Home::Dir("npm-cache")),
    ("GOCACHE", Home::Dir("go-build")),
    ("PIP_CACHE_DIR", Home::Dir("pip")),
    ("POETRY_CACHE_DIR", Home::Dir("poetry")),
    ("pnpm_config_store_dir", Home::Dir("pnpm-store")),
    ("npm_config_store_dir", Home::Dir("pnpm-store")),
    ("BUN_INSTALL_CACHE_DIR", Home::Dir("bun")),
    ("YARN_GLOBAL_FOLDER", Home::Dir("yarn-berry")),
    ("MAVEN_ARGS", Home::Flag("-Dmaven.repo.local=", "maven")),
];

// Force system git: libgit2's SecureTransport handshake requires securityd on macOS.
const CONFINED_TOOL_SETTINGS: &[(&str, &str)] = &[("CARGO_NET_GIT_FETCH_WITH_CLI", "true")];

fn scratch_env(dir: &Path) -> Result<EnvVars, NotUtf8> {
    let text = |path: &Path| ral_core::path::utf8(path).map(str::to_owned);
    env_under(text(dir)?, |sub| text(&join_slash(dir, sub)))
}

/// Tool homes in a guest always use Posix spelling.
pub(crate) fn guest_scratch_env(dir: &GuestPath) -> EnvVars {
    let Ok(env) = env_under(dir.as_str().to_owned(), |sub| {
        Ok::<_, Infallible>(dir.join(sub).as_str().to_owned())
    });
    env
}

fn env_under<E>(
    scratch: String,
    under: impl Fn(&'static str) -> Result<String, E>,
) -> Result<EnvVars, E> {
    let homes = TOOL_HOMES
        .iter()
        .map(|(var, home)| home.value(&under).map(|value| ((*var).to_owned(), value)));
    let settings = CONFINED_TOOL_SETTINGS
        .iter()
        .map(|(var, value)| Ok(((*var).to_owned(), (*value).to_owned())));
    let pairs = std::iter::once(Ok((SCRATCH_VAR.to_owned(), scratch)))
        .chain(homes)
        .chain(settings)
        .collect::<Result<Vec<_>, E>>()?;
    Ok(EnvVars::from_pairs(pairs).expect("scratch names no reserved variable"))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::app::EXARCH;

    #[test]
    fn guest_scratch_env_joins_with_slash_on_every_host() {
        let env = guest_scratch_env(&GuestPath::from_static("/tmp"));
        assert_eq!(
            env.iter().count(),
            1 + TOOL_HOMES.len() + CONFINED_TOOL_SETTINGS.len()
        );
        assert_eq!(env.get(SCRATCH_VAR), Some("/tmp"));
        assert_eq!(env.get("TMPDIR"), Some("/tmp/tmp"));
        assert_eq!(env.get("XDG_CACHE_HOME"), Some("/tmp/xdg-cache"));
        assert_eq!(env.get("GOMODCACHE"), Some("/tmp/go/pkg/mod"));
    }

    #[test]
    fn scratch_variables_override_only_the_environment() {
        let scratch = Scratch::for_test(EXARCH, "scratch-env").unwrap();
        let mut shell = crate::boot::test_shell();
        shell.set_env_var("MAVEN_ARGS", "old").unwrap();
        scratch.install_into(&mut shell);
        for (name, value) in scratch.env() {
            assert_eq!(
                shell.env_var(name).as_deref(),
                Some(value.as_str()),
                "{name}"
            );
            assert!(shell.scope_lookup(name).is_none());
        }
    }

    #[test]
    fn resume_refuses_a_held_item_then_replaces_only_its_stale_scratch() {
        crate::tests::with_xdg_home(
            "app::scratch::tests::resume_refuses_a_held_item_then_replaces_only_its_stale_scratch",
            |home| {
                let run = EXARCH.new_run(home).unwrap();
                let other = EXARCH.new_run(home).unwrap();
                let found =
                    |run| Scratch::found(EXARCH, run, RunLock::try_acquire(run).unwrap()).unwrap();
                let scratch = found(&run);
                let neighbor = found(&other);
                let binding = run.read(BINDING).unwrap();
                let path = scratch.path().to_owned();
                let item = path.file_name().unwrap().to_str().unwrap();
                let root = cache(EXARCH).unwrap().dir(BINDING).unwrap();
                drop(scratch);

                let stale = root.create_dir(item).unwrap();
                let marker = stale
                    .publish("marker", b"crashed owner", Visibility::Private)
                    .unwrap();
                let resume =
                    || Scratch::resumed(EXARCH, &run, RunLock::try_existing(&run).unwrap());
                let held = lock_item(&root, item).unwrap();
                let error = resume().err().expect("resume cannot steal an item lock");
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                assert!(root.dir(item).unwrap().same_directory(&stale));
                assert_eq!(stale.read("marker").unwrap(), b"crashed owner");
                drop(held);
                #[cfg(windows)]
                drop((marker, stale));

                let changed = Scratch::check_resume(crate::app::SYNOD, &run).unwrap_err();
                assert!(
                    changed
                        .to_string()
                        .contains("restore the original XDG cache setting"),
                    "{changed}"
                );
                let resumed = resume().unwrap();
                assert_eq!(resumed.path(), path);
                assert_eq!(run.read(BINDING).unwrap(), binding);
                let fresh = root.dir(item).unwrap();
                #[cfg(unix)]
                {
                    assert!(!fresh.same_directory(&stale));
                    use std::io::Write as _;
                    // A surviving open file is not an alias for the replacement path.
                    (&marker).write_all(b"still writing").unwrap();
                }
                assert_eq!(
                    fresh
                        .list()
                        .unwrap()
                        .into_iter()
                        .map(|entry| entry.name)
                        .collect::<Vec<_>>(),
                    ["tmp"]
                );
                assert!(
                    neighbor.path().is_dir(),
                    "sweep must not disturb a held neighbor"
                );
                assert_eq!(
                    RunLock::try_existing(&run).err().unwrap().kind(),
                    io::ErrorKind::WouldBlock
                );
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn resume_refuses_a_retargeted_cache_before_opening_its_namespace() {
        crate::tests::with_xdg_home(
            "app::scratch::tests::resume_refuses_a_retargeted_cache_before_opening_its_namespace",
            |home| {
                use std::os::unix::fs::symlink;

                let cache = home.join("cache");
                let original = home.join("original");
                let replacement = home.join("replacement");
                std::fs::create_dir(&original).unwrap();
                std::fs::create_dir(&replacement).unwrap();
                symlink(&original, &cache).unwrap();
                let run = EXARCH.new_run(home).unwrap();
                drop(Scratch::found(EXARCH, &run, RunLock::try_acquire(&run).unwrap()).unwrap());
                let binding = run.read(BINDING).unwrap();
                std::fs::rename(&cache, home.join("old-cache-link")).unwrap();
                symlink(&replacement, &cache).unwrap();
                let error = Scratch::resumed(EXARCH, &run, RunLock::try_existing(&run).unwrap())
                    .err()
                    .unwrap();
                assert!(
                    error.to_string().contains("restore its original location"),
                    "{error}"
                );
                assert!(!replacement.join(EXARCH.name()).exists());
                assert_eq!(run.read(BINDING).unwrap(), binding);
                assert!(RunLock::try_existing(&run).is_ok());
            },
        );
    }

    #[test]
    fn drop_retires_under_both_locks_and_sweep_preserves_a_held_item() {
        let run = OwnDir::for_test("scratch-run").unwrap();
        let root = OwnDir::for_test("scratch-root").unwrap();
        let lock = RunLock::try_acquire(&run).unwrap();
        let ns = lock_namespace(&root).unwrap();
        let stem = vacant_stem(&root).unwrap();
        let item = format!("{RUN_PREFIX}{stem}");
        let scratch = Scratch::bind(&root, lock, &stem, false).unwrap();
        sweep(&root, "");
        assert!(root.try_stat(&item).unwrap().is_some());
        assert_eq!(
            lock_item(&root, &item).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(ns);
        drop(scratch);
        assert!(root.try_stat(&item).unwrap().is_none());
        assert!(root.try_stat(&lock_name(&item)).unwrap().is_none());
        assert!(RunLock::try_existing(&run).is_ok());
        let _ns = lock_namespace(&root).unwrap();
        sweep(&root, "");
        assert_eq!(root.list().unwrap().len(), 1);
    }
}
