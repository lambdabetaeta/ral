//! Smoke boots require signed, entitled macOS binaries, or the Windows Hypervisor Platform
//! and a staged `openvmm.exe`.
//! macOS: `dev/scripts/sign-virtualization.sh target/debug/examples/boot-smoke`
//! Usage: `boot-smoke <kernel> <initramfs> <rootfs> <folder>…`, two to `MAX_FOLDERS` folders:
//! the first is shared writable as `A`, the rest read-only as `B`, `C`, ….
//! Exits nonzero, after the machine is torn down, if any probe failed.

#![allow(
    clippy::disallowed_macros,
    reason = "[silent:example] an example prints its result"
)]
#![allow(clippy::disallowed_methods, reason = "example program")]

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use guest_abi::init::{Answer, HOST_REAP_TIMEOUT, Request, Serial, read_answer, write_request};
use ral_core::carrier::{WireTransport, dispatch_to_report};
use ral_core::environ::EnvVars;
use ral_core::path::{EnginePath, GuestPath, shown};
use ral_core::protocol::channel::{Liveness, WireStream};
use ral_core::protocol::{Attach, EngineSpec, Program, Ran, Recipe, Report, Run};
use ral_core::shell::runtime::TitlePolicy;
use ral_core::source::SourceOrigin;
use ral_core::{RequestedTerminalAccess, RunIo, RunStdin};
use vm_manager::{
    BootArtifact, Booted, DialError, Error, FolderName, MAX_FOLDERS, Machine, MountError, Share,
    StopEvidence, Survivors, UnmountError,
};

#[cfg(unix)]
type NetStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type NetStream = std::net::TcpStream;

/// Chosen by this example; the guest listener and host dial must agree, clear of `guest_abi::ports`.
const PROBE_PORT: u32 = 1735;

/// No guest process listens here, so a dial must be refused.
const SILENT_PORT: u32 = 1734;

const _: () = assert!(
    PROBE_PORT != guest_abi::ports::CONTROL
        && PROBE_PORT != guest_abi::ports::NET
        && PROBE_PORT != guest_abi::ports::FACTORY
        && PROBE_PORT != guest_abi::ports::INIT
        && PROBE_PORT != guest_abi::ports::MOUNTS
        && PROBE_PORT != SILENT_PORT
);

/// The guest listener answers it with `guest-echo:` and itself.
const GREETING: &str = "hello-from-the-host";

/// The guest registers this tag; spelling it here avoids an exarch dependency.
const INSTALLER_TAG: &str = "exarch-agent";

/// `exarch::app::SCRATCH_VAR`, spelled out for the same reason.
const SCRATCH_VAR: &str = "EXARCH_SCRATCH";

/// Guest self-dials exercise host-CID admission; the wire carries no token.
const GUEST_LISTENER: &str = r#"
import socket, struct, threading, time

PORT = 1735
WINDOW = 8.0

srv = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
srv.bind((socket.VMADDR_CID_ANY, PORT))
srv.listen(8)
srv.settimeout(0.5)
print("listening on vsock port %d" % PORT, flush=True)

def my_cid():
    import fcntl
    # IOCTL_VM_SOCKETS_GET_LOCAL_CID
    with open("/dev/vsock", "rb") as f:
        return struct.unpack("I", fcntl.ioctl(f, 0x7b9, b"\x00\x00\x00\x00"))[0]

try:
    mine = my_cid()
    print("my own cid is %d" % mine, flush=True)
except Exception as e:
    mine = None
    print("could not read my own cid: %r" % (e,), flush=True)

def self_dial(what, cid):
    s = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
    s.settimeout(3)
    try:
        s.connect((cid, PORT))
        s.sendall(b"from-a-guest-process")
        s.close()
        print("self-dial via %s (cid %d): CONNECTED" % (what, cid), flush=True)
    except OSError as e:
        print("self-dial via %s (cid %d): refused, %s" % (what, cid, e), flush=True)

def probes():
    time.sleep(3)
    self_dial("VMADDR_CID_LOCAL", 1)
    if mine is not None:
        self_dial("my own cid", mine)

threading.Thread(target=probes, daemon=True).start()

seen_host = False
deadline = time.time() + WINDOW
while time.time() < deadline:
    try:
        conn, peer = srv.accept()
    except socket.timeout:
        continue
    cid = peer[0]
    data = conn.recv(64)
    conn.sendall(b"guest-echo:" + data)
    conn.close()
    if cid == socket.VMADDR_CID_HOST:
        seen_host = True
        who = "the HOST"
    else:
        who = "a guest process"
    print("accepted from %s (cid %d), read %r" % (who, cid, data), flush=True)

print("host dial: %s" % ("SEEN" if seen_host else "NOT SEEN"), flush=True)
"#;

/// Writes to `/work` and to the read-only `B`; each line ends in the errno's name.
const WRITE_PROBE: &str = r#"
import errno, os

for path in ["/work/.boot-smoke", "/work/B/.boot-smoke"]:
    try:
        os.close(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY))
        os.remove(path)
        print("%s: WRITABLE" % path)
    except OSError as e:
        print("%s: %s" % (path, errno.errorcode.get(e.errno, e.errno)))
"#;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kernel, initramfs, rootfs, folders @ ..] = args.as_slice() else {
        usage();
    };
    if !(2..=MAX_FOLDERS).contains(&folders.len()) {
        usage();
    }
    let artifact = BootArtifact {
        kernel: kernel.into(),
        initramfs: initramfs.into(),
        rootfs: rootfs.into(),
    };
    let hypervisor = match vm_manager::direct(artifact) {
        Ok(hypervisor) => hypervisor,
        Err(err) => {
            eprintln!(
                "could not construct a backend: {}",
                err.worded(|path| shown(path))
            );
            std::process::exit(1);
        }
    };

    println!("booting the machine, with no folder...");
    let Booted { mut machine, wires } = match hypervisor.boot() {
        Ok(booted) => booted,
        Err(err) => {
            eprintln!("boot failed: {}", err.worded(|path| shown(path)));
            std::process::exit(1);
        }
    };
    let workspace = GuestPath::from_static("/work");
    // Kept open across `machine.shutdown()` so `Request::Halt` (not net-wire EOF) stops the guest.
    let net = NetStream::from(wires.net);

    let mut failures = match attach(wires.control, workspace) {
        Ok(transport) => {
            let mut failures = prove_the_host_can_dial_in(machine.as_ref(), &transport);
            failures.extend(dial_and_reap_factory_engine(machine.as_ref()).err());
            failures.extend(share_folders(machine.as_mut(), &transport, folders).err());
            failures
        }
        Err(why) => vec![why],
    };

    println!("booted: the agent can reach the shared folders and nothing else on this computer");
    println!("ral-guest's own console lines print above as the guest runs.");
    println!("press enter to shut the machine down");
    let _ = std::io::stdin().read_line(&mut String::new());

    match machine.shutdown() {
        Ok(()) => println!("stopped cleanly"),
        Err(err) => failures.push(format!(
            "shutdown failed: {}",
            err.worded(|path| shown(path))
        )),
    }
    drop(net);
    if !failures.is_empty() {
        for failure in &failures {
            eprintln!("FAILED: {failure}");
        }
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: boot-smoke <kernel> <initramfs> <rootfs> <folder> <folder>…, with 2 to \
         {MAX_FOLDERS} folders: the first is shared writable, the rest read-only"
    );
    std::process::exit(2);
}

fn read_serial(stream: impl Into<WireStream>, wire: &str) -> Result<(WireStream, Serial), String> {
    let mut stream = stream.into();
    let mut read = || -> std::io::Result<Serial> {
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let serial = Serial::read_prologue(&mut stream)?;
        stream.set_read_timeout(None)?;
        Ok(serial)
    };
    let serial =
        read().map_err(|err| format!("could not read the serial prologue on {wire}: {err}"))?;
    Ok((stream, serial))
}

fn attach(control: impl Into<WireStream>, workspace: GuestPath) -> Result<WireTransport, String> {
    let (control, serial) = read_serial(control, "control")?;
    if serial != Serial(0) {
        return Err(format!(
            "control wire minted engine serial {serial}, expected 0"
        ));
    }
    println!("control wire minted engine serial {serial}");
    let transport = WireTransport::adopt(control, Liveness::default())
        .map_err(|err| format!("could not take control of the machine: {err}"))?;
    let scratch = GuestPath::from_static("/tmp");
    // The guest refuses an attach that does not name its scratch variable.
    let attach = Attach::recipe(
        EngineSpec::new(INSTALLER_TAG, EnginePath::Guest(scratch.clone())),
        Recipe::new(EnginePath::Guest(workspace))
            .with_env(EnvVars::from_pairs([(SCRATCH_VAR, scratch.to_string())]).unwrap()),
    );
    transport.attach(attach);
    transport
        .await_attached()
        .map_err(|severed| format!("the guest refused to attach: {severed}"))?;
    Ok(transport)
}

fn dial_and_reap_factory_engine(machine: &dyn Machine) -> Result<(), String> {
    println!("\ndialling a factory engine and reaping it through guest init...");
    let raw = machine
        .dial_engine()
        .map_err(|err| format!("could not dial the guest engine factory: {err}"))?;
    let (_engine_stream, serial) = read_serial(raw, "factory")?;
    if serial.0 == 0 {
        return Err("factory wire minted engine serial 0, which belongs to control".to_string());
    }
    println!("factory minted engine serial {serial}; reaping via ports::INIT...");

    let init_raw = machine
        .connect_guest(guest_abi::ports::INIT)
        .map_err(|err| format!("could not connect to guest init: {err}"))?;
    let mut init = NetStream::from(init_raw);
    let timeout = Some(HOST_REAP_TIMEOUT);
    init.set_read_timeout(timeout)
        .and_then(|()| init.set_write_timeout(timeout))
        .map_err(|err| format!("could not arm guest init deadlines: {err}"))?;
    write_request(&mut init, &Request::Reap(serial))
        .map_err(|err| format!("could not write Reap({serial}) to guest init: {err}"))?;
    match read_answer(&mut init)
        .map_err(|err| format!("could not read guest init answer for Reap({serial}): {err}"))?
    {
        Answer::Reaped => {
            println!("guest init certified engine serial {serial} reaped");
            Ok(())
        }
        Answer::NotReaped(why) => Err(format!(
            "guest init did not reap engine serial {serial}: {why}"
        )),
    }
}

fn run(source: String) -> Run {
    Run {
        program: Program::Source(source),
        origin: SourceOrigin::named("<boot-smoke>"),
        wall: Some(Duration::from_secs(60)),
        cleanup_grace: Duration::from_secs(5),
        worker_cap: None,
        worker_title: TitlePolicy::Optional,
        io: RunIo::Capture,
        terminal: RequestedTerminalAccess::Denied,
        stdin: RunStdin::Empty,
        trail: None,
        last: false,
    }
}

/// Runs `source` in the guest's root engine and returns its standard output.
fn in_guest(transport: &WireTransport, source: &str) -> Result<String, String> {
    match dispatch_to_report(transport, run(source.to_owned()), Arc::new(()), None) {
        Ok(Report::Ran(Ran {
            ending: ral_core::fact::Ending::Ok(_),
            captured,
            ..
        })) => Ok(captured.map_or_else(String::new, |captured| {
            String::from_utf8_lossy(&captured.stdout.bytes).into_owned()
        })),
        Ok(
            Report::Ran(Ran { rendered, .. })
            | Report::Static { rendered, .. }
            | Report::Faulted { rendered, .. },
        ) => Err(format!("the guest ran {source:?} and failed: {rendered}")),
        Ok(Report::Checked { .. }) => Err(format!("the guest only checked {source:?}")),
        Err(lost) => Err(format!(
            "the guest was lost running {source:?}: {}",
            lost.into_severed()
        )),
    }
}

fn refused(error: &Error) -> String {
    format!("refused: {}", error.worded(|path| shown(path)))
}

fn ended(why: &str, stop: &StopEvidence) -> String {
    format!("the machine ended ({stop:?}): {why}")
}

fn told_mount(error: &MountError) -> String {
    match error {
        MountError::Refused(error) => refused(error),
        MountError::Ended { why, stop } => ended(why, stop),
    }
}

fn told_unmount(error: &UnmountError) -> String {
    match error {
        UnmountError::Refused(error) => refused(error),
        UnmountError::Busy(holders) => format!("busy, held by: {holders}"),
        UnmountError::Ended { why, stop } => ended(why, stop),
    }
}

fn mount(machine: &mut dyn Machine, name: &FolderName, share: &Share) -> Result<(), String> {
    machine
        .mount(name, share)
        .map_err(|error| format!("mounting {} failed: {}", name.as_str(), told_mount(&error)))?;
    println!(
        "mounted {} at /work/{}{}",
        shown(&share.folder),
        name.as_str(),
        if share.read_only { ", read-only" } else { "" }
    );
    Ok(())
}

/// Boot empty; mount A and hold it from a detached process; mount the rest and read A; withdraw
/// A under `Spare` (busy) and `Stop`; re-add it; `/work` and `B` refuse writes.
fn share_folders(
    machine: &mut dyn Machine,
    transport: &WireTransport,
    folders: &[String],
) -> Result<(), String> {
    let shares: Vec<(FolderName, Share)> = folders
        .iter()
        .zip('A'..)
        .map(|(folder, letter)| {
            let share = Share {
                folder: PathBuf::from(folder),
                read_only: letter != 'A',
            };
            (FolderName::new(letter.to_string()).unwrap(), share)
        })
        .collect();
    let [(a, share_a), rest @ ..] = shares.as_slice() else {
        unreachable!("main admits at least two folders");
    };

    println!("\nsharing folders while the machine runs...");
    mount(machine, a, share_a)?;
    in_guest(
        transport,
        "within [dir: #'/work/A'#] { detach #'hold /work/A as its cwd'# sleep ['600'] }",
    )?;
    for (name, share) in rest {
        mount(machine, name, share)?;
    }
    in_guest(transport, "ls /work/A")?;
    println!("A still reads with every folder mounted");

    match machine.unmount(a, Survivors::Spare) {
        Err(UnmountError::Busy(holders)) => println!("withdrawing A while held is busy: {holders}"),
        Ok(withdrawn) => {
            return Err(format!(
                "A was withdrawn ({withdrawn:?}) though a detached process held it"
            ));
        }
        Err(error) => return Err(format!("withdrawing a held A: {}", told_unmount(&error))),
    }
    let withdrawn = machine.unmount(a, Survivors::Stop).map_err(|error| {
        format!(
            "withdrawing A, stopping survivors: {}",
            told_unmount(&error)
        )
    })?;
    println!("A withdrawn after stopping survivors: {withdrawn:?}");
    mount(machine, a, share_a)?;

    let refusals = in_guest(
        transport,
        &format!("python3 << #####'{WRITE_PROBE}'#####\n"),
    )?;
    print!("{refusals}");
    let lines: Vec<&str> = refusals.lines().collect();
    if lines.len() == 2 && lines.iter().all(|line| line.ends_with(": EROFS")) {
        Ok(())
    } else {
        Err(format!(
            "/work and the read-only B should both refuse writes with EROFS, but: {refusals:?}"
        ))
    }
}

/// Dispatch and dial must overlap: dispatch returns only after the listener exits.
/// Returns every failed probe.
fn prove_the_host_can_dial_in(machine: &dyn Machine, transport: &WireTransport) -> Vec<String> {
    let run = run(format!("python3 << #####'{GUEST_LISTENER}'#####\n"));

    println!("\nputting a vsock listener in the guest and dialling it from here...");
    // `dyn Machine` is Send but not Sync, so it stays here while the listener runs on another thread.
    std::thread::scope(|scope| {
        let listening = scope.spawn(|| dispatch_to_report(transport, run, Arc::new(()), None));

        // The guest's accept window exceeds this delay for Python to bind.
        std::thread::sleep(Duration::from_secs(3));
        let expected = format!("guest-echo:{GREETING}");
        let echoed = match dial_and_echo(machine) {
            Ok(echo) if echo == expected => {
                println!("host read back: {echo:?}");
                Ok(())
            }
            Ok(echo) => Err(format!("the guest echoed {echo:?}, not {expected:?}")),
            Err(err) => Err(format!("the dial failed: {err}")),
        };
        let silent = match machine.connect_guest(SILENT_PORT) {
            Ok(_) => Err(format!(
                "port {SILENT_PORT} accepted a dial, though nothing listens there"
            )),
            Err(err) if unanswered(&err) => {
                println!("port {SILENT_PORT}, where nothing listens, refused: {err}");
                Ok(())
            }
            Err(err) => Err(format!(
                "port {SILENT_PORT}, where nothing listens, failed otherwise than unanswered: {err}"
            )),
        };
        let listened = match listening.join() {
            Ok(Ok(Report::Ran(Ran { captured, .. }))) => {
                if let Some(captured) = captured {
                    print!("{}", String::from_utf8_lossy(&captured.stdout.bytes));
                    let stderr = String::from_utf8_lossy(&captured.stderr.bytes);
                    if !stderr.trim().is_empty() {
                        eprint!("guest stderr: {stderr}");
                    }
                }
                Ok(())
            }
            Ok(Ok(Report::Checked { .. })) => {
                Err("the guest only checked the program; the listener never ran".to_string())
            }
            Ok(Ok(Report::Static { rendered, .. })) => {
                Err(format!("the guest never ran the listener: {rendered}"))
            }
            Ok(Ok(Report::Faulted { rendered, .. })) => Err(format!(
                "the guest faulted running the listener: {rendered}"
            )),
            Ok(Err(lost)) => Err(lost.into_severed().to_string()),
            Err(_) => Err("the listening thread panicked".to_string()),
        };
        [echoed, silent, listened]
            .into_iter()
            .filter_map(Result::err)
            .collect()
    })
}

/// `OpenVMM`'s relay says exactly that nothing listened; elsewhere any refusal will do.
fn unanswered(err: &DialError) -> bool {
    cfg!(not(windows)) || matches!(err, DialError::Unanswered { port: SILENT_PORT })
}

fn dial_and_echo(machine: &dyn Machine) -> Result<String, String> {
    let started = Instant::now();
    let dial = machine
        .connect_guest(PROBE_PORT)
        .map_err(|err| format!("{err}"))?;
    println!("host dialled the guest in {:?}", started.elapsed());

    let mut stream = NetStream::from(dial);
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|err| format!("could not arm a read deadline: {err}"))?;
    stream
        .write_all(GREETING.as_bytes())
        .map_err(|err| format!("could not write to the guest: {err}"))?;
    let mut echo = String::new();
    stream
        .read_to_string(&mut echo)
        .map_err(|err| format!("could not read the guest's echo: {err}"))?;
    Ok(echo)
}
