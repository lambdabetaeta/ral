//! Each connection to `PROXY` is carried to the host's proxy on a vsock stream of its own.
//! `TUNNELS` threads share the listener, so what they cannot take yet waits in its backlog.

use std::io;
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd as _;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use guest_abi::ports::{NET, PROXY};
use rustix::net::sockopt::set_socket_linger;
use rustix::net::{SendFlags, send};

use crate::vsock;

const BACKOFF: Duration = Duration::from_millis(100);

/// A program silent for so long, once the host has ended, is given up.
const FAREWELL: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(30)
};

/// Raises loopback, and listens on it for the guest's programs.
pub(crate) fn listen() -> Result<TcpListener, String> {
    raise_loopback().map_err(|err| format!("could not bring the loopback interface up: {err}"))?;
    TcpListener::bind(PROXY)
        .map_err(|err| format!("could not listen for the guest's programs on {PROXY}: {err}"))
}

/// The kernel gives loopback its address as it comes up.
fn raise_loopback() -> io::Result<()> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    // SAFETY: `ifreq` is plain data, for which zero is valid.
    let mut lo: libc::ifreq = unsafe { std::mem::zeroed() };
    for (to, from) in lo.ifr_name.iter_mut().zip(*b"lo") {
        *to = libc::c_char::try_from(from).expect("the name is ASCII");
    }
    lo.ifr_ifru.ifru_flags = libc::c_short::try_from(libc::IFF_UP).expect("IFF_UP is 1");
    // `Ioctl` is `c_int` on musl and `c_ulong` on GNU.
    let request = libc::Ioctl::try_from(libc::SIOCSIFFLAGS).expect("0x8914 fits either");
    // SAFETY: a live socket and an initialised `ifreq`, which the call only reads.
    if unsafe { libc::ioctl(socket.as_raw_fd(), request, &raw const lo) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn serve(listener: &TcpListener) -> ! {
    loop {
        let Ok((client, _)) = listener.accept() else {
            // Out of descriptors, or a client that left first.
            thread::sleep(BACKOFF);
            continue;
        };
        match vsock::dial_host(NET) {
            Ok(host) => carry(&client, &host.into()),
            Err(err) => eprintln!("ral-guest: could not dial the host's proxy: {err}"),
        }
    }
}

/// Both ways until each has ended. An end is passed on as an end, and a loss as a reset.
fn carry(client: &TcpStream, host: &UnixStream) {
    // Locked across our end, after which a host that is gone may have ended or been lost.
    let sent = Mutex::new(false);
    let answered = AtomicBool::new(false);
    let _ = client.set_read_timeout(Some(FAREWELL));
    thread::scope(|scope| {
        let upload = thread::Builder::new().spawn_scoped(scope, || {
            while let Err(err) = io::copy(&mut &*client, &mut &*host) {
                if err.kind() != io::ErrorKind::WouldBlock || answered.load(Ordering::Relaxed) {
                    let _ = host.shutdown(Shutdown::Both);
                    return;
                }
            }
            let mut sent = sent.lock().unwrap_or_else(PoisonError::into_inner);
            *sent = true;
            let _ = host.shutdown(Shutdown::Write);
            drop(sent);
        });
        let ended = upload.is_ok() && io::copy(&mut &*host, &mut &*client).is_ok() && {
            let sent = sent.lock().unwrap_or_else(PoisonError::into_inner);
            *sent || takes_bytes(host)
        };
        answered.store(true, Ordering::Relaxed);
        if ended {
            let _ = client.shutdown(Shutdown::Write);
        } else {
            // The close then resets; the shutdown wakes the upload.
            let _ = set_socket_linger(client, Some(Duration::ZERO));
            let _ = client.shutdown(Shutdown::Read);
            let _ = host.shutdown(Shutdown::Both);
        }
    });
}

/// Whether the peer still reads. A vsock that is reset reads as one that ended, and only a send
/// tells them apart; an empty one sends nothing.
fn takes_bytes(host: &UnixStream) -> bool {
    send(host, &[], SendFlags::NOSIGNAL).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read as _, Write as _};

    /// A program's connection, the host's end of its tunnel, and the thread that carries it.
    fn tunnel() -> (TcpStream, UnixStream, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let program = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (client, _) = listener.accept().unwrap();
        let (host, stream) = UnixStream::pair().unwrap();
        let limit = Some(Duration::from_secs(5));
        program.set_read_timeout(limit).unwrap();
        host.set_read_timeout(limit).unwrap();
        (
            program,
            host,
            thread::spawn(move || carry(&client, &stream)),
        )
    }

    fn rest(mut from: impl io::Read) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        from.read_to_end(&mut bytes).map(|_| bytes)
    }

    #[test]
    fn each_side_ends_alone_while_the_other_still_sends() {
        let (mut program, mut host, carried) = tunnel();
        program.write_all(b"request").unwrap();
        program.shutdown(Shutdown::Write).unwrap();
        assert_eq!(rest(&host).unwrap(), b"request");
        host.write_all(b"response").unwrap();
        host.shutdown(Shutdown::Write).unwrap();
        assert_eq!(rest(&program).unwrap(), b"response");
        carried.join().unwrap();

        let (mut program, mut host, carried) = tunnel();
        host.write_all(b"response").unwrap();
        host.shutdown(Shutdown::Write).unwrap();
        assert_eq!(rest(&program).unwrap(), b"response");
        program.write_all(b"late").unwrap();
        drop(program);
        assert_eq!(rest(&host).unwrap(), b"late");
        carried.join().unwrap();
    }

    #[test]
    fn a_host_that_closes_whole_before_the_programs_end_resets_the_program() {
        let (mut program, mut host, carried) = tunnel();
        host.write_all(b"half of a down").unwrap();
        host.shutdown(Shutdown::Both).unwrap();
        let mut half = [0; 14];
        program.read_exact(&mut half).unwrap();
        assert_eq!(&half, b"half of a down");
        let lost = rest(&program).unwrap_err();
        assert_eq!(lost.kind(), ErrorKind::ConnectionReset);
        carried.join().unwrap();
    }

    #[test]
    fn a_program_may_be_silent_until_the_host_has_ended_and_not_for_ever_after() {
        let (mut program, mut host, carried) = tunnel();
        thread::sleep(4 * FAREWELL);
        program.write_all(b"late").unwrap();
        host.read_exact(&mut [0; 4]).unwrap();
        host.write_all(b"refused").unwrap();
        host.shutdown(Shutdown::Write).unwrap();
        assert_eq!(rest(&program).unwrap(), b"refused");
        carried.join().unwrap();
        assert_eq!(rest(&host).unwrap(), b"");
    }

    #[test]
    fn a_program_that_leaves_ends_its_tunnel() {
        let (mut program, mut host, carried) = tunnel();
        host.write_all(b"unread, so the close is a reset").unwrap();
        program.peek(&mut [0]).unwrap();
        program.write_all(b"x").unwrap();
        host.read_exact(&mut [0]).unwrap();
        drop(program);
        assert_eq!(rest(&host).unwrap(), b"");
        // The download learns of it no later than its second write.
        while host.write_all(&[0; 4096]).is_ok() {}
        carried.join().unwrap();
    }
}
