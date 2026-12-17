//! One guest session for every front-end: folder admission, boot media, and a machine whose
//! factory owns it until the host has joined every agent; folder changes share its lock with
//! engine dials.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, Once};

use crate::app::App;
use crate::failure::{
    EngineFactoryFailure, EngineFactoryFailureDialTimedOut, EngineFactoryFailureDialUnanswered,
    EngineFactoryFailureDialWaitDisconnected, EngineFactoryFailurePlatform, FactoryBackend,
};
use crate::host::{EngineLost, Factory, Host, LaunchConfig, RootEngine};
use crate::provider::Provider;
use crate::record::AgentId;
use crate::site::{Silent, site};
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

struct MachineFactory {
    machine: Mutex<Box<dyn Machine>>,
    console: Once,
}

impl MachineFactory {
    fn new(machine: Box<dyn Machine>) -> Self {
        Self {
            machine: Mutex::new(machine),
            console: Once::new(),
        }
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

impl Factory for MachineFactory {
    fn engine(&self) -> Result<WireStream, EngineFactoryFailure> {
        self.machine
            .lock_ignore_poison()
            .dial_engine()
            .map(WireStream::from)
            .map_err(dial_failure)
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
        DialError::TimedOut { port, within } => {
            EngineFactoryFailure::DialTimedOut(EngineFactoryFailureDialTimedOut {
                port,
                within: DurationFact {
                    seconds: within.as_secs().into(),
                    nanos: within.subsec_nanos(),
                },
            })
        }
        DialError::WaitDisconnected { port } => {
            EngineFactoryFailure::DialWaitDisconnected(EngineFactoryFailureDialWaitDisconnected {
                port,
            })
        }
        DialError::Unanswered { port } => {
            EngineFactoryFailure::DialUnanswered(EngineFactoryFailureDialUnanswered { port })
        }
        DialError::Platform {
            backend,
            domain,
            code,
            detail,
        } => EngineFactoryFailure::Platform(EngineFactoryFailurePlatform {
            backend: factory_backend(backend),
            domain,
            code,
            detail,
        }),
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
    /// Fails if adopting the control wire, founding the host, starting `netgate`, or sharing a
    /// folder fails. The machine is then ended, and any failure to end it follows the cause.
    pub fn start<'a>(
        booted: Booted,
        mut config: LaunchConfig,
        ceiling: impl Into<FOValue>,
        provider: Arc<Provider>,
        net: netgate::Config,
        folders: impl IntoIterator<Item = (&'a FolderName, &'a Share)>,
    ) -> Result<Self, String> {
        let Booted { machine, wires } = booted;
        let root_engine = match RootEngine::guest(
            wires.control.into(),
            GuestPath::from_static(guest_abi::layout::WORK),
            &GuestPath::from_static(guest_abi::layout::SCRATCH),
            ceiling,
        ) {
            Ok(engine) => engine,
            Err(why) => return Err(amid(why, halt(machine).err())),
        };
        let factory = Arc::new(MachineFactory::new(machine));
        config.factory = Some(factory.clone());
        let host = match Host::found(config, root_engine, provider) {
            Ok(host) => host,
            Err(why) => {
                let why = start_failed(&factory, &why);
                // A machine still held elsewhere stops when its last holder drops it.
                let unrecovered = Arc::into_inner(factory)
                    .and_then(|factory| halt(factory.machine.into_inner_ignore_poison()).err());
                return Err(amid(why, unrecovered));
            }
        };
        let net = match netgate::run(wires.net.into(), net) {
            Ok(net) => net,
            Err(why) => {
                let mut failures = host.end();
                failures.extend(halt(recover(factory)).err());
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
        let machine = recover(factory);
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

/// The machine, once the host has joined every agent that could dial through `factory`.
fn recover(factory: Arc<MachineFactory>) -> Box<dyn Machine> {
    Arc::into_inner(factory)
        .expect("host teardown must release every guest factory owner")
        .machine
        .into_inner_ignore_poison()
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
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};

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

    struct FakeMachine {
        guest_ends: Arc<Mutex<Vec<GuestEnd>>>,
        shutdown: Arc<AtomicBool>,
    }

    impl vm_manager::Machine for FakeMachine {
        fn dial_engine(&self) -> Result<vm_manager::Socket, DialError> {
            let (guest, host) = local_pair().map_err(DialError::Io)?;
            self.guest_ends.lock_ignore_poison().push(guest);
            Ok(host)
        }
        fn connect_guest(&self, _port: u32) -> Result<vm_manager::Socket, DialError> {
            unimplemented!("not exercised by these tests")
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

    fn machine_factory() -> (Arc<MachineFactory>, Arc<AtomicBool>) {
        let shutdown = Arc::new(AtomicBool::new(false));
        let factory = Arc::new(MachineFactory::new(Box::new(FakeMachine {
            guest_ends: Arc::default(),
            shutdown: shutdown.clone(),
        })));
        (factory, shutdown)
    }

    fn host_with_factory(factory: &Arc<MachineFactory>, run_dir: &OwnDir) -> Host {
        use crate::app::{EXARCH, Scratch};

        let config = LaunchConfig {
            factory: Some(factory.clone()),
            ..LaunchConfig::for_test(run_dir)
        };
        let engine = RootEngine::Identity {
            scratch: Arc::new(Scratch::for_test(EXARCH, "vm-host").expect("engine scratch")),
            cwd: ral_core::host::cwd().expect("test cwd"),
            grants: ral_core::authority::policy::GrantStack::default(),
            terminal: ral_core::io::terminal::TerminalState::default(),
        };
        let provider = Arc::new(Provider::scripted(
            "test-model",
            Script::new().then(Reply::text("done")),
        ));
        Host::found(config, engine, provider).expect("host launches its root")
    }

    #[test]
    fn host_end_joins_the_root_and_makes_the_machine_factory_unique() {
        let run_dir = OwnDir::for_test("guest-factory-join").expect("run directory");
        let (factory, shutdown) = machine_factory();
        let host = host_with_factory(&factory, &run_dir);
        let (port, root) = (host.port(), host.children()[0]);
        assert!(port.is_live(root));
        assert!(Arc::strong_count(&factory) > 1);

        assert_eq!(host.end(), Vec::<String>::new());
        assert_eq!(port.queued(root), Err(Ended(root)));
        let machine = Arc::into_inner(factory)
            .expect("joined agents and signal forwarding release every factory owner")
            .machine
            .into_inner_ignore_poison();
        machine.shutdown().expect("recovered machine shuts down");
        assert!(shutdown.load(Ordering::SeqCst));
    }

    #[test]
    fn ending_the_guest_recovers_and_shuts_down_the_machine() {
        let run_dir = OwnDir::for_test("guest-host-migration").expect("run directory");
        let (factory, shutdown) = machine_factory();
        let weak_factory = Arc::downgrade(&factory);
        let host = host_with_factory(&factory, &run_dir);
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
        assert!(!shutdown.load(Ordering::SeqCst));

        guest.end().expect("joined host permits machine recovery");
        assert!(weak_factory.upgrade().is_none());
        assert!(shutdown.load(Ordering::SeqCst));
        drop(net_peer);
    }

    #[test]
    fn start_failure_shuts_down_the_booted_machine() {
        let run_dir = OwnDir::for_test("guest-start-failure").expect("run directory");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (control_peer, control_wire) = local_pair().expect("control wire");
        drop(control_peer);
        let (_net_peer, net_wire) = local_pair().expect("network wire");
        let booted = Booted {
            machine: Box::new(FakeMachine {
                guest_ends: Arc::default(),
                shutdown: Arc::clone(&shutdown),
            }),
            wires: vm_manager::Wires {
                control: control_wire,
                net: net_wire,
            },
        };
        let config = LaunchConfig::for_test(&run_dir);
        let provider = Arc::new(Provider::scripted(
            "test-model",
            Script::new().then(Reply::text("done")),
        ));
        let net = netgate::Config {
            policy: Arc::new(ral_core::egress::NetPolicy::for_test(&[])),
            audit: netgate::AuditLog::open(run_dir.make_dir("network").expect("audit directory"))
                .expect("audit ledger"),
            dialer: Arc::new(netgate::System),
        };

        let err = Guest::start(
            booted,
            config,
            FOValue::String {
                value: "unused".into(),
            },
            provider,
            net,
            [],
        );
        assert!(err.is_err());
        assert!(shutdown.load(Ordering::SeqCst));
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
        let (factory, _) = machine_factory();
        let cause =
            ral_core::carrier::Severed::Closed(ral_core::fact::ConnectionClosed::TransportDropped);
        factory.lost(&EngineLost::running(&cause, &run_dir));
        factory.lost(&EngineLost::starting(&cause, &run_dir));
        let log = std::fs::read_to_string(run_dir.path().join(FILE)).expect("captured loss");
        assert_eq!(log.matches("Assistant engine lost").count(), 1, "{log}");
    }

    #[test]
    fn one_engine_is_dialled_and_the_host_end_returned() {
        let guest_ends = Arc::new(Mutex::new(Vec::new()));
        let factory = MachineFactory::new(Box::new(FakeMachine {
            guest_ends: Arc::clone(&guest_ends),
            shutdown: Arc::default(),
        }));

        let mut host = factory.engine().expect("the fake machine dials");
        let mut ends = guest_ends.lock_ignore_poison();
        assert_eq!(ends.len(), 1, "exactly one engine dial was made");
        let mut guest = ends.pop().expect("one dial was made");
        drop(ends);

        guest.write_all(b"ack").expect("the guest writes");
        let mut buf = [0u8; 3];
        host.read_exact(&mut buf).expect("the host reads it");
        assert_eq!(&buf, b"ack");

        drop(factory.machine.into_inner_ignore_poison());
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
