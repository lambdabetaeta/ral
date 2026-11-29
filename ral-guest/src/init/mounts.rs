//! The `ral-mounts` thread answers the host's folder requests one at a time, in arrival order.
//! Requests carry the idle mark: never log one.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::panic::{AssertUnwindSafe, catch_unwind};

use guest_abi::mounts::{Reply, Request};
use guest_abi::{packet, ports};

use super::fleet::{Engines, accept_backoff, live};
use crate::folders::{self, Shared};
use crate::{maintenance, reap, vsock};

/// Bound before the control dial, so the host can dial it as soon as the machine is up.
pub(super) fn listen() -> Result<OwnedFd, String> {
    vsock::listen(ports::MOUNTS).map_err(|err| {
        format!(
            "could not listen for the host's folder requests on vsock port {}: {err}",
            ports::MOUNTS
        )
    })
}

pub(super) fn start(listener: OwnedFd, engines: Engines) -> Result<(), String> {
    std::thread::Builder::new()
        .name("ral-mounts".into())
        .spawn(move || {
            if catch_unwind(AssertUnwindSafe(|| serve(&listener, &engines))).is_err() {
                reap::fail(
                    "the folder maintenance thread panicked, so the guest cannot tell what is \
                     mounted; powering the machine off"
                        .to_owned(),
                );
            }
            // The port stays bound until power-off, lest a guest process take it.
            loop {
                std::thread::park();
            }
        })
        .map(drop)
        .map_err(|err| format!("could not start the folder maintenance thread: {err}"))
}

/// Returns once the guest must power off.
fn serve(listener: &OwnedFd, engines: &Engines) {
    let mut shared = Shared::new();
    loop {
        match vsock::accept_from_host(listener) {
            Ok(None) => {
                eprintln!("ral-guest: refused a folder-request dial that was not the host's");
            }
            Ok(Some(conn)) => {
                if let Err(why) = converse(File::from(conn), &mut shared, engines) {
                    return reap::fail(why);
                }
            }
            Err(err) => match accept_backoff(&err) {
                Some(pause) => {
                    eprintln!(
                        "ral-guest: the folder maintenance thread will retry an accept: {err}"
                    );
                    std::thread::sleep(pause);
                }
                None => {
                    return reap::fail(format!(
                        "the guest stopped accepting the host's folder requests: {err}"
                    ));
                }
            },
        }
    }
}

/// Serves one connection until the host hangs up; `Err` once a reply was `InDoubt`.
fn converse(mut wire: File, shared: &mut Shared, engines: &Engines) -> Result<(), String> {
    loop {
        let frame = match packet::read_frame(&mut wire) {
            Ok(frame) => frame,
            Err(err) => {
                eprintln!("ral-guest: the host's folder-request wire closed: {err}");
                return Ok(());
            }
        };
        let reply = Request::decode(&frame).map_or_else(
            |why| {
                Reply::Failed(format!(
                    "the guest could not read the host's folder request: {why}"
                ))
            },
            |request| answer(&request, shared, engines),
        );
        let sent = packet::write_frame(&mut wire, &reply.encode());
        if let Reply::InDoubt(why) = reply {
            return Err(format!(
                "a folder change left the guest in doubt ({why}); powering the machine off"
            ));
        }
        if let Err(err) = sent {
            eprintln!("ral-guest: could not reply to the host's folder request: {err}");
            return Ok(());
        }
    }
}

fn answer(request: &Request, shared: &mut Shared, engines: &Engines) -> Reply {
    let (outcome, done) = match request {
        Request::Mount {
            tag,
            name,
            read_only,
            idle,
        } => (
            folders::mount(shared, tag, name, *read_only, idle.as_ref()),
            format!("shared the folder `{}`", name.as_str()),
        ),
        Request::Unmount { name, survivors } => (
            folders::unmount(shared, name, *survivors, || {
                live(engines).while_open(maintenance::freeze)
            }),
            format!("withdrew the folder `{}`", name.as_str()),
        ),
        Request::Vacated { tag, idle } => (
            folders::vacated(shared, tag, idle),
            format!("the share `{}` is idle", tag.as_str()),
        ),
    };
    let reply = outcome.map_or_else(Reply::from, |()| Reply::Done);
    match &reply {
        Reply::Done => eprintln!("ral-guest: {done}"),
        Reply::Busy(text) | Reply::Failed(text) => eprintln!("ral-guest: {text}"),
        // Halt prints it.
        Reply::InDoubt(_) => {}
    }
    reply
}
