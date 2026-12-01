//! The factory owns the machine until the host has joined every agent; folder changes
//! share its lock with engine dials.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::host::{EngineLost, Factory, Gate, Hold, Host, LaunchConfig, RootEngine};
use crate::port::{BusReceiver, Port};
use crate::provider::Provider;
use crate::record::AgentId;
use ral_core::data::FOValue;
use ral_core::fact::{
    DurationFact, EngineFactoryFailure, EngineFactoryFailureDialTimedOut,
    EngineFactoryFailureDialUnanswered, EngineFactoryFailureDialWaitDisconnected,
    EngineFactoryFailurePlatform, FactoryBackend,
};
use ral_core::own::OwnDir;
use ral_core::path::{GuestPath, RealPath, shown, spelled, walk_dir};
use vm_manager::{
    Booted, DialBackend, DialError, FolderName, GuestConsole, MAX_FOLDERS, Machine, MountError,
    Share, Survivors, UnmountError, Withdrawn,
};

use ral_core::protocol::channel::WireStream;
use ral_core::sync::LockExt;

struct MachineFactory(Mutex<Box<dyn Machine>>);

impl MachineFactory {
    fn console(&self) -> GuestConsole {
        self.0.lock_ignore_poison().console()
    }
}

impl Factory for MachineFactory {
    fn engine(&self) -> Result<WireStream, EngineFactoryFailure> {
        self.0
            .lock_ignore_poison()
            .dial_engine()
            .map(WireStream::from)
            .map_err(dial_failure)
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
    /// Start a guest machine session and adopt its root agent and `netgate` proxy.
    ///
    /// # Errors
    /// Fails if adopting the control wire, founding the host, or starting `netgate` fails.
    pub fn start(
        booted: Booted,
        mut config: LaunchConfig,
        ceiling: impl Into<FOValue>,
        provider: Arc<Provider>,
        net: netgate::Config,
    ) -> Result<Self, String> {
        let Booted { machine, wires } = booted;
        let root_engine = match RootEngine::guest(
            wires.control.into(),
            GuestPath::from_static(guest_abi::layout::WORK),
            &GuestPath::from_static(guest_abi::layout::SCRATCH),
            ceiling,
        ) {
            Ok(engine) => engine,
            Err(why) => {
                let _ = machine.shutdown();
                return Err(why);
            }
        };
        let factory = Arc::new(MachineFactory(Mutex::new(machine)));
        config.factory = Some(factory.clone());
        let host = match Host::found(config, root_engine, provider) {
            Ok(host) => host,
            Err(why) => {
                let msg = start_failed(&factory, &why);
                shutdown_recovered(factory);
                return Err(msg);
            }
        };
        let net = match netgate::run(wires.net.into(), net) {
            Ok(net) => net,
            Err(why) => {
                let _ = host.end();
                shutdown_recovered(factory);
                return Err(format!("could not start guest networking: {why}"));
            }
        };
        Ok(Self { factory, host, net })
    }

    pub fn root(&self) -> AgentId {
        self.host.children()[0]
    }

    pub fn port(&self) -> Port {
        self.host.port()
    }

    pub fn release(&self) -> bool {
        self.host.release(self.root())
    }

    /// `None` once the root has ended.
    pub fn revoke(&self) -> Option<Gate> {
        self.host.revoke(self.root()).ok()
    }

    pub fn hold(&self) -> Option<Hold> {
        self.host.try_hold()
    }

    /// Mount `share` into the guest as `name`.
    ///
    /// # Errors
    /// Propagates VM mount refusals or connection loss.
    pub fn mount(&self, name: &FolderName, share: &Share) -> Result<(), MountError> {
        self.factory.0.lock_ignore_poison().mount(name, share)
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
        self.factory.0.lock_ignore_poison().unmount(name, survivors)
    }

    pub fn feed(&self) -> &BusReceiver {
        self.host.feed()
    }

    pub fn run_dir(&self) -> &OwnDir {
        self.host.run_dir()
    }

    pub fn capture(&self, lost: &EngineLost) {
        capture(self.run_dir(), &lost.logged(), &self.factory.console());
    }

    /// Shut down the host fleet, network proxy, and hypervisor in order.
    ///
    /// # Errors
    /// Returns any host, network, or machine shutdown error.
    ///
    /// # Panics
    /// Panics if internal teardown failed to release every factory reference.
    pub fn end(self) -> Result<(), String> {
        let Self { factory, host, net } = self;
        // Agent joins precede machine recovery, net join, and shutdown.
        let failures = host.end();
        let machine = Arc::into_inner(factory)
            .expect("host teardown must release every guest factory owner")
            .0
            .into_inner_ignore_poison();
        net.stop();
        let net_end = net.join();
        machine
            .shutdown()
            .map_err(|why| {
                format!(
                    "the machine did not stop cleanly: {}",
                    why.worded(|path| shown(path))
                )
            })
            .and(net_end)
            .and_then(|()| {
                if failures.is_empty() {
                    Ok(())
                } else {
                    Err(failures.join("\n"))
                }
            })
    }
}

fn shutdown_recovered(factory: Arc<MachineFactory>) {
    if let Some(factory) = Arc::into_inner(factory) {
        let _ = factory.0.into_inner_ignore_poison().shutdown();
    }
}

fn start_failed(factory: &MachineFactory, why: &std::io::Error) -> String {
    let Some(lost) = why
        .get_ref()
        .and_then(|source| source.downcast_ref::<EngineLost>())
    else {
        return format!("the assistant could not be set up: {why}");
    };
    capture(lost.log_dir(), &lost.logged(), &factory.console());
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

#[derive(Clone, Debug)]
pub struct ValidatedFolder {
    pub path: PathBuf,
    pub name: FolderName,
    pub read_only: bool,
}

/// Canonicalize, readability-check, de-overlap, and name workspace folders for a VM.
///
/// # Errors
/// Refuses missing/unreadable paths, files, `/`, overlapping folders, or more than `MAX_FOLDERS`.
pub fn validate_folders(
    specs: &[(PathBuf, bool)],
    read_only_base: bool,
) -> Result<Vec<ValidatedFolder>, String> {
    if specs.len() > MAX_FOLDERS {
        return Err(format!(
            "at most {} folders can be shared at once, and {} were chosen.",
            MAX_FOLDERS,
            specs.len()
        ));
    }
    let mut judged: Vec<(FolderName, RealPath, bool)> = Vec::new();
    for (raw_path, ro) in specs {
        let shown_path = shown(raw_path);
        let spelled_path = spelled(raw_path).map_err(|e| e.describe())?;
        let dir = walk_dir(&spelled_path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!(
                "There is nothing at {shown_path}. Check the name, or choose the folder again."
            ),
            std::io::ErrorKind::PermissionDenied => format!(
                "This computer will not let exarch open {shown_path}. Ask whoever administers this computer for access to it."
            ),
            std::io::ErrorKind::NotADirectory => format!(
                "{shown_path} is a single file, not a folder. Choose the folder that holds it."
            ),
            _ => format!("exarch could not open {shown_path}: {e}."),
        })?;
        let real_path = dir.real().clone();
        if real_path.is_root() {
            return Err("refusing to share the root directory `/`".into());
        }
        crate::site::site!(
            crate::site::Silent::CliArgument,
            ral_core::authority::policy::Ungoverned::read(dir)
        )
        .read_dir()
        .map_err(|e| format!("cannot read directory {shown_path}: {e}"))?;

        for (old_name, old_real, _) in &judged {
            let (inside, around) = (
                old_real.contains_folded(&real_path),
                real_path.contains_folded(old_real),
            );
            if inside || around {
                let old_name_str = old_name.as_str();
                if inside && around {
                    return Err(format!(
                        "`{shown_path}` is already shared, as “{old_name_str}”. A folder is shared once."
                    ));
                }
                let kind = if inside { "lies inside" } else { "holds" };
                return Err(format!(
                    "`{shown_path}` {kind} `{}`, which is already shared as “{old_name_str}”; shared folders may not hold one another.",
                    shown(old_real.as_path())
                ));
            }
        }

        let taken: Vec<&FolderName> = judged.iter().map(|(name, ..)| name).collect();
        let leaf = ral_core::path::file_name(real_path.as_path())
            .map(|leaf| {
                ral_core::path::shown(leaf).replace(|c: char| c.is_control() || c == '/', " ")
            })
            .filter(|leaf| !matches!(leaf.trim(), "" | "." | ".."))
            .unwrap_or_else(|| "folder".to_owned());
        const NAME_BASE: usize = 200;
        let base = &leaf[..leaf.floor_char_boundary(NAME_BASE)];
        let name = (1..=taken.len() + 1)
            .find_map(|n| {
                let text = match n {
                    1 => base.to_owned(),
                    n => format!("{base} {n}"),
                };
                let name = FolderName::new(text).ok()?;
                (!taken.contains(&&name)).then_some(name)
            })
            .ok_or_else(|| format!("exhausted folder names for `{shown_path}`"))?;

        judged.push((name, real_path, *ro));
    }

    Ok(judged
        .into_iter()
        .map(|(name, real, ro)| ValidatedFolder {
            path: real.as_path().to_path_buf(),
            name,
            read_only: ro || read_only_base,
        })
        .collect())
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
        let factory = Arc::new(MachineFactory(Mutex::new(Box::new(FakeMachine {
            guest_ends: Arc::default(),
            shutdown: shutdown.clone(),
        }))));
        (factory, shutdown)
    }

    fn host_with_factory(factory: &Arc<MachineFactory>, run_dir: &OwnDir) -> Host {
        use crate::app::{EXARCH, Scratch};
        use crate::host::{Admission, HELPER_IDLE, LaunchConfig, RootEngine};
        use crate::provider::{Bureau, Provider, Toolset};

        let config = LaunchConfig {
            system: "system".into(),
            run_dir: OwnDir::clone(run_dir),
            returns: false,
            admission: Admission::Gated,
            helper_idle: HELPER_IDLE,
            tools: Toolset::default(),
            allow_schedule: false,
            resume_on_reset: false,
            disk_warn_bytes: None,
            fuel: 0,
            search: false,
            factory: Some(factory.clone()),
            bureau: Arc::new(Bureau::scripted([])),
            max_tokens: None,
            roles: crate::provider::roles::Roles::default(),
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
            .0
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
        use crate::host::{Admission, HELPER_IDLE, LaunchConfig};
        use crate::provider::{Bureau, Provider, Toolset};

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
        let config = LaunchConfig {
            system: "system".into(),
            run_dir: OwnDir::clone(&run_dir),
            returns: false,
            admission: Admission::Gated,
            helper_idle: HELPER_IDLE,
            tools: Toolset::default(),
            allow_schedule: false,
            resume_on_reset: false,
            disk_warn_bytes: None,
            fuel: 0,
            search: false,
            factory: None,
            bureau: Arc::new(Bureau::scripted([])),
            max_tokens: None,
            roles: crate::provider::roles::Roles::default(),
        };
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
    fn one_engine_is_dialled_and_the_host_end_returned() {
        let guest_ends = Arc::new(Mutex::new(Vec::new()));
        let factory = MachineFactory(Mutex::new(Box::new(FakeMachine {
            guest_ends: Arc::clone(&guest_ends),
            shutdown: Arc::default(),
        })));

        let mut host = factory.engine().expect("the fake machine dials");
        let mut ends = guest_ends.lock_ignore_poison();
        assert_eq!(ends.len(), 1, "exactly one engine dial was made");
        let mut guest = ends.pop().expect("one dial was made");
        drop(ends);

        guest.write_all(b"ack").expect("the guest writes");
        let mut buf = [0u8; 3];
        host.read_exact(&mut buf).expect("the host reads it");
        assert_eq!(&buf, b"ack");

        drop(factory.0.into_inner_ignore_poison());
    }

    #[test]
    fn validate_folders_checks_modes_collisions_overlaps_and_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("alpha");
        let b = tmp.path().join("beta");
        let nested = a.join("sub");
        let dup_parent = tmp.path().join("other");
        let dup_b = dup_parent.join("beta");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir(&b).unwrap();
        std::fs::create_dir_all(&dup_b).unwrap();

        let validated =
            validate_folders(&[(a.clone(), false), (b, true), (dup_b, false)], false).unwrap();
        assert_eq!(validated.len(), 3);
        assert_eq!(validated[0].name.as_str(), "alpha");
        assert!(!validated[0].read_only);
        assert_eq!(validated[1].name.as_str(), "beta");
        assert!(validated[1].read_only);
        assert_eq!(validated[2].name.as_str(), "beta 2");
        assert!(!validated[2].read_only);

        let ro_all = validate_folders(&[(a.clone(), false)], true).unwrap();
        assert!(ro_all[0].read_only);

        assert!(validate_folders(&[(a.clone(), false), (nested, false)], false).is_err());
        assert!(validate_folders(&[(a.clone(), false), (a, false)], false).is_err());
        assert!(validate_folders(&[(PathBuf::from("/"), false)], false).is_err());

        let many: Vec<_> = (0..=MAX_FOLDERS)
            .map(|i| {
                let p = tmp.path().join(format!("extra-{i}"));
                std::fs::create_dir(&p).unwrap();
                (p, false)
            })
            .collect();
        assert!(validate_folders(&many, false).is_err());
    }
}
