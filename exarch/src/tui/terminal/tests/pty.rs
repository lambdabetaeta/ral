//! A terminal that closes, or sends half an escape sequence, holds no wait for its events; and
//! one is restored by a panic of the thread that holds it alone.

use super::super::{TerminalGuard, never_wait_in_a_read, next_event};
use crossterm::event::{Event, KeyCode};
use rustix::{fs, pty, stdio, termios};
use std::fs::File;
use std::io::{ErrorKind, Write as _};
use std::sync::mpsc;
use std::time::Duration;

/// Make stdin and stdout a raw terminal that controls no session, so that its end
/// sends no SIGHUP; return its master.
fn terminal() -> File {
    let master = pty::openpt(pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY).unwrap();
    pty::grantpt(&master).unwrap();
    pty::unlockpt(&master).unwrap();
    let name = pty::ptsname(&master, Vec::new()).unwrap();
    let flags = fs::OFlags::RDWR | fs::OFlags::NOCTTY;
    let slave = fs::open(name, flags, fs::Mode::empty()).unwrap();
    let mut modes = termios::tcgetattr(&slave).unwrap();
    modes.make_raw();
    termios::tcsetattr(&slave, termios::OptionalActions::Now, &modes).unwrap();
    stdio::dup2_stdin(&slave).unwrap();
    stdio::dup2_stdout(&slave).unwrap();
    never_wait_in_a_read().unwrap();
    master.into()
}

#[test]
fn no_wait_for_events_outlasts_its_time_or_the_terminal() {
    ral_core::isolated!(no_wait_for_events_outlasts_its_time_or_the_terminal, || {
        let kept = rustix::io::dup(stdio::stdout()).unwrap();
        let mut master = terminal();
        let (ask, asked) = mpsc::channel::<()>();
        let (tell, told) = mpsc::channel();
        // A wait that never returns must fail the test, not hang it.
        let _reader = std::thread::spawn(move || {
            for () in asked {
                tell.send(next_event(Duration::from_millis(100))).unwrap();
            }
        });
        let next = || {
            ask.send(()).unwrap();
            told.recv_timeout(Duration::from_secs(5))
                .expect("the wait for an event never returned")
        };
        master.write_all(b"a").unwrap();
        let key = Event::Key(KeyCode::Char('a').into());
        assert_eq!(next().unwrap(), Some(key));
        master.write_all(b"\x1b[").unwrap();
        assert_eq!(next().unwrap(), None);
        drop(master);
        assert_eq!(next().unwrap_err().kind(), ErrorKind::BrokenPipe);
        stdio::dup2_stdout(&kept).unwrap();
    });
}

#[test]
fn only_a_panic_of_its_holder_restores_the_terminal() {
    ral_core::isolated!(only_a_panic_of_its_holder_restores_the_terminal, || {
        let kept = rustix::io::dup(stdio::stdout()).unwrap();
        let _master = terminal();
        let modes = || termios::tcgetattr(stdio::stdout()).unwrap();
        let mut cooked = modes();
        cooked.local_modes |= termios::LocalModes::ICANON;
        termios::tcsetattr(stdio::stdout(), termios::OptionalActions::Now, &cooked).unwrap();
        let raw = || !modes().local_modes.contains(termios::LocalModes::ICANON);
        let dir = ral_core::own::OwnDir::for_test("terminal-panic").unwrap();
        let held = std::panic::catch_unwind(|| {
            let _guard = TerminalGuard::enter(&dir).unwrap();
            let other = std::thread::spawn(|| panic!("another thread")).join();
            assert!(other.is_err() && raw());
            panic!("the holder");
        });
        let restored = !raw();
        stdio::dup2_stdout(&kept).unwrap();
        let said = held.unwrap_err();
        assert_eq!(said.downcast_ref(), Some(&"the holder"));
        assert!(restored);
    });
}
