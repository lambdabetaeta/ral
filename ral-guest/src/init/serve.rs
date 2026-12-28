//! Root assembly precedes supervision; networking precedes every engine.

use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use guest_abi::boot::Boot;
use guest_abi::layout;
use guest_abi::ports::{PROXY, TUNNELS};
use rustix::system::{RebootCommand, reboot};
use rustix::time::{ClockId, Timespec, clock_settime};

use super::engine_table::{admit, make_engines, new_engines};
use super::halt::{attend, halt};
use super::{mounts, requests};
use crate::{engine, mount, reap, sysctl, tunnel, vsock};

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
    mount::ensure_home()?;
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

    bring_up_network()?;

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
    // Close the parent's copy so it cannot keep the connection open past the engine's death.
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

/// The host resolves every name. A program finds its proxy on loopback, whose port PID 1 holds
/// until power-off, so that no other process can take it.
fn bring_up_network() -> Result<(), String> {
    std::fs::write("/etc/resolv.conf", b"")
        .map_err(|err| format!("could not clear /etc/resolv.conf: {err}"))?;
    let listener = Arc::new(tunnel::listen()?);
    for _ in 0..TUNNELS {
        let listener = Arc::clone(&listener);
        server("ral-tunnel", "tunnel", move || tunnel::serve(&listener))?;
    }
    eprintln!("ral-guest: the host's proxy is at {PROXY}");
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
