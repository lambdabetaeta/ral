//! Root assembly precedes supervision; networking precedes every engine.

use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};

use guest_abi::boot::{Boot, Net};
use guest_abi::layout;
use rustix::system::{RebootCommand, reboot};
use rustix::time::{ClockId, Timespec, clock_settime};

use super::fleet::{admit, make_engines, new_engines};
use super::halt::{attend, halt};
use super::{mounts, requests};
use crate::{engine, mount, net, pump, reap, sysctl, vsock};

pub(crate) fn serve() -> Result<Infallible, String> {
    // Before any thread exists, so every thread inherits the block.
    reap::block()
        .map_err(|err| format!("could not block the signals ral-guest waits on: {err}"))?;

    // /proc precedes the configuration read that determines the remaining mounts.
    mount::procfs().apply()?;

    let cmdline = std::fs::read_to_string("/proc/cmdline")
        .map_err(|err| format!("could not read the kernel command line: {err}"))?;
    let boot = Boot::read(&cmdline)?;

    announce_root();

    clock_settime(
        ClockId::Realtime,
        Timespec {
            tv_sec: boot.epoch,
            tv_nsec: 0,
        },
    )
    .map_err(|err| {
        format!(
            "could not set the guest's clock to the host's ({}): {err}",
            boot.epoch
        )
    })?;

    for filesystem in mount::plan() {
        filesystem.apply()?;
    }
    mount::ensure_scratch()?;
    mount::cgroups()?;
    mount::work()?;
    eprintln!(
        "ral-guest: guest filesystems up; {} is read-only, and each folder the host shares \
         appears in it",
        layout::WORK
    );

    for setting in sysctl::PLAN {
        setting.apply()?;
    }
    sysctl::landlock_scopes()?;

    // Ctrl-Alt-Del then reaches init as SIGINT, a stop request.
    if let Err(err) = reboot(RebootCommand::CadOff) {
        eprintln!("ral-guest: could not take Ctrl-Alt-Del's power to reboot the guest: {err}");
    }

    let mount_requests = mounts::listen()?;
    let init_requests = requests::listen()?;

    // Control dials first; the engine starts only once its network is ready.
    let control = engine::control_plane(boot.port)?;

    if let Some(net_config) = &boot.net {
        bring_up_network(net_config)?;
    }

    let listener = vsock::listen(guest_abi::ports::FACTORY).map_err(|err| {
        format!(
            "could not listen for the host's engine dials on vsock port {}: {err}. Does the \
             guest have a vsock device?",
            guest_abi::ports::FACTORY
        )
    })?;

    // Engine 0 is admitted before any accept thread exists, so it receives Serial(0).
    let engines = new_engines();
    let (serial, root) = admit(&engines, &control, |session| {
        engine::spawn(&boot, &control, session)
    })
    .expect("a fresh fleet is open")?;
    // Close the parent's copy so it cannot keep the wire alive past the engine's death.
    drop(control);
    eprintln!(
        "ral-guest: engine {serial} running as pid {} on vsock port {}",
        root.as_raw_nonzero(),
        boot.port
    );

    server("ral-engine-factory", "engine factory", {
        let engines = engines.clone();
        move || make_engines(&listener, &boot, &engines)
    })?;
    server("ral-mounts", "folder maintenance", {
        let engines = engines.clone();
        move || mounts::serve(&mount_requests, &engines)
    })?;
    server("ral-init", "init request", {
        let engines = engines.clone();
        move || requests::serve(&init_requests, &engines)
    })?;

    halt(&engines, &attend(&engines)?)
}

/// Runs `serve` on the thread `name`; a panic powers the machine off. The thread then parks, so
/// its port stays bound until power-off, lest a guest process take it.
fn server(name: &str, what: &str, serve: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let panicked = format!(
        "the {what} thread panicked, so the guest's state is unknown; powering the machine off"
    );
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            if catch_unwind(AssertUnwindSafe(serve)).is_err() {
                reap::fail(panicked);
            }
            loop {
                std::thread::park();
            }
        })
        .map(drop)
        .map_err(|err| format!("could not start the {what} thread: {err}"))
}

/// Clear resolver state and bring networking up before any engine starts.
fn bring_up_network(net_config: &Net) -> Result<(), String> {
    let socket = vsock::dial_host(net_config.port()).map_err(|err| {
        format!(
            "could not reach the host's net wire on vsock port {}: {err}. The host must be \
             listening there before the guest boots, exactly as it must for the control plane.",
            net_config.port()
        )
    })?;
    std::fs::write("/etc/resolv.conf", b"")
        .map_err(|err| format!("could not clear /etc/resolv.conf: {err}"))?;
    let tun = net::plan(net_config).apply()?;
    eprintln!(
        "ral-guest: the network is up on vsock port {} as {}",
        net_config.port(),
        net_config.link().address
    );
    pump::start(tun, socket)?;
    eprintln!("ral-guest: net pump running as threads ral-net-out and ral-net-in");
    Ok(())
}

/// Report the root without refusing an unexpected filesystem.
fn announce_root() {
    match std::fs::read_to_string("/proc/mounts") {
        Err(err) => eprintln!("ral-guest: could not read /proc/mounts: {err}"),
        Ok(table) => match mount::root_filesystem(&table) {
            Some(root) if root.is_session_overlay() => {
                eprintln!("ral-guest: / is the session overlay, writable as it should be");
            }
            Some(root) => eprintln!(
                "ral-guest: / is {} and {}, not the session overlay the boot stage should have \
                 assembled; writes outside the folders shared in {} will fail or vanish with \
                 the machine",
                root.fstype,
                if root.writable {
                    "writable"
                } else {
                    "read-only"
                },
                layout::WORK
            ),
            None => eprintln!("ral-guest: /proc/mounts names no root filesystem"),
        },
    }
}
