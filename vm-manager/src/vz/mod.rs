//! Every !Send VZ object lives on one worker; machine operations use its serial queue.
//!
//! Listeners and weak delegates outlive the running machine; boot waits for the control dial,
//! then dials the guest's mounts port. Folders occupy `MAX_FOLDERS` fixed slots, each idle until
//! it serves one. Validation and boot require the process virtualization entitlement.

use std::ffi::c_void;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use guest_abi::mounts::{FolderName, IdleMark, Survivors, Tag};
use guest_abi::ports;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_foundation::{NSNumber, NSObject, NSString, NSURL, NSURLIsExcludedFromBackupKey};
use objc2_virtualization::{
    VZVirtioSocketDevice, VZVirtioSocketListener, VZVirtualMachine, VZVirtualMachineState,
};

use crate::dial::DialError;
use crate::error::{Error, GuestConsole};
use crate::lifecycle::{
    BOOT_TIMEOUT, GUEST_DIAL_PATIENCE, SESSION_BYTES, STOP_GRACE, SessionDisk, WaitFailure,
    await_control, stop_within, sweep, unix_seconds,
};
use crate::machine::{
    Booted, HALT_DIAL_PATIENCE, Hypervisor, MAX_FOLDERS, Machine, MountError, Socket, StopEvidence,
    TunnelHandler, UnmountError, WithdrawalProof, send_halt,
};
use crate::shares::{ChangeFailure, PLUG_PATIENCE, ShareBackend, Shares, numbered};
use crate::site::{Silent, site};
use crate::spec::{BootArtifact, SIZE, Share};

mod config;
mod queue;

use config::{Plan, build_configuration, directory_share, ns_error, validate};
use queue::{
    ListenerDelegate, Ready, dial, dial_within, force_stop, new_listener, on_queue, read_state,
    request_stop, set_share,
};

const HYPERVISOR: &str = "Virtualization.framework";

pub struct Vz {
    artifact: BootArtifact,
    session_dir: PathBuf,
}

impl Vz {
    pub fn new(artifact: BootArtifact, session_dir: impl Into<PathBuf>) -> Self {
        let session_dir = session_dir.into();
        sweep(&session_dir);
        // Time Machine is to skip the disks. One that it takes costs only room.
        if let Some(url) = NSURL::from_directory_path(&session_dir) {
            let skip = NSNumber::numberWithBool(true);
            // SAFETY: this key takes a boolean number.
            let _ = unsafe {
                url.setResourceValue_forKey_error(Some(&skip), NSURLIsExcludedFromBackupKey)
            };
        }
        Self {
            artifact,
            session_dir,
        }
    }
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecTaskCreateFromSelf(allocator: *const c_void) -> *mut c_void;
    fn SecTaskCopyValueForEntitlement(
        task: *const c_void,
        entitlement: *const c_void,
        error: *mut c_void,
    ) -> *mut c_void;
}

pub fn entitled() -> bool {
    let key = NSString::from_str("com.apple.security.virtualization");
    // SAFETY: Security returns owned CF objects; Retained balances each non-null reference.
    unsafe {
        let Some(task) =
            Retained::from_raw(SecTaskCreateFromSelf(std::ptr::null()).cast::<NSObject>())
        else {
            return false;
        };
        let value = SecTaskCopyValueForEntitlement(
            (&raw const *task).cast(),
            (&raw const *key).cast(),
            std::ptr::null_mut(),
        );
        Retained::from_raw(value.cast::<NSObject>())
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .is_some_and(|flag| flag.boolValue())
    }
}

/// 128 bits from the system's randomness, fresh each boot.
fn fresh_mark() -> Result<IdleMark, Error> {
    let mut bits = [0u8; 16];
    // SAFETY: getentropy writes at most `bits.len()` bytes, which is under its 256-byte limit.
    if unsafe { libc::getentropy(bits.as_mut_ptr().cast(), bits.len()) } != 0 {
        return Err(Error::backend(
            HYPERVISOR,
            format!(
                "the idle share's mark could not be drawn from the system's randomness: {}",
                io::Error::last_os_error()
            ),
        ));
    }
    let digits = bits
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .map(|nibble| char::from(b"0123456789abcdef"[usize::from(nibble)]))
        .collect();
    Ok(IdleMark::new(digits).expect("16 bytes in hexadecimal are a mark's 32 digits"))
}

impl Hypervisor for Vz {
    /// # Errors
    /// Returns the session-disk, configuration, guest-boot or mounts-dial refusal.
    fn boot(&self, tunnels: TunnelHandler) -> Result<Booted, Error> {
        let session = SessionDisk::create(&self.session_dir, |disk| disk.set_len(SESSION_BYTES))?;
        let mark = fresh_mark()?;
        let idle = session.idle(&mark)?;

        let plan = Plan {
            kernel: self.artifact.kernel.clone(),
            initramfs: self.artifact.initramfs.clone(),
            rootfs: self.artifact.rootfs.clone(),
            session,
            idle,
            vcpus: SIZE.vcpus,
            memory_mib: SIZE.memory_mib,
            epoch: unix_seconds(),
        };

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<Sockets, Error>>(1);
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
        let thread = thread::Builder::new()
            .name("ral-vz-machine".to_string())
            .spawn(move || run(&plan, tunnels, &ready_tx, &cmd_rx))
            .map_err(|cause| {
                Error::backend(
                    HYPERVISOR,
                    format!("could not start the thread that would own the machine: {cause}"),
                )
            })?;

        let outcome = match ready_rx.recv_timeout(BOOT_PATIENCE) {
            Ok(outcome) => outcome,
            // Left unjoined: a late worker finds `cmd_tx` dropped and stops the machine itself.
            Err(RecvTimeoutError::Timeout) => {
                return Err(Error::backend(
                    HYPERVISOR,
                    format!(
                        "the thread that owns the machine did not report within {}s whether the \
                         guest booted, so the machine's queue may be stuck and the machine may \
                         still be running",
                        BOOT_PATIENCE.as_secs()
                    ),
                ));
            }
            Err(RecvTimeoutError::Disconnected) => Err(Error::backend(
                HYPERVISOR,
                "the machine thread ended before it reported whether the guest booted",
            )),
        };
        match outcome {
            Ok(Sockets { control, mounts }) => Ok(Booted {
                machine: Box::new(Guest {
                    shares: Shares::new(
                        UnixStream::from(mounts),
                        Slots {
                            commands: cmd_tx.clone(),
                            mark,
                            taken: [false; MAX_FOLDERS],
                        },
                    ),
                    control: Some(Control { cmd_tx, thread }),
                }),
                control,
            }),
            Err(error) => {
                let _ = thread.join();
                Err(error)
            }
        }
    }
}

/// The worker's own boot waits, its forced stop on failure, and `PLUG_PATIENCE` for its queue calls.
const BOOT_PATIENCE: Duration = BOOT_TIMEOUT
    .saturating_add(GUEST_DIAL_PATIENCE)
    .saturating_add(STOP_GRACE)
    .saturating_add(PLUG_PATIENCE);

/// The worker's dial, and `PLUG_PATIENCE` for it to reach the command.
const CONNECT_PATIENCE: Duration = GUEST_DIAL_PATIENCE.saturating_add(PLUG_PATIENCE);

/// Every command runs on the worker thread, where the !Send machine lives.
enum Command {
    Stop(SyncSender<Result<(), Error>>),
    Connect {
        port: u32,
        reply: SyncSender<Result<OwnedFd, DialError>>,
    },
    /// Points `slot` at `folder`.
    Share {
        slot: usize,
        folder: PathBuf,
        read_only: bool,
        reply: SyncSender<Result<(), ChangeFailure>>,
    },
    /// Points `slot` back at the idle share.
    Unshare {
        slot: usize,
        reply: SyncSender<Result<(), ChangeFailure>>,
    },
    /// Stops the machine at once and ends the worker, so a later stop finds nothing to stop.
    Force(SyncSender<StopEvidence>),
}

/// The sockets a booted machine starts with.
struct Sockets {
    control: OwnedFd,
    mounts: OwnedFd,
}

fn run(
    plan: &Plan,
    tunnels: TunnelHandler,
    ready: &SyncSender<Result<Sockets, Error>>,
    commands: &Receiver<Command>,
) {
    let config = match build_configuration(plan).and_then(|config| {
        validate(&config)?;
        Ok(config)
    }) {
        Ok(config) => config,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };

    // Virtualization.framework requires one serial dispatch queue per machine.
    let queue = DispatchQueue::new("com.ral.vm-manager.vz", DispatchQueueAttr::SERIAL);
    // SAFETY: the validated configuration and serial queue live on this worker thread.
    let machine = unsafe {
        VZVirtualMachine::initWithConfiguration_queue(VZVirtualMachine::alloc(), &config, &queue)
    };

    // Both listeners and their weakly held delegates outlive the running machine.
    let (events_tx, events_rx) = mpsc::channel::<Ready>();
    let announce = Mutex::new(Some(events_tx.clone()));
    let control_delegate = ListenerDelegate::new(Box::new(move |socket| {
        // One dial is admitted.
        let announce = site!(Silent::AnnounceLock, &announce => lock())
            .ok()
            .and_then(|mut slot| slot.take());
        announce.is_some_and(|announce| announce.send(Ready::Connected(socket)).is_ok())
    }));
    let control_listener = new_listener(&control_delegate);
    let net_delegate = ListenerDelegate::new(Box::new(move |socket| {
        tunnels(socket);
        true
    }));
    let net_listener = new_listener(&net_delegate);

    let outcome = boot_machine(
        &queue,
        &machine,
        &control_listener,
        &net_listener,
        &events_tx,
        &events_rx,
    )
    .and_then(|control| {
        dial(&queue, &machine, ports::MOUNTS)
            .map(|mounts| Sockets { control, mounts })
            .map_err(|why| Error::MountsUndialled {
                hypervisor: HYPERVISOR,
                why: why.to_string(),
                console: Some(Box::new(GuestConsole::Unkept)),
                hypervisor_log: None,
            })
    });
    match outcome {
        Ok(booted) => {
            let _ = ready.send(Ok(booted));
            serve(&queue, &machine, &plan.idle, commands);
        }
        Err(error) => {
            // The refusal is the report; the worker drops the machine either way.
            let _ = force_stop(&queue, &machine);
            let _ = ready.send(Err(error));
        }
    }
}

/// # Errors
/// Returns the framework's start refusal or a guest-dial timeout.
fn boot_machine(
    queue: &DispatchQueue,
    machine: &VZVirtualMachine,
    control_listener: &VZVirtioSocketListener,
    net_listener: &VZVirtioSocketListener,
    events_tx: &Sender<Ready>,
    events_rx: &Receiver<Ready>,
) -> Result<OwnedFd, Error> {
    let machine_ptr = core::ptr::from_ref(machine);
    let control_listener_ptr = core::ptr::from_ref(control_listener);
    let net_listener_ptr = core::ptr::from_ref(net_listener);
    let start_tx = events_tx.clone();
    // The completion handler is copied and held by the framework; it captures
    // only the `Send`, `'static` sender.
    let completion = RcBlock::new(move |error: *mut objc2_foundation::NSError| {
        // SAFETY: the framework passes null on success or a borrowed NSError.
        let result = if error.is_null() {
            Ok(())
        } else {
            Err(Error::backend(HYPERVISOR, ns_error(unsafe { &*error })))
        };
        let _ = start_tx.send(Ready::Started(result));
    });

    on_queue(queue, move || {
        // SAFETY: this synchronous queue call borrows the machine and both listeners through start.
        unsafe {
            let machine = &*machine_ptr;
            let control_listener = &*control_listener_ptr;
            let net_listener = &*net_listener_ptr;
            let devices = machine.socketDevices();
            if let Some(device) = devices.firstObject()
                && let Ok(socket) = device.downcast::<VZVirtioSocketDevice>()
            {
                socket.setSocketListener_forPort(control_listener, ports::CONTROL);
                socket.setSocketListener_forPort(net_listener, ports::NET);
            }
            machine.startWithCompletionHandler(&completion);
        }
    });

    await_control(
        HYPERVISOR,
        |patience| {
            let deadline = Instant::now() + patience;
            loop {
                match events_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(Ready::Connected(socket)) => return Ok(socket),
                    Ok(Ready::Started(Ok(()))) => {}
                    Ok(Ready::Started(Err(error))) => return Err(WaitFailure::Failed(error)),
                    Err(RecvTimeoutError::Timeout) => return Err(WaitFailure::Timeout),
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(WaitFailure::Failed(Error::backend(
                            HYPERVISOR,
                            "the machine's readiness channel closed before the guest connected",
                        )));
                    }
                }
            }
        },
        || Some(GuestConsole::Unkept),
        None,
    )
}

fn serve(
    queue: &DispatchQueue,
    machine: &VZVirtualMachine,
    idle: &Path,
    commands: &Receiver<Command>,
) {
    let answer = loop {
        match commands.recv() {
            Ok(Command::Stop(answer)) => break Some(answer),
            Ok(Command::Connect { port, reply }) => {
                let _ = reply.send(dial(queue, machine, port));
            }
            Ok(Command::Share {
                slot,
                folder,
                read_only,
                reply,
            }) => {
                let _ = reply.send(reshare(queue, machine, slot, &folder, read_only));
            }
            Ok(Command::Unshare { slot, reply }) => {
                let _ = reply.send(reshare(queue, machine, slot, idle, true));
            }
            Ok(Command::Force(reply)) => {
                let _ = reply.send(force_stop(queue, machine));
                return;
            }
            Err(_) => break None,
        }
    };
    let result = stop_gracefully(queue, machine);
    if let Some(answer) = answer {
        let _ = answer.send(result);
    }
}

/// # Errors
/// Returns [`Error::ForcedStop`] or [`Error::Backend`] if a graceful stop fails.
fn stop_gracefully(queue: &DispatchQueue, machine: &VZVirtualMachine) -> Result<(), Error> {
    stop_within(
        STOP_GRACE,
        HYPERVISOR,
        || {
            if let Ok(init) = dial_within(queue, machine, ports::INIT, HALT_DIAL_PATIENCE) {
                send_halt(UnixStream::from(init));
            }
            request_stop(queue, machine);
        },
        || match read_state(queue, machine) {
            VZVirtualMachineState::Stopped => Ok(true),
            VZVirtualMachineState::Error => Err(Error::backend(
                HYPERVISOR,
                "the machine stopped in an error state",
            )),
            _ => Ok(false),
        },
        || match force_stop(queue, machine) {
            StopEvidence::Confirmed => Ok(()),
            StopEvidence::Unconfirmed { why } => Err(Error::backend(
                HYPERVISOR,
                format!("the forced stop was not confirmed: {why}"),
            )),
        },
    )
}

/// A folder VZ cannot name is refused before any device changes.
fn reshare(
    queue: &DispatchQueue,
    machine: &VZVirtualMachine,
    slot: usize,
    folder: &Path,
    read_only: bool,
) -> Result<(), ChangeFailure> {
    let share = directory_share(folder, read_only).map_err(ChangeFailure::Refused)?;
    set_share(queue, machine, slot, Slots::tag(&slot).as_str(), &share)
        .map_err(|why| ChangeFailure::Refused(Error::backend(HYPERVISOR, why)))
}

/// VZ's half of sharing: fixed slots, each on the idle share until it serves a folder.
struct Slots {
    commands: Sender<Command>,
    mark: IdleMark,
    /// Freed on withdrawal, before the guest's `Vacated`: `Shares` ends the machine unless that
    /// confirms the slot idle, so a free slot is always an idle one.
    taken: [bool; MAX_FOLDERS],
}

impl Slots {
    /// The worker's answer within `PLUG_PATIENCE`, or a clause saying whether it managed to `act`
    /// is unknown.
    fn ask<T>(
        &self,
        act: &str,
        command: impl FnOnce(SyncSender<T>) -> Command,
    ) -> Result<T, String> {
        let (reply, answer) = mpsc::sync_channel(1);
        let gone = || {
            format!(
                "whether {HYPERVISOR} managed to {act} is unknown: the thread that owns the \
                 machine ended before it answered"
            )
        };
        self.commands.send(command(reply)).map_err(|_| gone())?;
        answer
            .recv_timeout(PLUG_PATIENCE)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => format!(
                    "whether {HYPERVISOR} managed to {act} is unknown: the thread that owns the \
                     machine did not answer within {}s, so the machine's queue may be stuck",
                    PLUG_PATIENCE.as_secs()
                ),
                RecvTimeoutError::Disconnected => gone(),
            })
    }
}

impl ShareBackend for Slots {
    /// The slot's index, below `MAX_FOLDERS`.
    type Device = usize;

    fn tag(slot: &usize) -> Tag {
        numbered(slot)
    }

    fn expose(&mut self, folder: &Path, read_only: bool) -> Result<usize, ChangeFailure> {
        let slot = self
            .taken
            .iter()
            .position(|taken| !taken)
            .ok_or(ChangeFailure::Refused(Error::TooManyFolders {
                max: MAX_FOLDERS,
            }))?;
        self.ask(&format!("point slot {slot} at the folder"), |reply| {
            Command::Share {
                slot,
                folder: folder.to_path_buf(),
                read_only,
                reply,
            }
        })
        .unwrap_or_else(|why| Err(ChangeFailure::Unknown(why)))?;
        self.taken[slot] = true;
        Ok(slot)
    }

    fn withdraw(&mut self, &slot: &usize) -> Result<(), ChangeFailure> {
        self.ask(
            &format!("point slot {slot} back at the idle share"),
            |reply| Command::Unshare { slot, reply },
        )
        .unwrap_or_else(|why| Err(ChangeFailure::Unknown(why)))?;
        self.taken[slot] = false;
        Ok(())
    }

    fn idle(&self) -> Option<&IdleMark> {
        Some(&self.mark)
    }

    fn end(&mut self) -> StopEvidence {
        self.ask("stop the machine", Command::Force)
            .unwrap_or_else(|why| StopEvidence::Unconfirmed { why })
    }
}

/// A Send handle to the worker that owns every !Send VZ object.
pub struct Guest {
    control: Option<Control>,
    shares: Shares<UnixStream, Slots>,
}

struct Control {
    cmd_tx: Sender<Command>,
    thread: JoinHandle<()>,
}

// A healthy worker answers a stop within the init halt budget, the guest's grace, and the forced stop's.
const _: () = assert!(
    2 * HALT_DIAL_PATIENCE.as_nanos() + 2 * STOP_GRACE.as_nanos() < PLUG_PATIENCE.as_nanos()
);

impl Guest {
    /// Stop and join once; shutdown takes the control before Drop. A worker that does not answer
    /// within `PLUG_PATIENCE` is left unjoined.
    fn stop(&mut self) -> Result<(), Error> {
        let Some(Control { cmd_tx, thread }) = self.control.take() else {
            return Ok(());
        };
        let (answer_tx, answer_rx) = mpsc::sync_channel::<Result<(), Error>>(1);
        let answer = cmd_tx
            .send(Command::Stop(answer_tx))
            .map_or(Ok(Ok(())), |()| answer_rx.recv_timeout(PLUG_PATIENCE));
        match answer {
            Err(RecvTimeoutError::Timeout) => Err(Error::backend(
                HYPERVISOR,
                format!(
                    "the thread that owns the machine did not answer the stop within {}s, so the \
                     machine's queue may be stuck and the machine may still be running",
                    PLUG_PATIENCE.as_secs()
                ),
            )),
            // A worker gone before it answered has no machine left to stop.
            answer => {
                let _ = thread.join();
                answer.unwrap_or(Ok(()))
            }
        }
    }
}

impl Machine for Guest {
    fn dial_engine(&self) -> Result<Socket, DialError> {
        self.connect_guest(ports::FACTORY)
    }

    /// # Errors
    /// Returns the channel, guest-dial, timeout or descriptor-duplication error; a worker that
    /// does not answer within `CONNECT_PATIENCE` is a timeout.
    fn connect_guest(&self, port: u32) -> Result<Socket, DialError> {
        let control = self
            .control
            .as_ref()
            .ok_or(DialError::MachineThreadStopped)?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        control
            .cmd_tx
            .send(Command::Connect {
                port,
                reply: reply_tx,
            })
            .map_err(|_| DialError::MachineThreadStopped)?;
        match reply_rx.recv_timeout(CONNECT_PATIENCE) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => Err(DialError::TimedOut {
                port,
                within: CONNECT_PATIENCE,
            }),
            Err(RecvTimeoutError::Disconnected) => Err(DialError::MachineThreadStopped),
        }
    }

    fn console(&self) -> GuestConsole {
        GuestConsole::Unkept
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
    /// Returns [`Error::ForcedStop`] if the guest did not stop within the grace period.
    fn shutdown(mut self: Box<Self>) -> Result<(), Error> {
        self.stop()
    }
}

impl Drop for Guest {
    /// Dropping a machine stops it too, so a caller that forgets — or unwinds
    /// — does not leave a guest running.
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
