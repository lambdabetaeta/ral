//! Each connection to `PROXY` is carried to the host's proxy on a vsock stream of its own.
//! `TUNNELS` threads share the listener, so what they cannot take yet waits in its backlog.

use std::io;
use std::net::{TcpListener, UdpSocket};
use std::os::fd::AsRawFd as _;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use guest_abi::ports::{NET, PROXY};
use guest_abi::tunnel::{carry, split};

use crate::vsock;

const BACKOFF: Duration = Duration::from_millis(100);

/// A program silent for so long, once the host has ended, is given up.
const FAREWELL: Duration = Duration::from_secs(30);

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
        match vsock::dial_host(NET).and_then(|host| split(host, Arc::default())) {
            Ok((inbound, outbound)) => {
                let _ = carry(inbound, outbound, client, Some(FAREWELL));
            }
            Err(err) => eprintln!("ral-guest: could not dial the host's proxy: {err}"),
        }
    }
}
