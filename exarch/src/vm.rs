//! One guest session for every front-end: folder admission, boot media, and the machine.
//!
//! The factory and its reapers share the machine until the host has joined every agent; folder
//! changes, engine dials and reaps share its lock.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use crate::app::App;
use crate::failure::{EngineFactoryFailure, FactoryBackend};
use crate::host::{
    Dialled, EngineLost, Factory, Host, LaunchConfig, LaunchEngine, LocationError, ReapRefusal,
    Reaper,
};
use crate::provider::Provider;
use crate::record::AgentId;
use crate::site::{Silent, site};
use guest_abi::init::{
    Answer, HOST_REAP_TIMEOUT, NotReaped, ReadError, Request, Serial, read_answer, write_request,
};
use ral_core::authority::policy::Ungoverned;
use ral_core::data::FOValue;
use ral_core::fact::DurationFact;
use ral_core::own::OwnDir;
use ral_core::path::{GuestPath, RealPath, XdgKind, shown, spelled, walk_dir};
use ral_core::protocol::channel::WireStream;
use ral_core::sync::LockExt;
use vm_manager::{
    BootMedia, Booted, DialBackend, DialError, FolderName, GuestConsole, MAX_FOLDERS, Machine,
    MountError, RootfsFlavor, Share, Survivors, UnmountError, Withdrawn, media,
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
    /// Refuses a missing or unopenable path, a single file, a disk's root, and a folder the user
    /// cannot list.
    pub fn admit(path: &Path) -> Result<Self, String> {
        let shown = shown(path);
        let dir = walk_dir(&spelled(path).map_err(|error| error.describe())?).map_err(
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
        self.root.contains_folded(&other.root) || other.root.contains_folded(&self.root)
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
) -> Result<Vec<(FolderName, Folder, bool)>, String> {
    let chosen = chosen.into_iter();
    room_for(chosen.len())?;
    let mut admitted: Vec<(FolderName, Folder, bool)> = Vec::with_capacity(chosen.len());
    for (path, chosen_read_only) in chosen {
        let folder = admit(path)?;
        folder.clear_of(admitted.iter().map(|(name, folder, _)| (name, folder)))?;
        let name = folder.mint(&admitted.iter().map(|(name, ..)| name).collect::<Vec<_>>());
        admitted.push((name, folder, chosen_read_only || read_only));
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

/// Every reaper shares the machine, so it outlives every engine it made.
struct MachineFactory {
    machine: Arc<Mutex<Box<dyn Machine>>>,
    console: Once,
}

impl MachineFactory {
    fn new(machine: Box<dyn Machine>) -> Arc<Self> {
        Arc::new(Self {
            machine: Arc::new(Mutex::new(machine)),
            console: Once::new(),
        })
    }

    fn reaper(&self, serial: Serial) -> Box<dyn Reaper> {
        Box::new(GuestReaper {
            machine: Arc::clone(&self.machine),
            serial,
        })
    }

    /// Appends the guest's console to the run's `engine.log`, headed by `lost`, for the first
    /// loss only: one machine has one console, and each loss would append all of it again.
    fn capture_once(&self, lost: &EngineLost) {
        self.console.call_once(|| {
            let console = self.machine.lock_ignore_poison().console();
            capture(lost.log_dir(), &lost.logged(), &console);
        });
    }
}

struct GuestReaper {
    machine: Arc<Mutex<Box<dyn Machine>>>,
    serial: Serial,
}

impl Reaper for GuestReaper {
    fn reap(&self) -> Result<(), LocationError> {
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

impl Factory for MachineFactory {
    fn engine(&self) -> Result<Dialled, LocationError> {
        let raw = self
            .machine
            .lock_ignore_poison()
            .dial_engine()
            .map_err(|e| LocationError::Dial(dial_failure(e)))?;
        let (stream, serial) = read_prologue(WireStream::from(raw))?;
        Ok(Dialled {
            stream,
            reaper: self.reaper(serial),
        })
    }

    fn lost(&self, lost: &EngineLost) {
        self.capture_once(lost);
    }
}
fn dial_failure(error: DialError) -> EngineFactoryFailure {
    match error {
        DialError::MachineThreadStopped => EngineFactoryFailure::MachineThreadStopped,
        DialError::MissingSocketDevice => EngineFactoryFailure::MissingSocketDevice,
        DialError::NonVirtioSocketDevice => EngineFactoryFailure::NonVirtioSocketDevice,
        DialError::CompletionWithoutResult => EngineFactoryFailure::CompletionWithoutResult,
        DialError::TimedOut { port, within } => EngineFactoryFailure::DialTimedOut {
            port,
            within: DurationFact {
                seconds: within.as_secs().into(),
                nanos: within.subsec_nanos(),
            },
        },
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

pub struct Guest {
    factory: Arc<MachineFactory>,
    host: Host,
    net: netgate::Session,
}

impl Guest {
    /// Start a guest machine session, adopt its root agent and `netgate` proxy, and share each
    /// of `folders` under its name.
    ///
    /// # Errors
    /// Fails if reading the control prologue, adopting the control wire, founding the host,
    /// starting `netgate`, or sharing a folder fails. The machine is then ended, and any failure
    /// to end it follows the cause.
    pub fn start<'a>(
        booted: Booted,
        config: LaunchConfig,
        ceiling: impl Into<FOValue>,
        provider: Arc<Provider>,
        net: netgate::Config,
        folders: impl IntoIterator<Item = (&'a FolderName, &'a Share)>,
    ) -> Result<Self, String> {
        let Booted { machine, wires } = booted;
        let (control, first_serial) = match read_prologue(WireStream::from(wires.control)) {
            Ok(pair) => pair,
            Err(why) => return Err(amid(why.to_string(), halt(machine).err())),
        };
        let factory = MachineFactory::new(machine);
        let first = Dialled {
            stream: control,
            reaper: factory.reaper(first_serial),
        };
        let launch_engine = LaunchEngine::guest(
            first,
            Arc::clone(&factory) as Arc<dyn Factory>,
            GuestPath::from_static(guest_abi::layout::WORK),
            &GuestPath::from_static(guest_abi::layout::SCRATCH),
            ceiling,
        );
        let host = match Host::found(config, launch_engine, provider) {
            Ok(host) => host,
            Err(why) => {
                let why = start_failed(&factory, &why);
                // `Host::found` already reaped and dropped `first` before returning `Err`.
                let unrecovered = recover(factory).and_then(|machine| halt(machine).err());
                return Err(amid(why, unrecovered));
            }
        };
        let net = match netgate::run(wires.net.into(), net) {
            Ok(net) => net,
            Err(why) => {
                let mut failures = host.end();
                failures.extend(recover(factory).and_then(|machine| halt(machine).err()));
                return Err(amid(
                    format!("could not start guest networking: {why}"),
                    failures,
                ));
            }
        };
        let guest = Self { factory, host, net };
        match folders.into_iter().try_for_each(|(name, share)| {
            guest
                .mount(name, share)
                .map_err(|e| unshared(name, share, e))
        }) {
            Ok(()) => Ok(guest),
            Err(why) => Err(amid(why, guest.end().err())),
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

    /// Mount `share` into the guest as `name`.
    ///
    /// # Errors
    /// Propagates VM mount refusals or connection loss.
    pub fn mount(&self, name: &FolderName, share: &Share) -> Result<(), MountError> {
        self.factory.machine.lock_ignore_poison().mount(name, share)
    }

    /// Withdraw `name` from the guest under `survivors` semantics.
    ///
    /// # Errors
    /// Reports busy survivor processes, refusals, or connection loss.
    pub fn unmount(
        &self,
        name: &FolderName,
        survivors: Survivors,
    ) -> Result<Withdrawn, UnmountError> {
        self.factory
            .machine
            .lock_ignore_poison()
            .unmount(name, survivors)
    }

    /// Shut down the host fleet, network proxy, and hypervisor in order.
    ///
    /// # Errors
    /// Returns every host, network, and machine shutdown failure, one per line.
    ///
    /// # Panics
    /// Panics if internal teardown failed to release every factory reference.
    pub fn end(self) -> Result<(), String> {
        let Self { factory, host, net } = self;
        // Agent joins precede machine recovery, net join, and shutdown.
        let mut failures = host.end();
        let machine =
            recover(factory).expect("host teardown must release every guest factory and reaper");
        net.stop();
        failures.extend(net.join().err());
        failures.extend(halt(machine).err());
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }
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
    let Some(lost) = why
        .get_ref()
        .and_then(|source| source.downcast_ref::<EngineLost>())
    else {
        return format!("the assistant could not be set up: {why}");
    };
    factory.capture_once(lost);
    lost.to_string()
}

const FILE: &str = "engine.log";

/// Capture is best-effort: failure must not hide the engine's original error.
fn capture(run_dir: &OwnDir, why: &str, console: &GuestConsole) -> Option<()> {
    let mut file = run_dir.append(FILE).ok()?;
    file.write_all(console.report(why, |p| shown(p)).as_bytes())
        .ok()?;
    file.flush().ok()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::port::Ended;
    use crate::provider::scripted::{Reply, Script};
    use guest_abi::init::{read_request, write_answer};
    use std::collections::BTreeMap;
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

    /// Its `n`th engine dial announces `Serial(n)`; guest init answers a reap from
    /// `init_answers`, else `Reaped`. Clones share what they observe.
    #[derive(Clone, Default)]
    struct FakeMachine {
        dials: Arc<AtomicU64>,
        guest_ends: Arc<Mutex<Vec<GuestEnd>>>,
        init_answers: Arc<Mutex<BTreeMap<Serial, Answer>>>,
        reap_requests: Arc<Mutex<Vec<Serial>>>,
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
            let answers = Arc::clone(&self.init_answers);
            let requests = Arc::clone(&self.reap_requests);
            std::thread::spawn(move || {
                if let Ok(Request::Reap(serial)) = read_request(&mut guest) {
                    requests.lock_ignore_poison().push(serial);
                    let answer = answers
                        .lock_ignore_poison()
                        .get(&serial)
                        .cloned()
                        .unwrap_or(Answer::Reaped);
                    let _ = write_answer(&mut guest, &answer);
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
            Ok(())
        }
    }

    #[cfg(unix)]
    fn host_with_factory(
        factory: &Arc<MachineFactory>,
        machine: &FakeMachine,
        run_dir: &OwnDir,
    ) -> (
        Host,
        std::sync::Arc<crate::app::Scratch>,
        std::process::Child,
    ) {
        use crate::app::{EXARCH, Scratch};
        use crate::host::WireLaunch;
        use ral_core::path::EnginePath;
        use ral_core::protocol::{EngineSpec, Recipe};

        let scratch = Arc::new(Scratch::for_test(EXARCH, "vm-host").expect("engine scratch"));
        let first = factory.engine().expect("fake machine dials first engine");
        let guest = machine
            .guest_ends
            .lock_ignore_poison()
            .pop()
            .expect("first dial stored guest end");
        let child = crate::test_helper::spawn_engine_on(&guest);
        drop(guest);
        let cwd = ral_core::host::cwd().expect("test cwd");
        let spec = EngineSpec::new(
            crate::INSTALLERS[0].tag,
            EnginePath::Host(cwd.as_path().to_path_buf()),
        );
        let recipe =
            Recipe::new(EnginePath::Host(cwd.into_inner())).with_env(scratch.env().clone());
        let engine = LaunchEngine::Wire(WireLaunch {
            first,
            factory: Arc::clone(factory) as Arc<dyn Factory>,
            spec,
            recipe,
        });
        let provider = Arc::new(Provider::scripted(
            "test-model",
            Script::new().then(Reply::text("done")),
        ));
        let host = Host::found(LaunchConfig::for_test(run_dir), engine, provider)
            .expect("host launches its root");
        (host, scratch, child)
    }

    #[cfg(unix)]
    #[test]
    fn host_end_joins_the_root_and_makes_the_machine_factory_unique() {
        let run_dir = OwnDir::for_test("guest-factory-join").expect("run directory");
        let machine = FakeMachine::default();
        let factory = MachineFactory::new(Box::new(machine.clone()));
        let (host, _scratch, mut child) = host_with_factory(&factory, &machine, &run_dir);
        let (port, root) = (host.port(), host.children()[0]);
        assert!(port.is_live(root));
        assert!(Arc::strong_count(&factory) > 1);

        assert_eq!(host.end(), Vec::<String>::new());
        assert_eq!(port.queued(root), Err(Ended(root)));
        assert_eq!(*machine.reap_requests.lock_ignore_poison(), [Serial(1)]);
        recover(factory)
            .expect("joined agents and signal forwarding release every factory owner")
            .shutdown()
            .expect("recovered machine shuts down");
        assert!(machine.shutdown.load(Ordering::SeqCst));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(unix)]
    #[test]
    fn ending_the_guest_recovers_and_shuts_down_the_machine() {
        let run_dir = OwnDir::for_test("guest-host-migration").expect("run directory");
        let machine = FakeMachine::default();
        let factory = MachineFactory::new(Box::new(machine.clone()));
        let weak_factory = Arc::downgrade(&factory);
        let (host, _scratch, mut child) = host_with_factory(&factory, &machine, &run_dir);
        let (net_peer, net_wire) = local_pair().expect("network wire");
        let net = netgate::run(
            net_wire.into(),
            netgate::Config {
                policy: Arc::new(ral_core::egress::NetPolicy::for_test(&[])),
                audit: netgate::AuditLog::open(
                    run_dir.make_dir("network").expect("audit directory"),
                )
                .expect("audit ledger"),
                dialer: Arc::new(netgate::System),
            },
        )
        .expect("network session");
        let guest = Guest { factory, host, net };
        assert!(!machine.shutdown.load(Ordering::SeqCst));

        guest.end().expect("joined host permits machine recovery");
        assert!(weak_factory.upgrade().is_none());
        assert!(machine.shutdown.load(Ordering::SeqCst));
        drop(net_peer);
        let _ = child.kill();
        let _ = child.wait();
    }

    /// A start whose control wire closes, before or after its prologue, ends the machine,
    /// reaping the root only if it was announced.
    #[test]
    fn start_failure_reaps_an_announced_root_and_shuts_down_the_machine() {
        for prologue in [None, Some(Serial(0))] {
            let run_dir = OwnDir::for_test("guest-start-failure").expect("run directory");
            let machine = FakeMachine::default();
            let (mut control_peer, control) = local_pair().expect("control wire");
            if let Some(serial) = prologue {
                serial
                    .write_prologue(&mut control_peer)
                    .expect("control prologue");
            }
            drop(control_peer);
            let (_net_peer, net) = local_pair().expect("network wire");
            let booted = Booted {
                machine: Box::new(machine.clone()),
                wires: vm_manager::Wires { control, net },
            };
            let provider = Arc::new(Provider::scripted(
                "test-model",
                Script::new().then(Reply::text("done")),
            ));
            let net = netgate::Config {
                policy: Arc::new(ral_core::egress::NetPolicy::for_test(&[])),
                audit: netgate::AuditLog::open(
                    run_dir.make_dir("network").expect("audit directory"),
                )
                .expect("audit ledger"),
                dialer: Arc::new(netgate::System),
            };
            let unused = FOValue::String {
                value: "unused".into(),
            };
            let config = LaunchConfig::for_test(&run_dir);
            assert!(Guest::start(booted, config, unused, provider, net, []).is_err());
            assert_eq!(
                *machine.reap_requests.lock_ignore_poison(),
                prologue.as_slice()
            );
            assert!(machine.shutdown.load(Ordering::SeqCst));
        }
    }

    #[test]
    fn a_captured_engine_loss_lands_in_the_run_directory() {
        let run_dir = OwnDir::for_test("guest-capture").expect("run directory");
        capture(&run_dir, "fixture engine loss", &GuestConsole::Unkept).expect("captured");
        let log = std::fs::read_to_string(run_dir.path().join(FILE)).expect("captured loss");
        assert!(log.contains("fixture engine loss"));
    }

    #[test]
    fn the_console_is_captured_at_the_first_loss_only() {
        let run_dir = OwnDir::for_test("guest-capture-once").expect("run directory");
        let factory = MachineFactory::new(Box::new(FakeMachine::default()));
        let cause =
            ral_core::carrier::Severed::Closed(ral_core::fact::ConnectionClosed::TransportDropped);
        factory.lost(&EngineLost::running(&cause, &run_dir));
        factory.lost(&EngineLost::starting(&cause, &run_dir));
        let log = std::fs::read_to_string(run_dir.path().join(FILE)).expect("captured loss");
        assert_eq!(log.matches("Assistant engine lost").count(), 1, "{log}");
    }

    #[test]
    fn one_engine_is_dialled_and_the_host_end_returned() {
        let machine = FakeMachine::default();
        let factory = MachineFactory::new(Box::new(machine.clone()));

        let mut host = factory.engine().expect("the fake machine dials").stream;
        assert_eq!(
            host.read_timeout().expect("query read timeout"),
            None,
            "the prologue read deadline must be cleared before WireTransport adopts the stream"
        );
        let mut ends = machine.guest_ends.lock_ignore_poison();
        assert_eq!(ends.len(), 1, "exactly one engine dial was made");
        let mut guest = ends.pop().expect("one dial was made");
        drop(ends);

        guest.write_all(b"ack").expect("the guest writes");
        let mut buf = [0u8; 3];
        host.read_exact(&mut buf).expect("the host reads it");
        assert_eq!(&buf, b"ack");
    }

    #[test]
    fn guest_reaper_surfaces_every_not_reaped_refusal() {
        let machine = FakeMachine::default();
        machine.init_answers.lock_ignore_poison().extend([
            (Serial(1), Answer::NotReaped(NotReaped::Unknown(Serial(1)))),
            (Serial(2), Answer::NotReaped(NotReaped::TimedOut)),
            (
                Serial(3),
                Answer::NotReaped(NotReaped::Remnants("pid 42".into())),
            ),
        ]);
        let factory = MachineFactory::new(Box::new(machine));

        for expected in [
            LocationError::NotReaped(ReapRefusal::Unknown(1)),
            LocationError::NotReaped(ReapRefusal::TimedOut),
            LocationError::NotReaped(ReapRefusal::Remnants("pid 42".into())),
        ] {
            let Dialled { reaper, .. } = factory.engine().expect("the fake machine dials");
            assert_eq!(reaper.reap(), Err(expected));
        }

        assert!(
            recover(factory).is_some(),
            "dropped reapers leave the machine unique"
        );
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
            .map(|(name, _, read_only)| (name.as_str(), *read_only))
            .collect();
        assert_eq!(named, [("Work", false), ("Work 2", true)]);
        let forced = opening_folders(chosen, Folder::admit, true).expect("two folders");
        assert!(forced.iter().all(|(.., read_only)| *read_only));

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
