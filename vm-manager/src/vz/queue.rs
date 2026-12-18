use std::os::fd::{BorrowedFd, OwnedFd};
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_virtualization::{
    VZSingleDirectoryShare, VZVirtioFileSystemDevice, VZVirtioSocketConnection,
    VZVirtioSocketDevice, VZVirtioSocketListener, VZVirtioSocketListenerDelegate, VZVirtualMachine,
    VZVirtualMachineState,
};

use super::config::ns_error;
use crate::dial::{DialBackend, DialError};
use crate::error::{Error, Wire};
use crate::lifecycle::{GUEST_DIAL_PATIENCE, STOP_GRACE};
use crate::machine::StopEvidence;
use crate::site::{Silent, site};

pub(super) enum Ready {
    Started(Result<(), Error>),
    Connected(Wire, OwnedFd),
}

pub(super) fn dial(
    queue: &DispatchQueue,
    machine: &VZVirtualMachine,
    port: u32,
) -> Result<OwnedFd, DialError> {
    dial_within(queue, machine, port, GUEST_DIAL_PATIENCE)
}

pub(super) fn dial_within(
    queue: &DispatchQueue,
    machine: &VZVirtualMachine,
    port: u32,
    patience: Duration,
) -> Result<OwnedFd, DialError> {
    let machine_ptr = core::ptr::from_ref(machine);
    let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<OwnedFd, DialError>>();

    on_queue(queue, move || {
        let done_tx = done_tx.clone();
        // SAFETY: on the machine's queue; the framework retains the connect completion block.
        unsafe {
            let machine = &*machine_ptr;
            let devices = machine.socketDevices();
            let Some(device) = devices.firstObject() else {
                let _ = done_tx.send(Err(DialError::MissingSocketDevice));
                return;
            };
            let Ok(socket) = device.downcast::<VZVirtioSocketDevice>() else {
                let _ = done_tx.send(Err(DialError::NonVirtioSocketDevice));
                return;
            };
            let completion = RcBlock::new(
                move |connection: *mut VZVirtioSocketConnection,
                      error: *mut objc2_foundation::NSError| {
                    let outcome = if let Some(connection) = connection.as_ref() {
                        BorrowedFd::borrow_raw(connection.fileDescriptor())
                            .try_clone_to_owned()
                            .map_err(DialError::Io)
                    } else if let Some(error) = error.as_ref() {
                        Err(DialError::Platform {
                            backend: DialBackend::Virtualization,
                            domain: error.domain().to_string(),
                            code: error.code() as i64,
                            detail: error.localizedDescription().to_string(),
                        })
                    } else {
                        Err(DialError::CompletionWithoutResult)
                    };
                    let _ = done_tx.send(outcome);
                },
            );
            socket.connectToPort_completionHandler(port, &completion);
        }
    });

    match done_rx.recv_timeout(patience) {
        Ok(outcome) => outcome,
        Err(RecvTimeoutError::Timeout) => Err(DialError::TimedOut {
            port,
            within: patience,
        }),
        Err(RecvTimeoutError::Disconnected) => Err(DialError::WaitDisconnected { port }),
    }
}

pub(super) fn request_stop(queue: &DispatchQueue, machine: &VZVirtualMachine) {
    let machine_ptr = core::ptr::from_ref(machine);
    on_queue(queue, move || {
        // SAFETY: on the machine's queue; `requestStopWithError` is the
        // polite ACPI-style stop, guarded by `canRequestStop`.
        unsafe {
            let machine = &*machine_ptr;
            if machine.canRequestStop() {
                let _ = machine.requestStopWithError();
            }
        }
    });
}

/// Only the `Stopped` state, or a completion without error within `STOP_GRACE`, confirms it.
pub(super) fn force_stop(queue: &DispatchQueue, machine: &VZVirtualMachine) -> StopEvidence {
    let machine_ptr = core::ptr::from_ref(machine);
    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    on_queue(queue, move || {
        let done_tx = done_tx.clone();
        // SAFETY: on the machine's queue; canStop guards the destructive stop, and the framework
        // retains the completion block.
        unsafe {
            let machine = &*machine_ptr;
            let state = machine.state();
            if state == VZVirtualMachineState::Stopped {
                let _ = done_tx.send(Ok(()));
            } else if machine.canStop() {
                let completion = RcBlock::new(move |error: *mut objc2_foundation::NSError| {
                    let _ =
                        done_tx.send(error.as_ref().map_or(Ok(()), |error| Err(ns_error(error))));
                });
                machine.stopWithCompletionHandler(&completion);
            } else {
                let _ = done_tx.send(Err(format!(
                    "the framework would not stop a machine that is {}",
                    described(state)
                )));
            }
        }
    });
    match done_rx.recv_timeout(STOP_GRACE) {
        Ok(Ok(())) => StopEvidence::Confirmed,
        Ok(Err(why)) => StopEvidence::Unconfirmed { why },
        Err(RecvTimeoutError::Timeout) => StopEvidence::Unconfirmed {
            why: format!(
                "the framework did not confirm the forced stop within {}s",
                STOP_GRACE.as_secs()
            ),
        },
        Err(RecvTimeoutError::Disconnected) => StopEvidence::Unconfirmed {
            why: "the framework released the forced stop's completion without calling it"
                .to_owned(),
        },
    }
}

fn described(state: VZVirtualMachineState) -> String {
    let word = match state {
        VZVirtualMachineState::Stopped => "stopped",
        VZVirtualMachineState::Running => "running",
        VZVirtualMachineState::Paused => "paused",
        VZVirtualMachineState::Error => "in an error state",
        VZVirtualMachineState::Starting => "starting",
        VZVirtualMachineState::Pausing => "pausing",
        VZVirtualMachineState::Resuming => "resuming",
        VZVirtualMachineState::Stopping => "stopping",
        VZVirtualMachineState::Saving => "saving",
        VZVirtualMachineState::Restoring => "restoring",
        VZVirtualMachineState(other) => {
            return format!("in state {other}, which this build does not know");
        }
    };
    word.to_owned()
}

/// Points slot `slot`, tagged `tag`, at `share`. The setter has no completion, so only the guest
/// can confirm that it took effect.
/// # Errors
/// Refuses, before any change, a slot that is missing, not virtio-fs, or tagged otherwise.
pub(super) fn set_share(
    queue: &DispatchQueue,
    machine: &VZVirtualMachine,
    slot: usize,
    tag: &str,
    share: &VZSingleDirectoryShare,
) -> Result<(), String> {
    let machine_ptr = core::ptr::from_ref(machine);
    let share_ptr = core::ptr::from_ref(share);
    let tag = tag.to_owned();
    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    on_queue(queue, move || {
        // SAFETY: this synchronous queue call borrows the machine and the share.
        let outcome = unsafe {
            let devices = (*machine_ptr).directorySharingDevices().to_vec();
            match devices
                .into_iter()
                .nth(slot)
                .map(Retained::downcast::<VZVirtioFileSystemDevice>)
            {
                None => Err(format!(
                    "the machine has no directory-sharing device in slot {slot}"
                )),
                Some(Err(_)) => Err(format!(
                    "the machine's directory-sharing device in slot {slot} is not virtio-fs"
                )),
                Some(Ok(device)) if device.tag().to_string() != tag => Err(format!(
                    "the machine's virtio-fs device in slot {slot} is tagged {}, not {tag}",
                    device.tag()
                )),
                Some(Ok(device)) => {
                    device.setShare(Some(&*share_ptr));
                    Ok(())
                }
            }
        };
        let _ = done_tx.send(outcome);
    });
    done_rx
        .recv()
        .unwrap_or_else(|_| Err("the machine's queue did not run the change".to_owned()))
}

pub(super) fn read_state(
    queue: &DispatchQueue,
    machine: &VZVirtualMachine,
) -> VZVirtualMachineState {
    let machine_ptr = core::ptr::from_ref(machine);
    let slot = AtomicIsize::new(VZVirtualMachineState::Stopped.0);
    let slot_ptr = core::ptr::from_ref(&slot);
    on_queue(queue, move || {
        // SAFETY: the queue call synchronously borrows the machine and atomic result slot.
        let state = unsafe { (*machine_ptr).state() };
        unsafe { &*slot_ptr }.store(state.0, Ordering::SeqCst);
    });
    VZVirtualMachineState(slot.load(Ordering::SeqCst))
}

pub(super) fn on_queue(queue: &DispatchQueue, body: impl Fn() + 'static) {
    let block = RcBlock::new(body);
    let block: *mut DynBlock<dyn Fn()> = core::ptr::from_ref(&*block).cast_mut();
    // SAFETY: exec_sync invokes the live block once and does not retain it.
    unsafe { queue.exec_sync_with_block(block) };
}

pub(super) fn new_listener(
    readiness: &Retained<SocketReadiness>,
) -> Retained<VZVirtioSocketListener> {
    // SAFETY: constructs a listener and sets its (weak) delegate to the
    // readiness object, which the caller keeps alive.
    unsafe {
        let listener = VZVirtioSocketListener::new();
        listener.setDelegate(Some(ProtocolObject::from_ref(&**readiness)));
        listener
    }
}

pub(super) struct SocketReadinessIvars {
    wire: Wire,
    announce: Mutex<Option<Sender<Ready>>>,
}

define_class!(
    // SAFETY: NSObject adds no subclassing requirements; this class has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "RalVzSocketReadiness"]
    #[ivars = SocketReadinessIvars]
    pub(super) struct SocketReadiness;

    unsafe impl NSObjectProtocol for SocketReadiness {}

    unsafe impl VZVirtioSocketListenerDelegate for SocketReadiness {
        #[unsafe(method(listener:shouldAcceptNewConnection:fromSocketDevice:))]
        fn should_accept(
            &self,
            _listener: &VZVirtioSocketListener,
            connection: &VZVirtioSocketConnection,
            _device: &VZVirtioSocketDevice,
        ) -> bool {
            // SAFETY: duplicate the live borrowed descriptor before VZ can close its connection object.
            let dup = (unsafe { BorrowedFd::borrow_raw(connection.fileDescriptor()) })
                .try_clone_to_owned();

            // Only on a successful dup is the one-shot announce spent, and
            // only then is the connection accepted.
            if let Ok(control_socket) = dup
                && let Ok(mut slot) = site!(Silent::AnnounceLock, &self.ivars().announce => lock())
                && let Some(announce) = slot.take()
            {
                let _ = announce.send(Ready::Connected(self.ivars().wire, control_socket));
                true
            } else {
                false
            }
        }
    }
);

impl SocketReadiness {
    pub(super) fn new(wire: Wire, announce: Sender<Ready>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(SocketReadinessIvars {
            wire,
            announce: Mutex::new(Some(announce)),
        });
        // SAFETY: `super(this), init` is `NSObject`'s designated initializer
        // on a freshly allocated instance whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }
}
