//! The per-exarchate host scratch, its binding, and its two locks.

use super::{App, ExarchateLock};
use crate::file_lock::FileLock;
use ral_core::data::datum::Datum;
use ral_core::data::json::{from_datum_slice, to_datum_vec};
use ral_core::environ::EnvVars;
#[cfg(any(test, feature = "test-util"))]
use ral_core::own::TestDir;
use ral_core::own::{Entry, OwnDir};
use ral_core::path::{Kind, NotUtf8, Visibility, XdgKind, join_slash, shown};
#[cfg(target_os = "linux")]
use std::fs::File;
use std::fs::TryLockError;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

pub(crate) const BINDING: &str = "scratch";
const NAMESPACE_LOCK: &str = ".scratch.lock";
const LOCK_SUFFIX: &str = ".lock";
const PREFIX: &str = "run-";
const RETIRED_PREFIX: &str = "retired-";

/// The engine reads this environment variable by name.
pub const SCRATCH_VAR: &str = "EXARCH_SCRATCH";

/// The fresh host directory named to the engine under [`SCRATCH_VAR`].
pub struct Scratch {
    spelling: String,
    env: EnvVars,
    hold: Hold,
}

enum Hold {
    Exarchate {
        root: OwnDir,
        item: String,
        lock: Option<FileLock>,
        _exarchate_lock: ExarchateLock,
    },
    #[cfg(any(test, feature = "test-util"))]
    Test(TestDir),
}

// On `Scratch`, not `Hold`, so that `hold` is read in every build.
impl Drop for Scratch {
    fn drop(&mut self) {
        match &mut self.hold {
            Hold::Exarchate {
                root,
                item,
                lock,
                _exarchate_lock: _,
            } => {
                let Ok(_namespace) = lock_namespace(root) else {
                    return;
                };
                // One that was never used goes at once.
                let unused = (root.dir(item)).is_ok_and(|dir| dir.remove_empty("tmp").is_ok())
                    && root.remove_empty(item).is_ok();
                // No directory handle owned by this scratch is open here, even on Windows.
                if unused || retire(root, item).is_ok() {
                    drop(lock.take());
                    let _ = root.remove(&lock_name(item));
                }
            }
            #[cfg(any(test, feature = "test-util"))]
            Hold::Test(_) => {}
        }
    }
}

/// A validated scratch binding, not yet opened.
pub(crate) struct CheckedScratch {
    app: App,
    stem: String,
}

impl CheckedScratch {
    /// Retire the bound scratch and make a fresh directory at the same spelling.
    ///
    /// # Errors
    /// If the scratch is in use, or the old directory cannot be retired
    /// (including sharing refusals on Windows).
    pub(crate) fn open(self, lock: ExarchateLock) -> io::Result<Scratch> {
        let root = cache(self.app)?.make_dir(BINDING)?;
        let _namespace = lock_namespace(&root)?;
        Scratch::bind(&root, lock, &self.stem, true)
    }
}

#[derive(Datum)]
struct Binding {
    root: PathBuf,
    stem: String,
}

impl Scratch {
    /// Make private scratch for `dir` and publish its stable binding before starting.
    ///
    /// # Errors
    /// If the cache, scratch, binding or their locks cannot be prepared.
    pub(crate) fn start(app: App, dir: &OwnDir, lock: ExarchateLock) -> io::Result<Self> {
        let root = cache(app)?.make_dir(BINDING)?;
        let (scratch, stem) = {
            let _namespace = lock_namespace(&root)?;
            let stem = vacant_stem(&root)?;
            let scratch = Self::bind(&root, lock, &stem, false)?;
            (scratch, stem)
        };
        let binding = Binding {
            root: root.path().to_owned(),
            stem,
        };
        dir.write_new(BINDING, &to_datum_vec(binding), Visibility::Private)?;
        crate::crash::hit(crate::crash::Point::ScratchBound);
        Ok(scratch)
    }

    #[cfg(test)]
    /// Validate the bound scratch and make a fresh directory at the same spelling.
    ///
    /// # Errors
    /// If the binding is invalid, the scratch is in use, or the old directory
    /// cannot be retired.
    pub(crate) fn resumed(app: App, dir: &OwnDir, lock: ExarchateLock) -> io::Result<Self> {
        Self::check_resume(app, dir)?.open(lock)
    }

    /// Validate the binding before provider setup, without creating anything.
    pub(crate) fn check_resume(app: App, dir: &OwnDir) -> io::Result<CheckedScratch> {
        let Binding { stem, .. } = read_binding(app, dir)?;
        Ok(CheckedScratch { app, stem })
    }

    fn bind(
        root: &OwnDir,
        exarchate_lock: ExarchateLock,
        stem: &str,
        replace: bool,
    ) -> io::Result<Self> {
        let item = format!("{PREFIX}{stem}");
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
        // Before anything is made, so that a full disk is cleared first, of this one's old one too.
        if let Err(why) = sweep(root, &item) {
            ral_core::errln!("exarch: {why}");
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
        crate::crash::hit(crate::crash::Point::ScratchMade);
        Ok(Self {
            spelling,
            env,
            hold: Hold::Exarchate {
                root: root.clone(),
                item,
                lock: Some(lock),
                _exarchate_lock: exarchate_lock,
            },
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

    /// The environment of an engine whose scratch is `dir` at a place, spelt as Posix.
    #[cfg(any(unix, test))]
    pub(crate) fn remote_env(dir: &ral_core::path::RemotePath) -> EnvVars {
        let Ok(env) = env_under(dir.as_str().to_owned(), |sub| {
            Ok::<_, std::convert::Infallible>(dir.join(sub).as_str().to_owned())
        });
        env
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

/// An exarchate's shared scratch and engine marks at a place.
/// Each keeper shares `lock` and locks its own mark.
#[cfg(target_os = "linux")]
pub(crate) struct SharedScratch {
    root: OwnDir,
    dir: OwnDir,
    lock: File,
}

#[cfg(target_os = "linux")]
impl SharedScratch {
    /// Scratch and marks expire after this long without a keeper.
    const STALE: Duration = Duration::from_hours(30 * 24);

    /// Open or create the shared scratch for `name`.
    pub(crate) fn enter(name: &str) -> io::Result<Self> {
        let root = cache(super::EXARCH)?.make_dir("places")?;
        let _namespace = lock_namespace(&root)?;
        let item = format!("{PREFIX}{name}");
        for Entry { name, stat } in root.list()? {
            if let Some(old) = name.strip_suffix(LOCK_SUFFIX)
                && old != item
                && is_item(old)
                && (stat.mtime.and_then(|then| then.elapsed().ok()))
                    .is_some_and(|age| age > Self::STALE)
            {
                let _ = sweep_item(&root, old);
            }
        }
        let lock = root.open_write(&lock_name(&item))?;
        // Whoever takes it alone holds the namespace too.
        lock.try_lock_shared()?;
        let shared_scratch = Self {
            dir: root.make_dir(&item)?,
            root,
            lock,
        };
        shared_scratch.touch();
        Ok(shared_scratch)
    }

    /// The exarchate's scratch, made if there is none, and whether this call made it.
    pub(crate) fn scratch(&self) -> io::Result<(String, bool)> {
        let (scratch, made) = match self.dir.create_dir(BINDING) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (self.dir.dir(BINDING)?, false),
            made => (made?, true),
        };
        scratch.make_dir("tmp")?;
        let path = ral_core::path::utf8(scratch.path()).map_err(non_unicode)?;
        Ok((path.to_owned(), made))
    }

    /// A new mark for the engine `id`, locked for as long as this process lives. An id is used
    /// once.
    pub(crate) fn claim(&self, id: &str) -> io::Result<File> {
        self.dir.write_new(id, b"", Visibility::Secret)?;
        let mark = self.dir.open_update(id)?;
        rustix::fs::fcntl_lock(&mark, rustix::fs::FlockOperation::NonBlockingLockExclusive)?;
        Ok(mark)
    }

    /// The mark of the engine `id`.
    pub(crate) fn mark(&self, id: &str) -> io::Result<File> {
        Ok(self.dir.open_update(id)?)
    }

    /// Record the latest use of the shared scratch.
    pub(crate) fn touch(&self) {
        let _ = self.lock.set_modified(std::time::SystemTime::now());
    }

    /// Clear the scratch as soon as no keeper of the exarchate is here, and not at all if that
    /// takes longer than `patience`. The marks stay.
    pub(crate) fn clear(self, patience: Duration) {
        let deadline = Instant::now() + patience;
        loop {
            let Ok(namespace) = lock_namespace(&self.root) else {
                return;
            };
            if self.lock.try_lock().is_ok() {
                let _ = self.dir.remove(BINDING);
                // Before the namespace, so that nobody who enters meets it.
                drop(self);
                return;
            }
            drop(namespace);
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn non_unicode(error: NotUtf8) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn read_binding(app: App, dir: &OwnDir) -> io::Result<Binding> {
    let invalid = |why| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{dir}/{BINDING}: {why}"),
        )
    };
    let binding: Binding =
        from_datum_slice(&dir.read(BINDING)?).map_err(|error| invalid(error.to_string()))?;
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
            "scratch for {dir} was bound under {}, not {}; restore the original XDG cache setting",
            shown(&binding.root),
            shown(&root)
        )));
    }
    Ok(binding)
}

fn cache(app: App) -> io::Result<OwnDir> {
    Ok(OwnDir::xdg_fresh(app.name(), XdgKind::Cache)?)
}

fn lock_name(item: &str) -> String {
    format!("{item}{LOCK_SUFFIX}")
}

fn lock_namespace(root: &OwnDir) -> io::Result<FileLock> {
    // Its holder may be deleting gigabytes of a dead exarchate's caches.
    let limit = Duration::from_mins(1);
    FileLock::within(limit, root.open_write(NAMESPACE_LOCK)?).map_err(|error| match error {
        TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "another exarch is still clearing old scratch directories, or a program holds \
                 {root}/{NAMESPACE_LOCK}: try again in a while, or close it"
            ),
        ),
        TryLockError::Error(error) => io::Error::new(
            error.kind(),
            format!("cannot lock scratch namespace {root}/{NAMESPACE_LOCK}: {error}"),
        ),
    })
}

fn lock_item(root: &OwnDir, item: &str) -> io::Result<FileLock> {
    let name = lock_name(item);
    match FileLock::attempt(root.open_write(&name)?) {
        Ok(lock) => Ok(lock),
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

pub(crate) fn valid_stem(stem: &str) -> bool {
    stem.len() == 32 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn random_stem() -> io::Result<String> {
    let mut bits = [0; 16];
    getrandom::fill(&mut bits).map_err(|error| {
        io::Error::other(format!("cannot choose a private scratch name: {error}"))
    })?;
    Ok(format!("{:032x}", u128::from_be_bytes(bits)))
}

fn vacant_stem(root: &OwnDir) -> io::Result<String> {
    loop {
        let stem = random_stem()?;
        let item = format!("{PREFIX}{stem}");
        if root.try_stat(&item)?.is_none() && root.try_stat(&lock_name(&item))?.is_none() {
            return Ok(stem);
        }
    }
}

fn retire(root: &OwnDir, item: &str) -> io::Result<()> {
    if root.try_stat(item)?.is_none() {
        return Ok(());
    }
    // Under the namespace's lock nobody has this name.
    root.rename(item, &format!("{RETIRED_PREFIX}{}", random_stem()?))?;
    crate::crash::hit(crate::crash::Point::ScratchRetired);
    Ok(())
}

/// Remove what `app`'s dead exarchates left in their scratch, or say why some of it is still there.
pub(crate) fn sweep_dead(app: App) -> io::Result<Result<(), String>> {
    let root = cache(app)?.make_dir(BINDING)?;
    let _namespace = lock_namespace(&root)?;
    Ok(sweep(&root, ""))
}

/// Remove all that no exarchate holds, but for `mine`, or say what the first of the rest is, and
/// why.
fn sweep(root: &OwnDir, mine: &str) -> Result<(), String> {
    let mut swept = Ok(());
    for Entry { name, stat } in root.list().map_err(|why| why.to_string())? {
        let removed = match stat.kind {
            Kind::Dir if name.strip_prefix(RETIRED_PREFIX).is_some_and(valid_stem) => {
                root.remove(&name).map_err(io::Error::from)
            }
            Kind::Dir if name != mine && is_item(&name) => sweep_item(root, &name),
            Kind::File => match name.strip_suffix(LOCK_SUFFIX) {
                Some(item)
                    if item != mine && is_item(item) && matches!(root.try_stat(item), Ok(None)) =>
                {
                    sweep_item(root, item)
                }
                _ => Ok(()),
            },
            _ => Ok(()),
        };
        swept = swept.and(removed);
    }
    swept.map_err(|why| {
        format!(
            "scratch of an exarchate that is over is still there, until a later start can remove \
             it: {why}"
        )
    })
}

fn is_item(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(valid_stem)
}

/// Remove `item`, unless an exarchate holds it, and then its lock.
fn sweep_item(root: &OwnDir, item: &str) -> io::Result<()> {
    let name = lock_name(item);
    let lock = match root.open_update(&name) {
        Ok(file) => match FileLock::attempt(file) {
            Ok(lock) => Some(lock),
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Error(why)) => return Err(why),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    root.remove(item)?;
    drop(lock);
    Ok(root.remove(&name)?)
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
    ("TMP", Home::Dir("tmp")),
    ("TEMP", Home::Dir("tmp")),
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
    use ral_core::path::RemotePath;

    #[test]
    fn remote_env_joins_with_slash_on_every_host() {
        let env = Scratch::remote_env(&RemotePath::from_static("/tmp"));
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
        for (name, value) in scratch.env().iter() {
            let name = &*name.0;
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
                let dir = EXARCH.new_dir(home).unwrap().0;
                let other = EXARCH.new_dir(home).unwrap().0;
                let start = |dir| {
                    Scratch::start(EXARCH, dir, ExarchateLock::try_acquire(dir).unwrap()).unwrap()
                };
                let scratch = start(&dir);
                let neighbor = start(&other);
                let binding = dir.read(BINDING).unwrap();
                let path = scratch.path().to_owned();
                let item = path.file_name().unwrap().to_str().unwrap();
                let root = cache(EXARCH).unwrap().dir(BINDING).unwrap();
                drop(scratch);

                let stale = root.create_dir(item).unwrap();
                let marker = stale
                    .write_new("marker", b"crashed owner", Visibility::Private)
                    .unwrap();
                let resume =
                    || Scratch::resumed(EXARCH, &dir, ExarchateLock::try_existing(&dir).unwrap());
                let held = lock_item(&root, item).unwrap();
                let error = resume().err().expect("resume cannot steal an item lock");
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                assert!(root.dir(item).unwrap().same_directory(&stale));
                assert_eq!(stale.read("marker").unwrap(), b"crashed owner");
                drop(held);
                #[cfg(windows)]
                drop((marker, stale));

                let changed = Scratch::check_resume(crate::app::SYNOD, &dir)
                    .err()
                    .expect("another app's cache is not this binding's");
                assert!(
                    changed
                        .to_string()
                        .contains("restore the original XDG cache setting"),
                    "{changed}"
                );
                let resumed = resume().unwrap();
                assert_eq!(resumed.path(), path);
                assert_eq!(dir.read(BINDING).unwrap(), binding);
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
                    ExarchateLock::try_existing(&dir).err().unwrap().kind(),
                    io::ErrorKind::WouldBlock
                );
            },
        );
    }

    #[test]
    fn drop_retires_under_both_locks_and_sweep_preserves_a_held_item() {
        let dir = OwnDir::for_test("scratch-exarchate").unwrap();
        let root = OwnDir::for_test("scratch-root").unwrap();
        let lock = ExarchateLock::try_acquire(&dir).unwrap();
        let ns = lock_namespace(&root).unwrap();
        let stem = vacant_stem(&root).unwrap();
        let item = format!("{PREFIX}{stem}");
        let scratch = Scratch::bind(&root, lock, &stem, false).unwrap();
        sweep(&root, "").unwrap();
        assert!(root.try_stat(&item).unwrap().is_some());
        assert_eq!(
            lock_item(&root, &item).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(ns);
        drop(scratch);
        assert!(root.try_stat(&item).unwrap().is_none());
        assert!(root.try_stat(&lock_name(&item)).unwrap().is_none());
        ExarchateLock::try_existing(&dir).unwrap();
        let _ns = lock_namespace(&root).unwrap();
        sweep(&root, "").unwrap();
        assert_eq!(root.list().unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_sweep_clears_a_read_only_cache_and_names_what_it_cannot_remove() {
        use std::os::unix::fs::PermissionsExt;
        let root = OwnDir::for_test("scratch-shut").unwrap();
        let shut = |dir: &Path, mode| {
            std::fs::set_permissions(dir, PermissionsExt::from_mode(mode)).unwrap();
        };
        let retired = |stem: &str| {
            let retired = root
                .path()
                .join(format!("{RETIRED_PREFIX}{}", stem.repeat(32)));
            let module = retired.join("go/pkg/mod/example.com");
            std::fs::create_dir_all(&module).unwrap();
            std::fs::write(module.join("go.mod"), "module").unwrap();
            shut(&module, 0o555);
            retired
        };
        let cache = retired("a");
        sweep(&root, "").unwrap();
        assert!(!cache.exists());

        if rustix::process::geteuid().is_root() {
            return;
        }
        let stuck = retired("b");
        shut(root.path(), 0o555);
        let why = sweep(&root, "").unwrap_err();
        shut(root.path(), 0o755);
        assert!(why.contains(&stuck.display().to_string()), "{why}");
        sweep(&root, "").unwrap();
        assert!(!stuck.exists());
    }
}
