//! For tests: a carrier that passes bytes and tells neither end of the other's shutdown or close.

use std::io;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

/// Two ends joined by such a relay.
///
/// # Errors
/// Returns the socket error.
pub fn deaf_pair() -> io::Result<(TcpStream, TcpStream)> {
    let (a, near) = pair()?;
    let (far, b) = pair()?;
    let ends = Arc::new((near, far));
    for back in [false, true] {
        let ends = Arc::clone(&ends);
        thread::Builder::new().spawn(move || {
            let (near, far) = &*ends;
            let (mut from, mut to) = if back { (far, near) } else { (near, far) };
            let _ = io::copy(&mut from, &mut to);
            // What cannot be passed on is lost, as in a relay whose far end has gone.
            let _ = io::copy(&mut from, &mut io::sink());
        })?;
    }
    Ok((a, b))
}

/// A connected pair of sockets, on every system.
///
/// # Errors
/// Returns the socket error.
pub fn pair() -> io::Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let near = TcpStream::connect(listener.local_addr()?)?;
    let (far, _) = listener.accept()?;
    Ok((near, far))
}
