//! One guest session for every front-end: folder admission, boot media, and the machine.
//!
//! The factory and its reapers share the machine until the host has joined every agent; folder
//! changes, engine dials and reaps share its lock.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use crate::app::{App, SCRATCH_VAR};
use crate::failure::{EngineFactoryFailure, FactoryBackend};
use crate::host::{
    Dialled, Engine, EngineLost, Factory, Files, Ground, Host, LaunchConfig, LaunchEngine,
    LocationError, ReapRefusal, Reaper, Stage, undialled,
};
use crate::provider::Provider;
use crate::record::{AgentId, PostId, Proof, SharedFolder};
use crate::site::{Silent, site};
use guest_abi::init::{
    Answer, HOST_REAP_TIMEOUT, NotReaped, ReadError, Request, Serial, read_answer, write_request,
};
use netgate::Gate;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::Ungoverned;
use ral_core::carrier::Disconnect;
use ral_core::egress::NetPolicy;
use ral_core::environ::EnvVars;
use ral_core::own::OwnDir;
use ral_core::path::{
    FarPath, Met, RealPath, XdgKind, shown, spelled, to_text, walk_dir, whereabouts,
};
use ral_core::process::Scope;
use ral_core::protocol::channel::{Liveness, WireStream};
use ral_core::protocol::{EngineSpec, FreshSession, Origin};
use ral_core::sync::LockExt;
use vm_manager::{
    BootMedia, Booted, DialBackend, DialError, FolderName, GuestConsole, Hypervisor, MAX_FOLDERS,
    Machine, MountError, RootfsFlavor, Share, Survivors, UnmountError, Withdrawn, media,
};

/// The media `app` boots a `flavor` guest from, found beside this executable and unpacked into
/// `app`'s cache only when a backend asks for them.
///
/// # Errors
/// Fails if this executable or `app`'s cache cannot be located.
pub fn boot_media(app: App, flavor: RootfsFlavor) -> Result<BootMedia, String> {
    let exe = own_exe(app)?;
    let cache = app
        .own(XdgKind::Cache)
        .map_err(|cause| format!("{} could not open its boot cache: {cause}", app.name()))?
        .path()
        .join("boot");
    Ok(Box::new(move || media::locate(&exe, flavor)?.ready(&cache)))
}

/// Whether this host can run `app`'s `flavor` machine, without inflating or hashing its image.
///
/// # Errors
/// Why it cannot, worded for the person choosing where to run.
pub fn available(app: App, flavor: RootfsFlavor) -> Result<(), String> {
    vm_manager::available(&own_exe(app)?, flavor)
        .map_err(|e| e.worded(|path| shown(path)).to_string())
}

fn own_exe(app: App) -> Result<std::path::PathBuf, String> {
    std::env::current_exe().map_err(|cause| {
        format!(
            "{} could not locate its own executable, beside which its virtual-machine image is \
             installed: {cause}",
            app.name()
        )
    })
}

/// A host folder admitted for sharing: symlink-resolved, a directory the user could list when
/// admitted, and not a whole disk.
#[derive(Debug)]
pub struct Folder {
    root: RealPath,
}

impl Folder {
    /// Resolve `path` at selection; the machine checks again at mount, since the folder may go.
    ///
    /// # Errors
    /// Refuses a missing or unopenable path, a single file, a disk's root, a folder the user
    /// cannot list, and one that meets what the apps keep.
    pub fn admit(path: &Path) -> Result<Self, String> {
        Self::admit_where(path, |_| Ok(()))
    }

    /// [`Self::admit`], of a root that `house` too admits.
    ///
    /// # Errors
    /// `house`'s, before what the apps keep is looked at.
    pub fn admit_where(
        path: &Path,
        house: impl FnOnce(&RealPath) -> Result<(), String>,
    ) -> Result<Self, String> {
        let shown = shown(path);
        let dir = walk_dir(&spelled(path).map_err(|error| error.to_string())?).map_err(
            |e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    format!(
                        "There is nothing at {shown}. Check the name, or choose the folder again."
                    )
                }
                std::io::ErrorKind::PermissionDenied => format!(
                    "This computer will not let you open {shown}. Ask whoever administers this \
                 computer for access to it, or choose a folder you can open yourself."
                ),
                std::io::ErrorKind::NotADirectory => format!(
                    "{shown} is a single file, not a folder. Choose the folder that holds it; \
                 everything inside that folder is shared."
                ),
                _ => format!("{shown} could not be opened: {e}. Choose another folder."),
            },
        )?;
        let root = dir.real().clone();
        let _ = to_text(root.as_path()).map_err(|_| {
            format!(
                "The path of {root} is not written in Unicode, so it cannot be recorded. Rename \
                 the folder, or choose another."
            )
        })?;
        if root.is_root() {
            return Err(if cfg!(windows) {
                format!(
                    "{root} is a whole drive: every file on it. Choose the one folder to work on."
                )
            } else {
                format!(
                    "{root} is the whole disk: every file on this computer. Choose the one \
                     folder to work on."
                )
            });
        }
        // Before a grant exists, test the user's own permission to list the folder.
        site!(Silent::SharedFolder, Ungoverned::read(dir))
            .read_dir()
            .map_err(|e| {
                format!(
                    "You cannot see what is inside {root} ({e}). Ask whoever administers this \
                     computer whether you have permission to open this folder."
                )
            })?;
        house(&root)?;
        clear_of_apps(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &RealPath {
        &self.root
    }

    /// Refuse a root that equals, contains or lies inside a shared one, under every spelling.
    /// Load-bearing for authority: no component of this root's path is then writable by the
    /// guest when the hypervisor opens it by path.
    ///
    /// # Errors
    /// Names the shared folder this one meets, and how.
    pub fn clear_of<'a>(
        &self,
        shared: impl IntoIterator<Item = (&'a FolderName, &'a Self)>,
    ) -> Result<(), String> {
        let new = &self.root;
        shared.into_iter().try_for_each(|(name, other)| {
            let old = &other.root;
            let (inside, around) = (old.contains_folded(new), new.contains_folded(old));
            let name = name.as_str();
            match (inside, around) {
                (false, false) => Ok(()),
                (true, true) => Err(format!(
                    "`{new}` is already shared, as \u{201c}{name}\u{201d}. A folder is shared \
                     once."
                )),
                (true, false) => Err(format!(
                    "`{new}` lies inside `{old}`, which is already shared as \
                     \u{201c}{name}\u{201d}, so the assistant can already reach it there. To \
                     share it on its own, stop sharing \u{201c}{name}\u{201d} first."
                )),
                (false, true) => Err(format!(
                    "`{new}` holds `{old}`, which is already shared as \u{201c}{name}\u{201d}; \
                     shared folders may not hold one another. Stop sharing \
                     \u{201c}{name}\u{201d} first, or choose a folder beside it."
                )),
            }
        })
    }

    /// Whether either root equals or lies inside the other, under every spelling.
    pub fn meets(&self, other: &Self) -> bool {
        self.root.overlaps_folded(&other.root)
    }

    /// This root's leaf, at most `NAME_BASE` bytes, then ` 2`, ` 3`, … until it is not `taken`.
    ///
    /// # Panics
    /// Never: the leaf is made one path component, and `taken` cannot hold every candidate.
    pub fn mint(&self, taken: &[&FolderName]) -> FolderName {
        let leaf = ral_core::path::file_name(self.root.as_path())
            .map(|leaf| shown(leaf).replace(|c: char| c.is_control() || c == '/', " "))
            .filter(|leaf| !matches!(leaf.trim(), "" | "." | ".."))
            .unwrap_or_else(|| "folder".to_owned());
        let base = &leaf[..leaf.floor_char_boundary(NAME_BASE)];
        (1..=taken.len() + 1)
            .map(|n| match n {
                1 => base.to_owned(),
                n => format!("{base} {n}"),
            })
            .map(|text| {
                FolderName::new(text).expect(
                    "a non-empty leaf without controls or `/`, under 256 bytes, is one component",
                )
            })
            .find(|name| !taken.contains(&name))
            .expect("of these distinct names, the taken ones leave one")
    }
}

/// Refuse a root that meets the logs, settings or keys of an app, whatever the access: they decide
/// what later agents may do.
fn clear_of_apps(root: &RealPath) -> Result<(), String> {
    let kept = |app: &App| [XdgKind::State, XdgKind::Config].map(|kind| app.xdg_dir(kind));
    for dir in crate::app::APPS.iter().flat_map(kept).flatten() {
        let at = whereabouts(&dir).map_err(|why| {
            format!(
                "{root} was not shared: {}, where logs, settings and keys are kept, could not be \
                 looked up: {why}.",
                shown(&dir)
            )
        })?;
        let (how, instead) = match at.met_by(root) {
            None => continue,
            Some(Met::Within) => ("lies in", "Choose the folder to work on, outside it."),
            Some(Met::Around) => ("holds", "Choose the one folder in it to work on."),
        };
        return Err(format!(
            "{root} {how} {}, where logs, settings and keys are kept, which no agent may reach. \
             {instead}",
            shown(&dir)
        ));
    }
    Ok(())
}

/// One sharing of a folder, from its addition to its withdrawal.
#[derive(Debug)]
pub struct Tenure {
    pub name: FolderName,
    pub folder: Folder,
    read_only: bool,
    /// `None` while it is shared.
    pub withdrawn: Option<Proof>,
}

impl Tenure {
    #[must_use]
    pub fn new(name: FolderName, folder: Folder, read_only: bool) -> Self {
        Self {
            name,
            folder,
            read_only,
            withdrawn: None,
        }
    }

    /// Of the writable folder `dir`, as a start makes it.
    ///
    /// # Panics
    /// If `dir` cannot be shared.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn for_test(dir: &Path) -> Self {
        let folder = Folder::admit(dir).expect("an admissible folder");
        Self::new(folder.mint(&[]), folder, false)
    }

    pub fn shared(&self) -> bool {
        self.withdrawn.is_none()
    }

    #[must_use]
    pub fn share(&self) -> Share {
        Share {
            folder: self.folder.root().as_path().to_path_buf(),
            read_only: self.read_only,
        }
    }

    /// Admission has seen that the path is text, so the log has it exactly.
    #[must_use]
    pub fn recorded(&self) -> SharedFolder {
        SharedFolder {
            name: self.name.as_str().to_owned(),
            folder: self.folder.root().to_string(),
            read_only: self.read_only,
            withdrawn: self.withdrawn,
        }
    }
}

pub type Shared = BTreeMap<FolderName, Share>;

#[must_use]
pub fn shared_of(tenures: &[Tenure]) -> Shared {
    (tenures.iter())
        .filter(|tenure| tenure.shared())
        .map(|tenure| (tenure.name.clone(), tenure.share()))
        .collect()
}

/// Room for a ` n` suffix within a folder name's 255 bytes.
const NAME_BASE: usize = 200;

/// Refuses `count` folders shared at once when a machine shares fewer.
///
/// # Errors
/// When `count` exceeds [`MAX_FOLDERS`].
pub fn room_for(count: usize) -> Result<(), String> {
    if count <= MAX_FOLDERS {
        return Ok(());
    }
    let full = vm_manager::Error::TooManyFolders { max: MAX_FOLDERS };
    Err(format!(
        "Nothing was shared: {}.",
        full.worded(|path| shown(path))
    ))
}

/// The folders a session opens with, in `chosen` order: each admitted by `admit`, clear of those
/// before it, named apart from them, and read-only where chosen so or wherever `read_only`.
///
/// # Errors
/// Refuses more than a machine shares, and the first folder `admit` or [`Folder::clear_of`]
/// refuses.
pub fn opening_folders<'a>(
    chosen: impl IntoIterator<Item = (&'a Path, bool), IntoIter: ExactSizeIterator>,
    admit: impl Fn(&Path) -> Result<Folder, String>,
    read_only: bool,
) -> Result<Vec<Tenure>, String> {
    let chosen = chosen.into_iter();
    room_for(chosen.len())?;
    let mut admitted: Vec<Tenure> = Vec::with_capacity(chosen.len());
    for (path, chosen_read_only) in chosen {
        let folder = admit(path)?;
        folder.clear_of(admitted.iter().map(|a| (&a.name, &a.folder)))?;
        let name = folder.mint(&admitted.iter().map(|a| &a.name).collect::<Vec<_>>());
        admitted.push(Tenure::new(name, folder, chosen_read_only || read_only));
    }
    Ok(admitted)
}

const PROLOGUE_TIMEOUT: Duration = Duration::from_secs(5);

impl From<NotReaped> for ReapRefusal {
    fn from(refusal: NotReaped) -> Self {
        match refusal {
            NotReaped::Unknown(serial) => Self::Unknown(serial.0),
            NotReaped::TimedOut => Self::TimedOut,
            NotReaped::Remnants(why) => Self::Remnants(why),
        }
    }
}

fn read_prologue(mut stream: WireStream) -> Result<(WireStream, Serial), LocationError> {
    let mut read = || -> std::io::Result<Serial> {
        stream.set_read_timeout(Some(PROLOGUE_TIMEOUT))?;
        let serial = Serial::read_prologue(&mut stream)?;
        stream.set_read_timeout(None)?;
        Ok(serial)
    };
    let serial = read().map_err(|e| LocationError::Prologue(ral_core::io::failure(&e)))?;
    Ok((stream, serial))
}

#[derive(Clone)]
pub struct Mounts(Arc<Mutex<Box<dyn Machine>>>);

impl Mounts {
    /// # Errors
    /// The machine's refusal, or its end.
    pub fn mount(&self, name: &FolderName, share: &Share) -> Result<(), MountError> {
        self.0.lock_ignore_poison().mount(name, share)
    }

    /// # Errors
    /// The commands that may hold the folder, the machine's refusal, or its end.
    pub fn unmount(
        &self,
        name: &FolderName,
        survivors: Survivors,
    ) -> Result<Withdrawn, UnmountError> {
        self.0.lock_ignore_poison().unmount(name, survivors)
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Mounts {
    /// Of a machine that runs nothing, for which the two answer.
    pub fn for_test(
        mount: impl FnMut(&FolderName) -> Result<(), MountError> + Send + 'static,
        unmount: impl FnMut(&FolderName, Survivors) -> Result<Withdrawn, UnmountError> + Send + 'static,
    ) -> Self {
        struct Answers<M, U>(M, U);

        impl<M, U> Machine for Answers<M, U>
        where
            M: FnMut(&FolderName) -> Result<(), MountError> + Send,
            U: FnMut(&FolderName, Survivors) -> Result<Withdrawn, UnmountError> + Send,
        {
            fn dial_engine(&self) -> Result<vm_manager::Socket, DialError> {
                Err(DialError::MachineThreadStopped)
            }
            fn connect_guest(&self, port: u32) -> Result<vm_manager::Socket, DialError> {
                Err(DialError::Unanswered { port })
            }
            fn console(&self) -> GuestConsole {
                GuestConsole::Unkept
            }
            fn mount(&mut self, name: &FolderName, _: &Share) -> Result<(), MountError> {
                (self.0)(name)
            }
            fn unmount(
                &mut self,
                name: &FolderName,
                survivors: Survivors,
            ) -> Result<Withdrawn, UnmountError> {
                (self.1)(name, survivors)
            }
            fn shutdown(self: Box<Self>) -> Result<(), vm_manager::Error> {
                Ok(())
            }
        }

        Self(Arc::new(Mutex::new(Box::new(Answers(mount, unmount)))))
    }
}

/// Every reaper shares the machine, so it outlives every engine it made.
struct MachineFactory {
    machine: Arc<Mutex<Box<dyn Machine>>>,
    console: Once,
    /// The engine that the machine booted with.
    first: Mutex<Option<(WireStream, Serial)>>,
}

impl MachineFactory {
    fn new(machine: Box<dyn Machine>) -> Arc<Self> {
        Arc::new(Self {
            machine: Arc::new(Mutex::new(machine)),
            console: Once::new(),
            first: Mutex::default(),
        })
    }
}

struct GuestReaper {
    machine: Arc<Mutex<Box<dyn Machine>>>,
    serial: Serial,
}

impl Reaper for GuestReaper {
    fn reap(&self, _within: Option<&Scope>) -> Result<(), LocationError> {
        let raw = self
            .machine
            .lock_ignore_poison()
            .connect_guest(guest_abi::ports::INIT)
            .map_err(|e| LocationError::Dial(dial_failure(e)))?;
        let mut stream = WireStream::from(raw);
        let timeout = Some(HOST_REAP_TIMEOUT);
        stream
            .set_read_timeout(timeout)
            .and_then(|()| stream.set_write_timeout(timeout))
            .map_err(|e| LocationError::InitIo(ral_core::io::failure(&e)))?;
        write_request(&mut stream, &Request::Reap(self.serial)).map_err(init_packet_error)?;
        match read_answer(&mut stream).map_err(init_read_error)? {
            Answer::Reaped => Ok(()),
            Answer::NotReaped(why) => Err(LocationError::NotReaped(why.into())),
        }
    }
}

fn init_packet_error(err: guest_abi::packet::Error) -> LocationError {
    match err {
        guest_abi::packet::Error::Io(err) => LocationError::InitIo(ral_core::io::failure(&err)),
        err @ (guest_abi::packet::Error::Empty | guest_abi::packet::Error::Oversize { .. }) => {
            LocationError::InitProtocol(err.to_string())
        }
    }
}

fn init_read_error(err: ReadError) -> LocationError {
    match err {
        ReadError::Frame(err) => init_packet_error(err),
        ReadError::Malformed(why) => LocationError::InitProtocol(why),
    }
}

impl MachineFactory {
    /// Give the engine that the machine booted with, and then others.
    fn dial(&self) -> Result<Dialled, LocationError> {
        let first = self.first.lock_ignore_poison().take();
        let (stream, serial) = first.map_or_else(|| self.connect(), Ok)?;
        Ok(Dialled {
            stream,
            liveness: Liveness::default(),
            reaper: Box::new(GuestReaper {
                machine: Arc::clone(&self.machine),
                serial,
            }),
        })
    }

    fn connect(&self) -> Result<(WireStream, Serial), LocationError> {
        let raw = self
            .machine
            .lock_ignore_poison()
            .dial_engine()
            .map_err(|e| LocationError::Dial(dial_failure(e)))?;
        read_prologue(WireStream::from(raw))
    }
}

impl Factory for MachineFactory {
    fn make(&self, origin: Origin, within: Option<&Scope>) -> Result<Engine, Disconnect> {
        self.dial()
            .map_err(|cause| undialled(cause, &origin))?
            .attach(origin, within)
    }

    fn files(&self) -> Files<'_> {
        Files::Gone
    }

    /// Appends the guest's console to the run's `engine.log`, headed by `lost`, for the first
    /// loss only: one machine has one console, and each loss would append all of it again.
    fn lost(&self, lost: &EngineLost) {
        self.console.call_once(|| {
            let console = self.machine.lock_ignore_poison().console();
            capture(lost.run_dir(), &lost.logged(), &console);
        });
    }
}

fn dial_failure(error: DialError) -> EngineFactoryFailure {
    match error {
        DialError::MachineThreadStopped => EngineFactoryFailure::MachineThreadStopped,
        DialError::MissingSocketDevice => EngineFactoryFailure::MissingSocketDevice,
        DialError::NonVirtioSocketDevice => EngineFactoryFailure::NonVirtioSocketDevice,
        DialError::CompletionWithoutResult => EngineFactoryFailure::CompletionWithoutResult,
        DialError::TimedOut { port, within } => EngineFactoryFailure::DialTimedOut { port, within },
        DialError::WaitDisconnected { port } => EngineFactoryFailure::DialWaitDisconnected(port),
        DialError::Unanswered { port } => EngineFactoryFailure::DialUnanswered(port),
        DialError::Platform {
            backend,
            domain,
            code,
            detail,
        } => EngineFactoryFailure::Platform {
            backend: factory_backend(backend),
            domain,
            code,
            detail,
        },
        DialError::Io(error) => EngineFactoryFailure::Io(ral_core::io::failure(&error)),
    }
}

fn factory_backend(backend: DialBackend) -> FactoryBackend {
    match backend {
        DialBackend::OpenVmm => FactoryBackend::OpenVmm,
        DialBackend::Virtualization => FactoryBackend::Virtualization,
    }
}

/// A root engine's fresh attach parameters, with its ceiling for the guest to resolve.
#[must_use]
pub fn root_engine(ceiling: Grant) -> (EngineSpec, FreshSession) {
    (
        EngineSpec::new(crate::shell_eval::builtins::ENGINE_TAG),
        root_session(ceiling),
    )
}

fn root_session(ceiling: Grant) -> FreshSession {
    LaunchEngine::far_session(
        FarPath::from_static(guest_abi::layout::WORK),
        root_env(),
        ceiling,
    )
}

/// `HOME` lies in the scratch here, so no tool's home is moved.
pub(crate) fn root_env() -> EnvVars {
    EnvVars::from_pairs([(SCRATCH_VAR, guest_abi::layout::SCRATCH)])
        .expect("scratch names no reserved variable")
}

/// Boots `app`'s machine, whose tunnels `policy` judges into `app`'s network audit ledger.
///
/// # Errors
/// Why the ledger could not be opened, or why the backend refused to boot.
pub fn boot(
    app: App,
    hypervisor: &dyn Hypervisor,
    policy: NetPolicy,
) -> Result<(Booted, Gate), String> {
    let audit = app
        .own(XdgKind::State)
        .and_then(netgate::AuditLog::open)
        .map_err(|e| format!("could not open the network audit ledger: {e}"))?;
    let net = netgate::Config {
        policy: Arc::new(policy),
        audit,
        dialer: Arc::new(netgate::System),
    };
    boot_with(hypervisor, net).map_err(|e| {
        format!(
            "could not start a machine: {}",
            e.worded(|path| shown(path))
        )
    })
}

/// Boots a machine whose tunnels `net` judges, each on the gate returned.
///
/// # Errors
/// Returns the backend's boot refusal.
pub fn boot_with(
    hypervisor: &dyn Hypervisor,
    net: netgate::Config,
) -> Result<(Booted, Gate), vm_manager::Error> {
    let gate = Gate::new(net);
    let hold = Hold(gate.clone());
    // A backend may give up on a machine whose thread still holds the gate.
    let booted = hypervisor
        .boot(Box::new(move |stream| hold.0.admit(stream)))
        .inspect_err(|_| gate.stop())?;
    Ok((booted, gate))
}

/// A machine's hold on its gate, which stops with the machine, however that ends.
struct Hold(Gate);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.stop();
    }
}

pub struct Guest {
    factory: Arc<MachineFactory>,
    host: Host,
    net: Gate,
}

impl Guest {
    /// Make the machine and gate of [`boot`] ready with `folders`, then launch the root, whose
    /// changes of them go to `ground`, and stage any opening prompt.
    ///
    /// # Errors
    /// Fails if the control prologue, shares or root cannot be
    /// set up. Also reports any failures while shutting the machine down.
    #[allow(
        clippy::too_many_arguments,
        reason = "guest boot and host launch supply distinct resources"
    )]
    pub fn start(
        (booted, net): (Booted, Gate),
        mut config: LaunchConfig,
        system: String,
        ceiling: Grant,
        provider: Arc<Provider>,
        folders: &Shared,
        ground: impl FnOnce(Mounts) -> Option<Mutex<Box<dyn Ground>>>,
        stage: Option<Stage>,
    ) -> Result<(Self, Vec<(AgentId, PostId)>), String> {
        let Booted { machine, control } = booted;
        let (control, first_serial) = match read_prologue(WireStream::from(control)) {
            Ok(pair) => pair,
            Err(why) => {
                return Err(amid(not_staged(why, stage.as_ref()), finish(machine, &net)));
            }
        };
        let factory = MachineFactory::new(machine);
        let mounts = Mounts(Arc::clone(&factory.machine));
        for (name, share) in folders {
            if let Err(error) = mounts.mount(name, share) {
                drop(mounts);
                drop(control);
                let why = not_staged(unshared(name, share, error), stage.as_ref());
                return Err(amid(why, finish_guest(factory, &net)));
            }
        }
        config.ground = ground(mounts);
        *factory.first.lock_ignore_poison() = Some((control, first_serial));
        let launch_engine = LaunchEngine {
            factory: Arc::clone(&factory) as Arc<dyn Factory>,
            session: root_session(ceiling),
        };
        match Host::start(
            config,
            system,
            launch_engine,
            provider,
            ral_core::protocol::RecordedGrants::default(),
            stage,
        ) {
            Ok((host, staged)) => Ok((Self { factory, host, net }, staged)),
            Err(why) => {
                let why = start_failed(&factory, &why);
                Err(amid(why, finish_guest(factory, &net)))
            }
        }
    }

    /// The session's one root agent.
    pub fn root(&self) -> AgentId {
        self.host.children()[0]
    }

    /// The host fleet the root and its helpers run in; ending it belongs to [`Self::end`].
    pub fn host(&self) -> &Host {
        &self.host
    }

    /// Shut down the host fleet, hypervisor, and network proxy in order.
    ///
    /// # Errors
    /// Returns every host, machine, and network shutdown failure, one per line.
    ///
    /// # Panics
    /// Panics if internal teardown failed to release every factory reference.
    pub fn end(self) -> Result<(), String> {
        let Self { factory, host, net } = self;
        // Agent joins precede machine recovery, shutdown, and net join.
        let mut failures = host.end();
        failures.extend(finish_guest(factory, &net));
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }
}

fn not_staged(why: impl std::fmt::Display, stage: Option<&Stage>) -> String {
    if stage.is_some() {
        format!("{why}; submission not staged")
    } else {
        why.to_string()
    }
}

fn finish_guest(factory: Arc<MachineFactory>, net: &Gate) -> Vec<String> {
    let machine =
        recover(factory).expect("agent teardown must release every guest factory and reaper");
    finish(machine, net)
}

/// The machine goes first: a program still in it may read the stop of a download as its end.
fn finish(machine: Box<dyn Machine>, net: &Gate) -> Vec<String> {
    let halted = halt(machine);
    net.stop();
    [halted, net.join()]
        .into_iter()
        .filter_map(Result::err)
        .collect()
}

/// The machine, once the host has joined every agent that could dial or reap through `factory`;
/// `None` while one still holds it.
fn recover(factory: Arc<MachineFactory>) -> Option<Box<dyn Machine>> {
    Arc::into_inner(factory)
        .and_then(|factory| Arc::into_inner(factory.machine))
        .map(LockExt::into_inner_ignore_poison)
}

fn halt(machine: Box<dyn Machine>) -> Result<(), String> {
    machine.shutdown().map_err(|why| {
        format!(
            "the machine did not stop cleanly: {}",
            why.worded(|path| shown(path))
        )
    })
}

/// `why` a start failed, then each failure met in ending the machine for it.
fn amid(why: String, teardown: impl IntoIterator<Item = String>) -> String {
    std::iter::once(why)
        .chain(teardown)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Why `share` could not be shared as `name` while the guest started.
fn unshared(name: &FolderName, share: &Share, error: MountError) -> String {
    match error {
        MountError::Refused(error) => format!("{}.", error.worded(|path| shown(path))),
        MountError::Ended { why, .. } => format!(
            "The machine ended while sharing {} as \u{201c}{}\u{201d}: {why}.",
            shown(&share.folder),
            name.as_str()
        ),
    }
}

fn start_failed(factory: &MachineFactory, why: &std::io::Error) -> String {
    let mut error: &(dyn std::error::Error + 'static) = why;
    loop {
        if let Some(lost) = error.downcast_ref::<EngineLost>() {
            factory.lost(lost);
            return why.to_string();
        }
        let next = error
            .downcast_ref::<std::io::Error>()
            .and_then(|io| io.get_ref().map(|source| source as &dyn std::error::Error))
            .or_else(|| error.source());
        let Some(source) = next else {
            return format!("the assistant could not be set up: {why}");
        };
        error = source;
    }
}

/// Capture is best-effort: failure must not hide the engine's original error.
fn capture(run_dir: &OwnDir, why: &str, console: &GuestConsole) -> Option<()> {
    let mut file = run_dir.append(crate::app::ENGINE_LOG).ok()?;
    file.write_all(console.report(why, |p| shown(p)).as_bytes())
        .ok()?;
    file.flush().ok()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::provider::scripted::{Reply, Script};
    use guest_abi::init::{read_request, write_answer};
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    #[cfg(windows)]
    use std::net::TcpStream as GuestEnd;
    #[cfg(unix)]
    use std::os::unix::net::UnixStream as GuestEnd;

    #[cfg(unix)]
    fn local_pair() -> std::io::Result<(GuestEnd, vm_manager::Socket)> {
        let (guest, host) = ral_core::process::cloexec_socketpair()?;
        Ok((guest, std::os::fd::OwnedFd::from(host)))
    }

    /// Windows has no socketpair; use an ephemeral loopback connection.
    #[cfg(windows)]
    fn local_pair() -> std::io::Result<(GuestEnd, vm_manager::Socket)> {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let host = std::net::TcpStream::connect(listener.local_addr()?)?;
        let (guest, _peer) = listener.accept()?;
        Ok((guest, std::os::windows::io::OwnedSocket::from(host)))
    }

    /// Its `n`th engine dial announces `Serial(n)`; guest init answers every
    /// reap `Reaped`. Clones share what they observe.
    #[derive(Clone, Default)]
    struct FakeMachine {
        dials: Arc<AtomicU64>,
        guest_ends: Arc<Mutex<Vec<GuestEnd>>>,
        reap_requests: Arc<Mutex<Vec<Serial>>>,
        /// The guest's end of a tunnel, if any, which must outlast the machine.
        tunnel: Arc<Mutex<Option<GuestEnd>>>,
        shutdown: Arc<AtomicBool>,
    }

    impl vm_manager::Machine for FakeMachine {
        fn dial_engine(&self) -> Result<vm_manager::Socket, DialError> {
            let (mut guest, host) = local_pair().map_err(DialError::Io)?;
            let serial = Serial(self.dials.fetch_add(1, Ordering::SeqCst) + 1);
            serial.write_prologue(&mut guest).map_err(DialError::Io)?;
            self.guest_ends.lock_ignore_poison().push(guest);
            Ok(host)
        }
        fn connect_guest(&self, port: u32) -> Result<vm_manager::Socket, DialError> {
            if port != guest_abi::ports::INIT {
                return Err(DialError::Unanswered { port });
            }
            let (mut guest, host) = local_pair().map_err(DialError::Io)?;
            let requests = Arc::clone(&self.reap_requests);
            std::thread::spawn(move || {
                if let Ok(Request::Reap(serial)) = read_request(&mut guest) {
                    requests.lock_ignore_poison().push(serial);
                    let _ = write_answer(&mut guest, &Answer::Reaped);
                }
            });
            Ok(host)
        }
        fn console(&self) -> vm_manager::GuestConsole {
            vm_manager::GuestConsole::Unkept
        }
        fn mount(&mut self, _: &FolderName, _: &Share) -> Result<(), MountError> {
            Ok(())
        }
        fn unmount(&mut self, _: &FolderName, _: Survivors) -> Result<Withdrawn, UnmountError> {
            Ok(Withdrawn::Removed)
        }
        fn shutdown(self: Box<Self>) -> Result<(), vm_manager::Error> {
            assert!(!self.shutdown.swap(true, Ordering::SeqCst));
            if let Some(tunnel) = &mut *self.tunnel.lock_ignore_poison() {
                tunnel.set_nonblocking(true).expect("a socket");
                let ended = tunnel.read(&mut [0]).map_err(|why| why.kind());
                assert_eq!(ended, Err(std::io::ErrorKind::WouldBlock));
                tunnel.set_nonblocking(false).expect("a socket");
            }
            Ok(())
        }
    }

    fn net_config(run_dir: &OwnDir) -> netgate::Config {
        netgate::Config {
            policy: Arc::new(ral_core::egress::NetPolicy::for_test(&[])),
            audit: netgate::AuditLog::open(run_dir.make_dir("network").expect("audit directory"))
                .expect("audit ledger"),
            dialer: Arc::new(netgate::System),
        }
    }

    fn provider() -> Arc<Provider> {
        let script = Script::new().then(Reply::text("done"));
        Arc::new(Provider::scripted("test-model", script))
    }

    /// Ending the guest reaps its engine, joins every owner of the factory and
    /// then stops the machine.
    #[cfg(unix)]
    #[test]
    fn ending_the_guest_recovers_and_shuts_down_the_machine() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::path::EnginePath;

        let run_dir = OwnDir::for_test("guest-end").expect("run directory");
        let machine = FakeMachine::default();
        let factory = MachineFactory::new(Box::new(machine.clone()));
        let weak_factory = Arc::downgrade(&factory);
        let scratch = Scratch::for_test(EXARCH, "vm-host").expect("engine scratch");
        let first = factory.connect().expect("fake machine dials first engine");
        let guest = machine.guest_ends.lock_ignore_poison().pop();
        let guest = guest.expect("first dial stored guest end");
        let mut child = crate::test_helper::spawn_engine_on(&guest);
        drop(guest);
        *factory.first.lock_ignore_poison() = Some(first);
        let cwd = ral_core::host::cwd().expect("test cwd").into_inner();
        let engine = LaunchEngine {
            factory: Arc::clone(&factory) as Arc<dyn Factory>,
            session: FreshSession {
                env: scratch.env().clone(),
                ..FreshSession::new(EnginePath::Host(cwd))
            },
        };
        let (host, _) = Host::start(
            LaunchConfig::for_test(&run_dir),
            "system".into(),
            engine,
            provider(),
            ral_core::protocol::RecordedGrants::default(),
            None,
        )
        .expect("host launches its root");
        let net = Gate::new(net_config(&run_dir));
        let guest = Guest { factory, host, net };
        let (port, root) = (guest.host().port(), guest.root());
        assert!(port.selected(root).is_some() && !machine.shutdown.load(Ordering::SeqCst));

        guest.end().expect("joined host permits machine recovery");
        assert_eq!(port.selected(root), None);
        assert_eq!(*machine.reap_requests.lock_ignore_poison(), [Serial(1)]);
        assert!(weak_factory.upgrade().is_none());
        assert!(machine.shutdown.load(Ordering::SeqCst));
        let _ = child.kill();
        let _ = child.wait();
    }

    /// A backend whose machine holds its `Tunnels` for as long as the test does.
    #[derive(Default)]
    struct FakeHypervisor(Mutex<Option<vm_manager::Tunnels>>);

    impl Hypervisor for FakeHypervisor {
        fn boot(&self, tunnels: vm_manager::Tunnels) -> Result<Booted, vm_manager::Error> {
            *self.0.lock_ignore_poison() = Some(tunnels);
            Ok(Booted {
                machine: Box::new(FakeMachine::default()),
                control: local_pair().expect("control wire").1,
            })
        }
    }

    #[test]
    fn a_machine_that_ends_takes_its_tunnels_with_it() {
        let run_dir = OwnDir::for_test("guest-tunnels").expect("run directory");
        let hypervisor = FakeHypervisor::default();
        let (_booted, gate) = boot_with(&hypervisor, net_config(&run_dir)).expect("a fake boots");
        let tunnels = hypervisor.0.lock_ignore_poison().take().expect("booted");
        let (mut guest, host) = local_pair().expect("a tunnel");
        tunnels(host);
        drop(tunnels);
        // The gate's last word may come first.
        guest
            .read_to_end(&mut Vec::new())
            .expect("the tunnel is closed");
        gate.join().expect("no tunnel is left");
    }

    #[test]
    fn a_machine_ends_before_its_tunnels() {
        let run_dir = OwnDir::for_test("guest-tunnels-last").expect("run directory");
        let gate = Gate::new(net_config(&run_dir));
        let (guest, host) = local_pair().expect("a tunnel");
        gate.admit(host);
        let machine = FakeMachine::default();
        *machine.tunnel.lock_ignore_poison() = Some(guest);
        assert_eq!(finish(Box::new(machine.clone()), &gate), [""; 0]);
        let mut guest = machine.tunnel.lock_ignore_poison().take().expect("kept");
        assert_eq!(guest.read(&mut [0]).expect("the tunnel is closed"), 0);
    }

    /// A start whose control wire closes after its prologue releases the factory
    /// and ends the machine.
    #[test]
    fn start_failure_shuts_down_the_booted_machine() {
        let run_dir = OwnDir::for_test("guest-start-failure").expect("run directory");
        let machine = FakeMachine::default();
        let (mut control_peer, control) = local_pair().expect("control wire");
        Serial(0)
            .write_prologue(&mut control_peer)
            .expect("control prologue");
        drop(control_peer);
        let booted = Booted {
            machine: Box::new(machine.clone()),
            control,
        };
        let started = Guest::start(
            (booted, Gate::new(net_config(&run_dir))),
            LaunchConfig::for_test(&run_dir),
            "system".into(),
            Grant::default(),
            provider(),
            &Shared::new(),
            |_| None,
            None,
        );
        assert!(started.is_err());
        assert!(machine.shutdown.load(Ordering::SeqCst));
    }

    #[test]
    fn the_console_is_captured_at_the_first_loss_only() {
        let run_dir = OwnDir::for_test("guest-capture-once").expect("run directory");
        let factory = MachineFactory::new(Box::new(FakeMachine::default()));
        let cause = ral_core::carrier::Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(
            ral_core::fact::ConnectionClosed::TransportDropped,
        ));
        factory.lost(&EngineLost::running(&cause, &run_dir));
        factory.lost(&EngineLost::starting(&cause, &run_dir));
        let log = std::fs::read_to_string(run_dir.path().join(crate::app::ENGINE_LOG))
            .expect("captured loss");
        assert_eq!(log.matches("Assistant engine lost").count(), 1, "{log}");
    }

    #[test]
    fn a_dialled_stream_is_past_its_prologue_and_its_deadline() {
        let machine = FakeMachine::default();
        let factory = MachineFactory::new(Box::new(machine.clone()));
        let mut host = factory.dial().expect("the fake machine dials").stream;
        assert_eq!(host.read_timeout().expect("query read timeout"), None);
        let guest = machine.guest_ends.lock_ignore_poison().pop();
        guest.unwrap().write_all(b"ack").expect("the guest writes");
        let mut buf = [0u8; 3];
        host.read_exact(&mut buf).expect("the host reads it");
        assert_eq!(&buf, b"ack");
    }

    fn folder(at: &Path) -> Folder {
        std::fs::create_dir_all(at).expect("fixture folder");
        Folder::admit(at).expect("an ordinary folder is admitted")
    }

    #[test]
    fn a_folder_is_admitted_resolved_under_any_spelling() {
        let dir = tempfile::tempdir().expect("temp workshop");
        let plain = folder(&dir.path().join("Admissions"));
        let detour = Folder::admit(
            &dir.path()
                .join("Admissions")
                .join(".")
                .join("..")
                .join("Admissions"),
        )
        .expect("the same folder, spelled otherwise");
        assert_eq!(plain.root(), detour.root());
        assert!(plain.meets(&detour));
    }

    #[test]
    fn a_file_a_missing_path_and_the_whole_disk_are_refused() {
        let dir = tempfile::tempdir().expect("temp workshop");
        let letter = dir.path().join("letter.docx");
        std::fs::write(&letter, b"not a folder").expect("write fixture");
        let why = Folder::admit(&letter).expect_err("a file is not a folder");
        assert!(why.contains("is a single file, not a folder"), "{why}");
        let why = Folder::admit(&dir.path().join("absent")).expect_err("nothing is there");
        assert!(why.contains("There is nothing at"), "{why}");
        #[cfg(unix)]
        {
            let why = Folder::admit(Path::new("/")).expect_err("the whole disk");
            assert!(why.contains("the whole disk"), "{why}");
        }
    }

    #[test]
    fn a_folder_that_meets_what_an_app_keeps_is_refused() {
        let test = "vm::tests::a_folder_that_meets_what_an_app_keeps_is_refused";
        crate::tests::with_xdg_home(test, |home| {
            let refused = |at: &Path, how: &str| {
                let why = Folder::admit(at).expect_err("it meets what an app keeps");
                assert!(why.contains(how) && why.contains("Choose the"), "{why}");
                assert!(opening_folders([(at, true)], Folder::admit, true).is_err());
            };
            // Before any of them is made.
            refused(home, "holds");
            for app in crate::app::APPS {
                for kind in [XdgKind::State, XdgKind::Config] {
                    let kept = app.xdg_dir(kind).expect("a directory");
                    std::fs::create_dir_all(kept.join("project")).expect("fixture folder");
                    refused(&kept, "lies in");
                    refused(&kept.join("project"), "lies in");
                    refused(kept.parent().expect("a base"), "holds");
                }
            }
            folder(&home.join("work"));
            let named = Folder::admit_where(home, |_| Err("house".into()));
            assert_eq!(named.expect_err("the house's word comes first"), "house");
            #[cfg(unix)]
            {
                let (dots, base) = (home.join("dots"), home.join("state"));
                std::os::unix::fs::symlink(&base, home.join("work/link")).expect("a link");
                refused(&home.join("work/link/exarch"), "lies in");
                std::fs::create_dir(&dots).expect("fixture folder");
                std::fs::rename(base.join("exarch"), dots.join("exarch")).expect("moved");
                std::os::unix::fs::symlink(dots.join("exarch"), base.join("exarch"))
                    .expect("a link");
                refused(&dots, "holds");
                refused(&dots.join("exarch"), "lies in");
                std::fs::rename(base.join("synod"), home.join("synod")).expect("moved");
                refused(&base, "holds");
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn an_unlistable_folder_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp workshop");
        let locked = dir.path().join("Admissions");
        std::fs::create_dir(&locked).expect("fixture folder");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o311))
            .expect("lock the fixture");
        let binds = std::fs::read_dir(&locked).is_err();
        let admitted = Folder::admit(&locked);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
            .expect("unlock the fixture");
        if binds {
            assert!(admitted.is_err());
        }
    }

    #[test]
    fn a_name_is_minted_from_the_leaf_past_the_names_taken() {
        let dir = tempfile::tempdir().expect("temp workshop");
        let admissions = folder(&dir.path().join("Admissions"));
        assert_eq!(admissions.mint(&[]).as_str(), "Admissions");
        let taken =
            ["Admissions", "Admissions 2"].map(|name| FolderName::new(name.into()).unwrap());
        assert_eq!(admissions.mint(&taken.each_ref()).as_str(), "Admissions 3");
        let long = folder(&dir.path().join("\u{e9}".repeat(120)));
        assert_eq!(long.mint(&[]).as_str(), "\u{e9}".repeat(100));
    }

    /// Opening folders are named apart in order, forced read-only on demand, and refused past the
    /// machine's limit or where one meets another.
    #[test]
    fn opening_folders_are_admitted_in_order() {
        let dir = tempfile::tempdir().expect("temp workshop");
        let (one, two) = (
            dir.path().join("a").join("Work"),
            dir.path().join("b").join("Work"),
        );
        for at in [&one, &two] {
            std::fs::create_dir_all(at).expect("fixture folder");
        }
        let chosen = [(one.as_path(), false), (two.as_path(), true)];
        let opened = opening_folders(chosen, Folder::admit, false).expect("two folders");
        let named: Vec<_> = opened
            .iter()
            .map(|tenure| (tenure.name.as_str(), tenure.read_only))
            .collect();
        assert_eq!(named, [("Work", false), ("Work 2", true)]);
        let forced = opening_folders(chosen, Folder::admit, true).expect("two folders");
        assert!(forced.iter().all(|tenure| tenure.read_only));

        let why = opening_folders(
            [(one.as_path(), false), (dir.path(), false)],
            Folder::admit,
            false,
        )
        .expect_err("a folder holding another");
        assert!(why.contains("holds"), "{why}");
        let many = vec![(one.as_path(), false); MAX_FOLDERS + 1];
        let why = opening_folders(many, |_| panic!("refused before admission"), false)
            .expect_err("too many");
        assert!(why.starts_with("Nothing was shared"), "{why}");
    }

    #[test]
    fn a_root_equal_to_inside_or_around_a_shared_one_is_refused() {
        let dir = tempfile::tempdir().expect("temp workshop");
        let (shared, beside) = (
            folder(&dir.path().join("Admissions")),
            folder(&dir.path().join("Finance")),
        );
        let name = FolderName::new("Admissions".into()).expect("a name");
        let live = [(&name, &shared)];
        beside.clear_of(live).expect("a folder beside a shared one");
        assert!(!beside.meets(&shared));
        for (other, says) in [
            (folder(&dir.path().join("Admissions")), "already shared"),
            (
                folder(&dir.path().join("Admissions").join("2026")),
                "lies inside",
            ),
            (folder(dir.path()), "holds"),
        ] {
            let why = other.clear_of(live).expect_err("an overlap");
            assert!(why.contains(says) && why.contains("Admissions"), "{why}");
            assert!(other.meets(&shared));
        }
    }
}
