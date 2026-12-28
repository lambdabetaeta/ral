//! The `ral-mounts` thread answers the host's folder requests one at a time, in arrival order.
//! Requests carry the idle mark: never log one.

use std::fs::File;
use std::os::fd::OwnedFd;

use guest_abi::mounts::{Reply, Request};
use guest_abi::{packet, ports};

use super::engine_table::{SharedEngineTable, accept_backoff, live, thawed};
use crate::folders::{self, MountedFolders};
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

/// Returns once the guest must power off.
pub(super) fn serve(listener: &OwnedFd, engines: &SharedEngineTable) {
    let mut shared = MountedFolders::new();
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
fn converse(
    mut connection: File,
    shared: &mut MountedFolders,
    engines: &SharedEngineTable,
) -> Result<(), String> {
    loop {
        let frame = match packet::read_frame(&mut connection) {
            Ok(frame) => frame,
            Err(err) => {
                eprintln!("ral-guest: the host's folder-request connection closed: {err}");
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
        let sent = packet::write_frame(&mut connection, &reply.encode());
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

fn answer(request: &Request, shared: &mut MountedFolders, engines: &SharedEngineTable) -> Reply {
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
            folders::unmount(
                shared,
                name,
                *survivors,
                || live(engines).freeze_while_open(maintenance::freeze),
                || maintenance::thaw().map(|()| thawed(engines)),
            ),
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
