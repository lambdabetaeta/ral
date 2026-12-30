//! Smoke boots require signed, entitled macOS binaries, or the Windows Hypervisor Platform
//! and a staged `openvmm.exe`.
//! macOS: `codesign -s - -f --entitlements exarch/Entitlements.plist target/debug/examples/boot-smoke`
//! Usage: `boot-smoke <kernel> <initramfs> <rootfs> <folder>…`, two to `MAX_FOLDERS` folders:
//! the first is shared writable as `A`, the rest read-only as `B`, `C`, ….
//! Exits nonzero, after the machine is torn down, if any probe failed.

#![allow(
    clippy::disallowed_macros,
    reason = "[silent:example] an example prints its result"
)]
#![allow(clippy::disallowed_methods, reason = "example program")]

use std::path::PathBuf;
use std::time::Duration;

use guest_abi::init::{Answer, HOST_REAP_TIMEOUT, Request, Serial, read_answer, write_request};
use ral_core::carrier::{SocketTransport, dispatch_to_report};
use ral_core::environ::EnvVars;
use ral_core::path::{EnginePath, RemotePath, shown};
use ral_core::process::SessionScope;
use ral_core::protocol::channel::{self, Liveness};
use ral_core::protocol::{Attach, EngineSpec, FreshSession, Program, Report, Run, RunResult};
use ral_core::shell::runtime::TitlePolicy;
use ral_core::source::SourceOrigin;
use ral_core::{RunIo, RunStdin, TerminalAccess};
use vm_manager::{
    BootArtifact, Booted, DialError, Error, FolderName, MAX_FOLDERS, Machine, MountError, Share,
    StopEvidence, Survivors, UnmountError,
};

#[cfg(unix)]
type NetStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type NetStream = std::net::TcpStream;

/// No guest process listens here, so a dial must be refused.
const SILENT_PORT: u32 = 1734;

/// The guest registers this tag; spelling it here avoids an exarch dependency.
const INSTALLER_TAG: &str = "exarch-agent";

/// `exarch::app::SCRATCH_VAR`, spelled out for the same reason.
const SCRATCH_VAR: &str = "EXARCH_SCRATCH";

/// No command may open a vsock, which would reach the host past its gate.
const VSOCK_PROBE: &str = r#"import errno, socket

try:
    socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
    print("vsock: OPEN")
except OSError as e:
    print("vsock: %s" % errno.errorcode.get(e.errno, e.errno))
"#;

/// Writes to `/work` and to the read-only `B`; each line ends in the errno's name.
const WRITE_PROBE: &str = r#"import errno, os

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
    let sessions = std::env::temp_dir().join("ral-boot-smoke");
    std::fs::create_dir_all(&sessions).expect("a folder for the session");
    let hypervisor = match vm_manager::direct(artifact, sessions) {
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
    // No gate: a tunnel is closed at once.
    let refuse = |stream| {
        let _ = NetStream::from(stream).shutdown(std::net::Shutdown::Both);
    };
    let Booted {
        mut machine,
        control,
    } = match hypervisor.boot(Box::new(refuse)) {
        Ok(booted) => booted,
        Err(err) => {
            eprintln!("boot failed: {}", err.worded(|path| shown(path)));
            std::process::exit(1);
        }
    };
    let workspace = RemotePath::from_static("/work");

    let mut failures = match attach(control, workspace) {
        Ok(transport) => {
            let mut failures = Vec::new();
            failures.extend(refuse_a_silent_port(machine.as_ref()).err());
            failures.extend(refuse_a_command_a_vsock(&transport).err());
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

fn read_serial(
    stream: impl Into<channel::Stream>,
    connection: &str,
) -> Result<(channel::Stream, Serial), String> {
    let mut stream = stream.into();
    let serial = stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .and_then(|()| Serial::read_prologue(&mut stream))
        .and_then(|serial| stream.set_read_timeout(None).map(|()| serial))
        .map_err(|err| format!("could not read the serial prologue on {connection}: {err}"))?;
    Ok((stream, serial))
}

fn attach(
    control: impl Into<channel::Stream>,
    workspace: RemotePath,
) -> Result<SocketTransport, String> {
    let (control, _) = read_serial(control, "control")?;
    let transport = SocketTransport::adopt(control, Liveness::default())
        .map_err(|err| format!("could not take control of the machine: {err}"))?;
    let scratch = RemotePath::from_static("/tmp");
    // The guest refuses an attach that does not name its scratch variable.
    let attach = Attach::fresh(
        EngineSpec::new(INSTALLER_TAG),
        FreshSession {
            env: EnvVars::from_pairs([(SCRATCH_VAR, scratch.to_string())]).unwrap(),
            ..FreshSession::new(EnginePath::Remote(workspace))
        },
    );
    transport.attach(attach);
    transport
        .await_attached(None)
        .map_err(|cause| format!("could not attach to the guest engine: {cause}"))?;
    Ok(transport)
}

fn dial_and_reap_factory_engine(machine: &dyn Machine) -> Result<(), String> {
    println!("\ndialling a factory engine and reaping it through guest init...");
    let raw = machine
        .dial_engine()
        .map_err(|err| format!("could not dial the guest engine factory: {err}"))?;
    let (_engine, serial) = read_serial(raw, "factory")?;
    let mut init = NetStream::from(
        machine
            .connect_guest(guest_abi::ports::INIT)
            .map_err(|err| format!("could not connect to guest init: {err}"))?,
    );
    init.set_read_timeout(Some(HOST_REAP_TIMEOUT))
        .map_err(|err| format!("could not arm guest init's deadline: {err}"))?;
    write_request(&mut init, &Request::Reap(serial))
        .map_err(|err| format!("could not ask guest init to reap engine {serial}: {err}"))?;
    match read_answer(&mut init)
        .map_err(|err| format!("guest init never answered the reap of engine {serial}: {err}"))?
    {
        Answer::Reaped => {
            println!("guest init certified engine {serial} reaped");
            Ok(())
        }
        Answer::NotReaped(why) => Err(format!("guest init did not reap engine {serial}: {why}")),
    }
}

/// What a run here may take, in the engine and in the wait for it.
const WALL: Duration = Duration::from_secs(60);

fn run(source: String) -> Run {
    Run {
        program: Program::Source(source),
        origin: SourceOrigin::named("<boot-smoke>"),
        wall: Some(WALL),
        cleanup_grace: Duration::from_secs(5),
        worker_cap: None,
        worker_title: TitlePolicy::Optional,
        io: RunIo::Capture,
        keep_over: None,
        terminal: TerminalAccess::Denied,
        stdin: RunStdin::Empty,
        trail: None,
        last: false,
        aside: false,
    }
}

/// Runs `source` in the guest's root engine and returns its standard output.
fn in_guest(transport: &SocketTransport, source: &str) -> Result<String, String> {
    let within = SessionScope::default().child_for(WALL);
    match dispatch_to_report(transport, run(source.to_owned()), &mut (), &within) {
        Ok(Report::Ran(RunResult {
            ending: ral_core::fact::Ending::Ok(_),
            captured,
            ..
        })) => Ok(captured.map_or_else(String::new, |captured| {
            String::from_utf8_lossy(&captured.stdout.bytes).into_owned()
        })),
        Ok(
            Report::Ran(RunResult { rendered, .. })
            | Report::Static { rendered, .. }
            | Report::Faulted { rendered, .. },
        ) => Err(format!("the guest ran {source:?} and failed: {rendered}")),
        Ok(Report::Checked { .. }) => Err(format!("the guest only checked {source:?}")),
        Err(lost) => Err(format!(
            "the guest was lost running {source:?}: {}",
            lost.into_disconnect()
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
    transport: &SocketTransport,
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

fn refuse_a_silent_port(machine: &dyn Machine) -> Result<(), String> {
    match machine.connect_guest(SILENT_PORT) {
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
    }
}

fn refuse_a_command_a_vsock(transport: &SocketTransport) -> Result<(), String> {
    let told = in_guest(
        transport,
        &format!("python3 << #####'{VSOCK_PROBE}'#####\n"),
    )?;
    print!("{told}");
    if told.trim_end() == "vsock: EPERM" {
        Ok(())
    } else {
        Err(format!(
            "a command in the guest should be refused a vsock with EPERM, but: {told:?}"
        ))
    }
}

/// `OpenVMM`'s relay says exactly that nothing listened; elsewhere any refusal will do.
fn unanswered(err: &DialError) -> bool {
    cfg!(not(windows)) || matches!(err, DialError::Unanswered { port: SILENT_PORT })
}
