//! The `ral-init` thread serves the host's `Request::Reap` and one-way `Request::Halt` frames on
//! `ports::INIT`.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;

use guest_abi::init::{HOST_REAP_TIMEOUT, REAP_PATIENCE, Request, write_answer};
use guest_abi::{packet, ports};
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::process::{Signal, getpid, kill_process};

use super::fleet::{Engines, accept_backoff, reap_serial, spawn_or_inline};
use crate::{reap, vsock};

/// Bound before the control dial, so the host can reap or halt as soon as the machine is up.
pub(super) fn listen() -> Result<OwnedFd, String> {
    vsock::listen(ports::INIT).map_err(|err| {
        format!(
            "could not listen for the host's init requests on vsock port {}: {err}",
            ports::INIT
        )
    })
}

/// Returns once the guest must power off.
pub(super) fn serve(listener: &OwnedFd, engines: &Engines) {
    loop {
        match vsock::accept_from_host(listener) {
            Ok(None) => {
                eprintln!("ral-guest: refused an init-request dial that was not the host's");
            }
            Ok(Some(conn)) => {
                // A host that stalls mid-exchange must not hold a thread forever.
                for direction in [Timeout::Recv, Timeout::Send] {
                    let _ = set_socket_timeout(&conn, direction, Some(HOST_REAP_TIMEOUT));
                }
                let engines = engines.clone();
                spawn_or_inline("ral-init-req", move || {
                    converse(File::from(conn), &engines, request_halt);
                });
            }
            Err(err) => match accept_backoff(&err) {
                Some(pause) => {
                    eprintln!("ral-guest: the init request thread will retry an accept: {err}");
                    std::thread::sleep(pause);
                }
                None => {
                    return reap::fail(format!(
                        "the guest stopped accepting the host's init requests: {err}"
                    ));
                }
            },
        }
    }
}

/// `attend` takes it as any stop request.
fn request_halt() {
    let _ = kill_process(getpid(), Signal::TERM);
}

fn converse(mut wire: File, engines: &Engines, halt: impl FnOnce()) {
    loop {
        let request = match packet::read_frame(&mut wire) {
            Ok(frame) => Request::decode(&frame),
            Err(packet::Error::Io(err)) if err.kind() == io::ErrorKind::UnexpectedEof => return,
            Err(err) => return eprintln!("ral-guest: the host's init-request wire closed: {err}"),
        };
        match request {
            Err(why) => {
                return eprintln!("ral-guest: could not read the host's init request: {why}");
            }
            Ok(Request::Halt) => return halt(),
            Ok(Request::Reap(serial)) => {
                let answer = reap_serial(engines, serial, REAP_PATIENCE);
                if let Err(err) = write_answer(&mut wire, &answer) {
                    return eprintln!(
                        "ral-guest: could not answer the host's reap of engine {serial}: {err}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use guest_abi::init::{Answer, NotReaped, Serial, read_answer, write_request};

    use super::*;
    use crate::init::fleet::new_engines;

    #[test]
    fn converse_answers_reap_and_honours_one_way_halt() {
        let (mut host, guest) = UnixStream::pair().unwrap();
        host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let server = std::thread::spawn(move || {
            let mut halted = false;
            converse(File::from(OwnedFd::from(guest)), &new_engines(), || {
                halted = true;
            });
            halted
        });

        write_request(&mut host, &Request::Reap(Serial(0))).unwrap();
        assert_eq!(
            read_answer(&mut host).unwrap(),
            Answer::NotReaped(NotReaped::Unknown(Serial(0)))
        );
        write_request(&mut host, &Request::Halt).unwrap();
        assert!(server.join().unwrap());

        let mut trailing = Vec::new();
        host.read_to_end(&mut trailing).unwrap();
        assert!(trailing.is_empty(), "Request::Halt sends no answer frame");
    }
}
