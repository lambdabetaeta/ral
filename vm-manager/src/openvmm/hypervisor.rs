//! Raw SCSI disks, hot-plugged virtio-fs devices and a hybrid vsock relay over `AF_UNIX`; no
//! network adapter. The machine lives exactly as long as the process, and the guest stops only from
//! the inside, unless a sharing change it cannot confirm ends it.

#![allow(
    clippy::disallowed_macros,
    reason = "[silent:windows-host] a host diagnostic with no ral shell to print through"
)]

use std::io::{self, Read as _, Write as _};
use std::net::TcpStream;
use std::os::windows::io::OwnedSocket;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use guest_abi::mounts::{FolderName, IdleMark, Survivors, Tag};
use guest_abi::ports;

use super::afunix::{self, Address, Listener};
use super::console::{self, Console, Log};
use super::process::{self, Vmm};
use super::proto::{self, Exit};
use super::win::{self, HYPERVISOR};
use super::{relay, ttrpc};
use crate::dial::DialError;
use crate::error::{CONTROL, Error, FileOp, GuestConsole, HostFile, MachineFiles, PowerEvent};
use crate::lifecycle::{
    BOOT_TIMEOUT, GUEST_DIAL_PATIENCE, PULSE, RPC_SOCKET, SESSION_BYTES, STOP_GRACE, SessionDisk,
    VSOCK, WaitFailure, aside_spelling, await_control, stop_within, sweep, unix_seconds,
};
use crate::machine::{
    Booted, HALT_DIAL_PATIENCE, Hypervisor, Machine, MountError, Socket, StopEvidence,
    TunnelHandler, UnmountError, WithdrawalProof, send_halt,
};
use crate::media;
use crate::shares::{ChangeFailure, PLUG_PATIENCE, ShareBackend, Shares, numbered};
use crate::site::{Silent, site};
use crate::spec::{BootArtifact, SIZE, Share, boot_line};

/// # Errors
/// Returns [`Error::HypervisorPlatformOff`], then [`Error::NoVmm`].
pub(crate) fn available() -> Result<PathBuf, Error> {
    if !hypervisor_present() {
        return Err(Error::HypervisorPlatformOff);
    }
    locate()
}

/// Asks WHP itself, loaded only from System32, so a planted DLL cannot answer.
fn hypervisor_present() -> bool {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows_sys::core::HRESULT;

    /// Declared from `WinHvPlatform.h`, so no hypervisor bindings are linked.
    type GetCapability = unsafe extern "system" fn(
        code: i32,
        buffer: *mut std::ffi::c_void,
        size: u32,
        written: *mut u32,
    ) -> HRESULT;
    const HYPERVISOR_PRESENT: i32 = 0;

    let name = win::wide("WinHvPlatform.dll".as_ref());
    // SAFETY: a NUL-terminated name, searched for only in System32.
    let module = unsafe {
        LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        return false;
    }
    // SAFETY: a live module and a NUL-terminated export name.
    let entry = unsafe { GetProcAddress(module, c"WHvGetCapability".as_ptr().cast()) };
    let present = entry.is_some_and(|entry| {
        // SAFETY: the export has `GetCapability`'s signature.
        let get = unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, GetCapability>(entry)
        };
        let (mut present, mut written) = (0u32, 0u32);
        // SAFETY: this code fills a four-byte BOOL; both slots are writable.
        let hr = unsafe {
            get(
                HYPERVISOR_PRESENT,
                (&raw mut present).cast(),
                4,
                &raw mut written,
            )
        };
        hr >= 0 && present != 0
    });
    // SAFETY: nothing from the module outlives this call.
    unsafe { FreeLibrary(module) };
    present
}

/// Beside the running executable, then in its checkout's `target/openvmm`; never on `PATH`.
fn locate() -> Result<PathBuf, Error> {
    let exe = std::env::current_exe().map_err(|cause| {
        Error::backend(
            HYPERVISOR,
            format!(
                "the host could not tell where it is installed, and so where OpenVMM is: {cause}"
            ),
        )
    })?;
    let looked_in: Vec<PathBuf> = [
        site!(Silent::CheckoutRoot, exe.as_path() => parent()).map(|dir| dir.join("openvmm.exe")),
        media::checkout(&exe).map(|root| root.join("target").join("openvmm").join("openvmm.exe")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let found = looked_in
        .iter()
        .find(|path| site!(Silent::CheckoutRoot, path => is_file()))
        .cloned();
    found.ok_or(Error::NoVmm { looked_in })
}

pub(crate) struct OpenVmm {
    artifact: BootArtifact,
    vmm: PathBuf,
    sessions: PathBuf,
    logs: PathBuf,
}

impl OpenVmm {
    /// Construction sweeps abandoned session directories before starting a new session.
    pub(crate) fn new(artifact: BootArtifact, vmm: PathBuf, sessions: PathBuf) -> Self {
        sweep(&sessions);
        let logs = site!(Silent::LocalAppDataVar, std::env::var_os("LOCALAPPDATA"))
            .map_or_else(
                || site!(Silent::LocalAppDataFallback, std::env::temp_dir()),
                PathBuf::from,
            )
            .join("Synod")
            .join("Machine");
        Self {
            artifact,
            vmm,
            sessions,
            logs,
        }
    }
}

impl Hypervisor for OpenVmm {
    /// # Errors
    /// Returns the media, path, session-disk, `OpenVMM`, guest-dial or mounts-dial refusal.
    fn boot(&self, tunnels: TunnelHandler) -> Result<Booted, Error> {
        let artifact = self.artifact.resolve()?;
        // Every session path is a fresh plain name under this one, so only it can be misread.
        let sessions = win::plain(&self.sessions).map_err(|error| match error {
            Error::NoPlainSpelling(path) => Error::SessionsNoPlainSpelling(path),
            error => error,
        })?;
        let session = SessionDisk::create(&sessions, |disk| win::sparse(disk, SESSION_BYTES))?;
        let files = MachineFiles {
            kernel: win::plain(&artifact.kernel)?,
            initramfs: win::plain(&artifact.initramfs)?,
            rootfs: win::plain(&artifact.rootfs)?,
            session: win::plain(session.path())?,
        };
        let text = win::document_text;
        let disks = [
            proto::Disk {
                lun: 0,
                path: text(&files.rootfs)?,
                read_only: true,
            },
            proto::Disk {
                lun: 1,
                path: text(&files.session)?,
                read_only: false,
            },
        ];
        let socket = |name: &str| Address::new(&session.dir().join(name));
        let rpc = socket(RPC_SOCKET)?;
        let vsock = socket(VSOCK)?;
        let listener = |port: u32| socket(&format!("{VSOCK}_{port}"));
        let (control_at, net_at) = (listener(ports::CONTROL)?, listener(ports::NET)?);

        let id = win::fresh_id();
        // A machine without diagnostics still boots.
        let console = Console::create(&id, &self.logs)
            .inspect_err(|why| aside("the guest's console could not be opened", why))
            .ok();
        let pipe = console.as_ref().map(Console::pipe);
        let cmdline = boot_line("ttyS0", unix_seconds());
        let create = proto::create_vm(&proto::MachineConfig {
            memory_mb: u64::from(SIZE.memory_mib),
            processors: clamp_cpus(SIZE.vcpus),
            disks: &disks,
            console_pipe: pipe.as_deref(),
            kernel: text(&files.kernel)?,
            initrd: text(&files.initramfs)?,
            cmdline: &cmdline,
            hvsocket: VSOCK,
        });
        let log = console::open_log(Log::Vmm, &self.logs, &id)
            .inspect_err(|why| aside("OpenVMM's log will not be kept", why))
            .ok();

        // Declared after `session`, so any refusal below ends the process before its disk goes;
        // a refusal keeps both logs, which it may name.
        let deadline = Instant::now() + BOOT_TIMEOUT;
        let vmm = process::start(&self.vmm, session.dir(), log)?;
        let mut rpcs = ttrpc::Client::new(vmm.connect(&rpc, BOOT_TIMEOUT)?);
        let refused = |call: &str, failure: ttrpc::Failure| {
            let why = format!("failed its {call} call: {failure}");
            match failure {
                ttrpc::Failure::Io(_) | ttrpc::Failure::TimedOut => {
                    vmm.failed_unless_exited(&format!("during its {call} call"), why)
                }
                ttrpc::Failure::Status { .. } | ttrpc::Failure::Malformed(_) => vmm.failed(why),
            }
        };
        rpcs.call(ttrpc::Method::CreateVm, &create, deadline)
            .map_err(|failure| match failure {
                ttrpc::Failure::Status { message, .. } => Error::NotConstructed {
                    hypervisor: HYPERVISOR,
                    why: message,
                    files: Box::new(files.clone()),
                },
                failure => refused("CreateVM", failure),
            })?;
        // Both listeners exist before the guest can first dial.
        let bind = |at: &Address| {
            Listener::bind(at).map_err(Error::host_file(HostFile::Socket, FileOp::Bind, at.path()))
        };
        let control = bind(&control_at)?;
        let accepting = AcceptThread::start(bind(&net_at)?, tunnels)?;
        rpcs.call(ttrpc::Method::ResumeVm, &[], deadline)
            .map_err(|failure| refused("ResumeVM", failure))?;
        let control = await_control(
            HYPERVISOR,
            |patience| accept(&vmm, &control, patience),
            || console.as_ref().map(kept),
            vmm.log(),
        )?;
        let mounts = connect(&vsock, ports::MOUNTS).map_err(|why| Error::MountsUndialled {
            hypervisor: HYPERVISOR,
            why: why.to_string(),
            console: console.as_ref().map(kept).map(Box::new),
            hypervisor_log: vmm.log().map(Path::to_path_buf),
        })?;
        let devices = Devices {
            rpcs,
            live: Some(RunningVmm {
                vmm,
                accepting,
                session,
            }),
            next: 0,
        };
        Ok(Booted {
            machine: Box::new(Guest {
                shares: Shares::new(mounts, devices),
                vsock,
                console,
            }),
            control,
        })
    }
}

fn aside(what: &str, why: &Error) {
    eprintln!("vm-manager: {what}: {}", why.worded(aside_spelling));
}

/// Accepts in short slices, so a guest that ends before dialling is reported at once.
fn accept(vmm: &Vmm, listener: &Listener, patience: Duration) -> Result<Socket, WaitFailure> {
    let deadline = Instant::now() + patience;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(WaitFailure::Timeout);
        }
        match listener.accept_within(left.min(PULSE)) {
            Ok(Some(socket)) => return Ok(socket),
            Ok(None) => {}
            Err(cause) => {
                return Err(WaitFailure::Failed(Error::backend(
                    HYPERVISOR,
                    format!("{CONTROL} could not be accepted during boot: {cause}"),
                )));
            }
        }
        match vmm.exited() {
            Ok(None) => {}
            Ok(Some(code)) => {
                return Err(match proto::exit(code) {
                    Exit::Guest(event) => WaitFailure::Ended(event),
                    Exit::Vmm(code) => WaitFailure::Failed(vmm.failed(process::status(code))),
                });
            }
            Err(cause) => {
                return Err(WaitFailure::Failed(vmm.failed(format!(
                    "could not be watched while the guest booted: {cause}"
                ))));
            }
        }
    }
}

fn kept(console: &Console) -> GuestConsole {
    GuestConsole::Kept {
        log: console.log().map(Path::to_path_buf),
        tail: console.tail(),
    }
}

/// The thread that hands each stream of the guest's to its `TunnelHandler`, until dropped.
struct AcceptThread {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AcceptThread {
    /// # Errors
    /// Returns the refusal of the thread.
    fn start(listener: Listener, tunnels: TunnelHandler) -> Result<Self, Error> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("ral-openvmm-net".into())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    match listener.accept_within(PULSE) {
                        Ok(Some(socket)) => tunnels(socket),
                        Ok(None) => {}
                        // The guest's connection failed, and the listener stands.
                        Err(_) => thread::sleep(PULSE),
                    }
                }
            })
            .map_err(|cause| {
                Error::backend(
                    HYPERVISOR,
                    format!("could not start the thread for the guest's network: {cause}"),
                )
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for AcceptThread {
    /// The listener is closed once this returns, so its socket file can go.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Drop the running machine's process, listener, and disk in that order.
struct RunningVmm {
    vmm: Vmm,
    #[expect(dead_code, reason = "held for its drop")]
    accepting: AcceptThread,
    #[expect(dead_code, reason = "held for its drop")]
    session: SessionDisk,
}

/// `OpenVMM`'s half of sharing: each exposure a fresh VPCI virtio-fs device, removed on withdrawal.
struct Devices {
    rpcs: ttrpc::Client<TcpStream>,
    /// Taken by the first stop: `Guest::stop` or `Devices::end`.
    live: Option<RunningVmm>,
    /// The next device's index; never reused within a machine.
    next: u32,
}

impl Devices {
    /// `OpenVMM` adds and removes atomically, so a `Status` changed nothing; any other failure
    /// leaves the device's state unknown.
    fn plug(
        &mut self,
        method: ttrpc::Method,
        payload: &[u8],
        act: &str,
    ) -> Result<(), ChangeFailure> {
        let deadline = Instant::now() + PLUG_PATIENCE;
        self.rpcs
            .call(method, payload, deadline)
            .map(drop)
            .map_err(|failure| match failure {
                ttrpc::Failure::Status { code, message } => ChangeFailure::Refused(Error::backend(
                    HYPERVISOR,
                    format!(
                        "it refused to {act}, answering {} with {} (status {code}): {message}",
                        method.name(),
                        ttrpc::code_name(code)
                    ),
                )),
                failure @ (ttrpc::Failure::Io(_)
                | ttrpc::Failure::TimedOut
                | ttrpc::Failure::Malformed(_)) => ChangeFailure::Unknown(format!(
                    "whether OpenVMM managed to {act} is unknown: its {} call, allowed {}s, \
                     failed because {failure}",
                    method.name(),
                    PLUG_PATIENCE.as_secs()
                )),
            })
    }
}

impl ShareBackend for Devices {
    /// The device's index, below `proto::DEVICES`.
    type Device = u32;

    fn tag(n: &u32) -> Tag {
        numbered(n)
    }

    fn expose(&mut self, folder: &Path, read_only: bool) -> Result<u32, ChangeFailure> {
        let root = win::plain(folder).map_err(ChangeFailure::Refused)?;
        let root = win::document_text(&root).map_err(ChangeFailure::Refused)?;
        let n = self.next;
        let id = proto::instance_id(n).ok_or_else(|| {
            ChangeFailure::Refused(Error::backend(
                HYPERVISOR,
                format!(
                    "this machine has added all the {} devices it can name; start again to share \
                     another folder",
                    proto::DEVICES
                ),
            ))
        })?;
        self.next = n + 1;
        self.plug(
            ttrpc::Method::AddVpciDevice,
            &proto::add_vpci_virtio_fs(&id, Self::tag(&n).as_str(), root, read_only),
            "add the folder's virtio-fs device",
        )?;
        Ok(n)
    }

    fn withdraw(&mut self, &n: &u32) -> Result<(), ChangeFailure> {
        let id = proto::instance_id(n).expect("an exposed device's index is below `DEVICES`");
        self.plug(
            ttrpc::Method::RemoveVpciDevice,
            &proto::remove_vpci(&id),
            "remove the folder's virtio-fs device",
        )
    }

    fn idle(&self) -> Option<&IdleMark> {
        None
    }

    /// A checked kill: the job ended and the process seen to exit.
    fn end(&mut self) -> StopEvidence {
        let Some(live) = self.live.take() else {
            return StopEvidence::Unconfirmed {
                why: "the machine had already been stopped, so its stop was not seen here"
                    .to_owned(),
            };
        };
        match live.vmm.kill() {
            Ok(()) => StopEvidence::Confirmed,
            // A process that had already exited is stopped all the same.
            Err(_) if matches!(live.vmm.exited(), Ok(Some(_))) => StopEvidence::Confirmed,
            Err(cause) => StopEvidence::Unconfirmed {
                why: format!("OpenVMM could not be stopped: {cause}"),
            },
        }
    }
}

/// Exists only once the control and mounts connections are open, so a clean stop may discard its
/// logs.
struct Guest {
    shares: Shares<TcpStream, Devices>,
    vsock: Address,
    console: Option<Console>,
}

impl Guest {
    /// # Errors
    /// Returns the guest's own power event, `OpenVMM`'s failure, or `ForcedStop` past the grace.
    fn stop(&mut self) -> Result<(), Error> {
        let Some(live) = self.shares.exposure().live.take() else {
            return Ok(());
        };
        let vmm = &live.vmm;
        let vsock = self.vsock.clone();
        let outcome = stop_within(
            STOP_GRACE,
            HYPERVISOR,
            move || {
                // `afunix::connect_to` blocks before socket timeouts apply; bound `request` by
                // `HALT_DIAL_PATIENCE` on a detached thread so `STOP_GRACE` always starts on time.
                let (done_tx, done_rx) = std::sync::mpsc::sync_channel(0);
                let _ = std::thread::Builder::new()
                    .name("ral-openvmm-halt".into())
                    .spawn(move || {
                        if let Ok(init) = connect_within(&vsock, ports::INIT, HALT_DIAL_PATIENCE) {
                            send_halt(init);
                        }
                        let _ = done_tx.send(());
                    });
                let _ = done_rx.recv_timeout(HALT_DIAL_PATIENCE);
            },
            || match vmm.exited() {
                Ok(None) => Ok(false),
                Ok(Some(code)) => match proto::exit(code) {
                    Exit::Guest(PowerEvent::PowerOff) => Ok(true),
                    Exit::Guest(event) => Err(Error::backend(HYPERVISOR, event.clause())),
                    Exit::Vmm(code) => Err(vmm.failed(process::status(code))),
                },
                Err(cause) => Err(Error::backend(
                    HYPERVISOR,
                    format!("the host could not tell whether OpenVMM had exited: {cause}"),
                )),
            },
            || {
                vmm.kill()
                    .map_err(|cause| vmm.failed(format!("could not be stopped: {cause}")))
            },
        );
        // A refusal may name either log, so only a clean stop discards them.
        if outcome.is_ok() {
            console::discard(self.console.as_ref().and_then(Console::log));
            console::discard(vmm.log());
        }
        outcome
    }
}

impl Machine for Guest {
    fn dial_engine(&self) -> Result<Socket, DialError> {
        self.connect_guest(ports::FACTORY)
    }

    /// # Errors
    /// Returns the relay's refusal, [`DialError::Unanswered`] or [`DialError::TimedOut`].
    fn connect_guest(&self, port: u32) -> Result<Socket, DialError> {
        connect(&self.vsock, port).map(OwnedSocket::from)
    }

    fn console(&self) -> GuestConsole {
        self.console.as_ref().map_or_else(
            || GuestConsole::Kept {
                log: None,
                tail: Vec::new(),
            },
            kept,
        )
    }

    fn mount(&mut self, name: &FolderName, share: &Share) -> Result<(), MountError> {
        self.shares.mount(name, share)
    }

    fn unmount(
        &mut self,
        name: &FolderName,
        survivors: Survivors,
    ) -> Result<WithdrawalProof, UnmountError> {
        self.shares.unmount(name, survivors)
    }

    /// # Errors
    /// Returns [`Error::ForcedStop`] if the guest had to be stopped for, or how it ended otherwise.
    fn shutdown(mut self: Box<Self>) -> Result<(), Error> {
        self.stop()
    }
}

impl Drop for Guest {
    /// A caller that forgets, or unwinds, does not leave a guest running.
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// A stream to the guest's `port`, through the relay's `CONNECT`/`OK` handshake.
fn connect(vsock: &Address, port: u32) -> Result<TcpStream, DialError> {
    connect_within(vsock, port, GUEST_DIAL_PATIENCE)
}

fn connect_within(vsock: &Address, port: u32, patience: Duration) -> Result<TcpStream, DialError> {
    let deadline = Instant::now() + patience;
    let stream = TcpStream::from(afunix::connect_to(vsock).map_err(DialError::Io)?);
    let timed_out = DialError::TimedOut {
        port,
        within: patience,
    };
    stream
        .set_write_timeout(Some(patience))
        .map_err(DialError::Io)?;
    (&stream)
        .write_all(relay::request(port).as_bytes())
        .map_err(DialError::Io)?;
    let mut reply = Vec::new();
    while reply.last() != Some(&b'\n') {
        if reply.len() == relay::REPLY_LIMIT {
            return Err(unexpected(port, &reply));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timed_out);
        }
        stream.set_read_timeout(Some(left)).map_err(DialError::Io)?;
        // One byte at a time: what follows the newline is the guest's.
        let mut byte = 0;
        match (&stream).read(std::slice::from_mut(&mut byte)) {
            Ok(0) if reply.is_empty() => return Err(DialError::Unanswered { port }),
            Ok(0) => return Err(unexpected(port, &reply)),
            Ok(_) => reply.push(byte),
            Err(cause)
                if matches!(
                    cause.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(timed_out);
            }
            Err(cause) => return Err(DialError::Io(cause)),
        }
    }
    if relay::accepted(&reply).is_none() {
        return Err(unexpected(port, &reply));
    }
    stream.set_read_timeout(None).map_err(DialError::Io)?;
    stream.set_write_timeout(None).map_err(DialError::Io)?;
    Ok(stream)
}

fn unexpected(port: u32, reply: &[u8]) -> DialError {
    DialError::Io(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "OpenVMM answered `CONNECT {port}` with \u{201c}{}\u{201d} rather than `OK` and a \
             connection id",
            String::from_utf8_lossy(reply).trim_end()
        ),
    ))
}

/// WHP refuses a machine with more processors than the host.
fn clamp_cpus(vcpus: u8) -> u32 {
    let host = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    u32::from(vcpus).clamp(1, u32::try_from(host).unwrap_or(u32::MAX))
}
