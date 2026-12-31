//! An exarchate listens on a socket named for it, in a private folder outside file grants.

use super::Ends;
use super::messages::{FromWindow, send};
use crate::app::{App, WINDOWS, parse_dir_name};
use crate::failure::one_line;
use crate::place::Link;
use crate::record::Token;
#[cfg(unix)]
use crate::site::{Silent, site};
use ral_core::own::OwnDir;
use ral_core::path::XdgKind;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(unix)]
pub(super) use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
pub(super) use uds_windows::{UnixListener, UnixStream};

const SUFFIX: &str = ".sock";
/// How long an exarchate that lives may take over its greeting.
pub(super) const PATIENCE: Duration = Duration::from_secs(2);
/// How often a wait for a socket looks at it anew.
const LOOK: Duration = Duration::from_millis(500);

/// An exarchate's socket; the name goes when this does.
pub(crate) struct Socket {
    folder: OwnDir,
    name: String,
    listener: Arc<UnixListener>,
}

/// `name`'s place in `folder`.
fn path_in(folder: &OwnDir, name: &str) -> io::Result<PathBuf> {
    if parse_dir_name(name).is_none() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("{name:?} is not a name that exarch gives an exarchate"),
        ));
    }
    Ok(folder.path().join(format!("{name}{SUFFIX}")))
}

/// `why`, which is of `path` itself if it is not the system's: it is too long for a socket.
fn unfit(path: &Path, why: io::Error) -> io::Error {
    if why.raw_os_error().is_some() {
        return why;
    }
    io::Error::new(
        why.kind(),
        format!(
            "{} is no path for a socket ({why}): give XDG_STATE_HOME a shorter one",
            ral_core::path::shown(path)
        ),
    )
}

impl Socket {
    /// Listen as `name` of `app`, whose lock the caller holds: so a socket of that name at which
    /// nobody answers is a dead life's, and is replaced.
    pub(crate) fn bind(app: App, name: &str) -> io::Result<Self> {
        let folder = app.windows()?;
        let path = path_in(&folder, name)?;
        let name = format!("{name}{SUFFIX}");
        // Looked at first, since macOS binds through a link where Linux refuses.
        if let Some(stat) = folder.try_stat(&name)? {
            let dead = stat.socket
                && UnixStream::connect(&path)
                    .is_err_and(|why| why.kind() == ErrorKind::ConnectionRefused);
            if !dead {
                return Err(io::Error::new(
                    ErrorKind::AddrInUse,
                    format!(
                        "{} is taken, by an exarchate that lives or by what is no socket",
                        ral_core::path::shown(&path)
                    ),
                ));
            }
            folder.remove(&name)?;
        }
        let listener = Arc::new(UnixListener::bind(&path).map_err(|why| unfit(&path, why))?);
        let socket = Self {
            folder,
            name,
            listener,
        };
        // The folder has kept everybody else out since before the socket was there, which on
        // Windows inherits its ACL.
        #[cfg(unix)]
        site!(
            Silent::SocketMode,
            std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        )?;
        Ok(socket)
    }

    pub(super) fn listener(&self) -> Arc<UnixListener> {
        Arc::clone(&self.listener)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.folder.remove(&self.name);
    }
}

/// Whether who connected is in a sandbox of Windows', and so no window of the person's. A
/// grant that writes the folder opens the socket, though its permissions name the person alone.
///
/// # Errors
/// It has ended, or may not be looked at.
#[cfg(windows)]
pub(super) fn from_a_sandbox(stream: &UnixStream) -> io::Result<bool> {
    use std::os::windows::io::{AsHandle as _, AsRawSocket as _, FromRawHandle as _, OwnedHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Networking::WinSock::{SIO_AF_UNIX_GETPEERPID, WSAIoctl};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let (mut pid, mut length) = (0u32, 0);
    let socket = usize::try_from(stream.as_raw_socket()).map_err(io::Error::other)?;
    // SAFETY: the socket is open, and the answer is one `u32`.
    let failed = unsafe {
        WSAIoctl(
            socket,
            SIO_AF_UNIX_GETPEERPID,
            null(),
            0,
            (&raw mut pid).cast(),
            4,
            &raw mut length,
            null_mut(),
            None,
        )
    };
    if failed != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a plain call; a fresh handle is then owned here.
    let process = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(process)
    };
    ral_core::process::in_sandbox(process.as_handle())
}

/// Remove what a dead `name` of `app`, whose folder has gone, left where it listened.
pub(crate) fn forget(app: App, name: &str) {
    if let Ok(Some(state)) = OwnDir::xdg_existing(app.name(), XdgKind::State)
        && let Ok(folder) = state.dir(WINDOWS)
    {
        let _ = folder.remove(&format!("{name}{SUFFIX}"));
    }
}

/// Reach `app`'s exarchate of that name on this machine.
///
/// # Errors
/// It is no exarchate's name, or no such exarchate lives.
pub(crate) fn reach(app: App, name: &str) -> io::Result<UnixStream> {
    let path = path_in(&app.windows()?, name)?;
    UnixStream::connect(&path).map_err(|why| match why.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => silent(name),
        _ => unfit(&path, why),
    })
}

/// Why `name` is not reached, at whose socket nobody is.
fn silent(name: &str) -> io::Error {
    io::Error::new(
        ErrorKind::NotFound,
        format!(
            "no exarchate {name} answers here: `exarch list` lists those that do, and `--resume` \
             restores one that is dissolved"
        ),
    )
}

/// Every exarchate of `app` on this machine that is not known to be dead, with the line of its
/// greeting, if it gave one in time: each as it is found, since they may take long together.
pub(super) fn survey(app: App) -> io::Result<impl Iterator<Item = (String, Option<String>)>> {
    let entries = app.windows()?.list()?;
    Ok(entries.into_iter().filter_map(move |entry| {
        let name = entry.name.strip_suffix(SUFFIX);
        let name = name.filter(|name| parse_dir_name(name).is_some())?;
        match reach(app, name) {
            Err(dead) if dead.kind() == ErrorKind::NotFound => None,
            reached => Some((name.to_owned(), reached.and_then(greeting).ok())),
        }
    }))
}

/// Reads a stream once there is something to read, or its end. The read itself never waits: on
/// Windows one that begins to just as the far end speaks or leaves may not hear of it, ever.
pub(super) struct Reading<'a>(pub(super) &'a UnixStream);

impl Read for Reading<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // A Mac does not tell it once the far end has closed, and then no read waits.
        let limit = self.0.read_timeout().unwrap_or_default();
        let began = Instant::now();
        loop {
            let left = limit.map_or(LOOK, |limit| limit.saturating_sub(began.elapsed()));
            let wait = Timespec::try_from(left.min(LOOK)).map_err(io::Error::other)?;
            // Not `IN`, which on Windows also tells of urgent data, that no read here takes.
            match poll(&mut [PollFd::new(self.0, PollFlags::RDNORM)], Some(&wait)) {
                Ok(0) if left.is_zero() => return Err(ErrorKind::TimedOut.into()),
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) => return self.0.read(buffer),
                Err(why) => return Err(why.into()),
            }
        }
    }
}

/// One direction of a stream between a window and its exarchate, and its clone the other; whichever
/// goes first ends both, so that neither waits for the other, nor for the far end.
#[derive(Clone)]
pub(super) struct SocketStream {
    stream: Arc<UnixStream>,
    /// Link to a remote exarchate, and how long it may be silent.
    link: Option<Arc<(Link, Duration)>>,
}

impl SocketStream {
    pub(super) fn new(stream: UnixStream, link: Option<(Link, Duration)>) -> Self {
        Self {
            stream: Arc::new(stream),
            link: link.map(Arc::new),
        }
    }

    /// Both directions, to be used apart.
    pub(super) fn ends(self) -> Ends {
        (Box::new(self.clone()), Box::new(self))
    }

    /// From now on a link is silent no longer than its limit.
    pub(super) fn limit(&self) {
        if let Some((_, limit)) = self.link.as_deref() {
            // A Mac refuses this once the far end has closed, and then no read waits.
            let _ = self.stream.set_read_timeout(Some(*limit));
            let _ = self.stream.set_write_timeout(Some(*limit));
        }
    }
}

impl Drop for SocketStream {
    fn drop(&mut self) {
        if let Some((link, _)) = self.link.as_deref() {
            link.kill();
        }
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Whether a read outlasted its time, which each system says in its own way.
pub(super) fn outlasted(why: &io::Error) -> bool {
    matches!(why.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

impl Read for SocketStream {
    /// The end of a link is an error, in its last words: it says nothing of the exarchate.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let link = self.link.as_deref();
        let read = match (Reading(&self.stream).read(buffer), link) {
            // The far end left before it had read all that was said to it.
            (Err(why), _) if why.kind() == ErrorKind::ConnectionReset => 0,
            (Err(why), Some((_, limit))) if outlasted(&why) => {
                let limit = limit.as_secs();
                let why = format!("nothing came over the link for {limit} s, so it was given up");
                return Err(io::Error::other(why));
            }
            (read, _) => read?,
        };
        match link {
            Some((link, _)) if read == 0 => {
                let said = one_line(&link.last_words());
                Err(io::Error::other(if said.is_empty() {
                    "the link ended without a word".into()
                } else {
                    said
                }))
            }
            _ => {
                // Not before it has spoken, since ssh may ask for a password.
                self.limit();
                Ok(read)
            }
        }
    }
}

impl Write for SocketStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (&*self.stream).write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.stream).flush()
    }
}

pub(super) fn no_greeting(limit: Duration) -> io::Error {
    let why = format!("no greeting in {} s", limit.as_secs());
    io::Error::new(ErrorKind::TimedOut, why)
}

pub(super) fn greeting(stream: UnixStream) -> io::Result<String> {
    stream.set_read_timeout(Some(PATIENCE))?;
    let mut stream = SocketStream::new(stream, None);
    // Of no shape, so that one who only looks is not counted as a window.
    let hello = FromWindow::Hello {
        shape: 0,
        window: Token::mint()?,
        past: None,
    };
    send(&mut stream, &hello)?;
    let mut line = String::new();
    let read = BufReader::new(stream).read_line(&mut line);
    read.map_err(|why| {
        if outlasted(&why) {
            no_greeting(PATIENCE)
        } else {
            why
        }
    })?;
    match line.pop() {
        Some('\n') => Ok(line),
        _ => Err(ErrorKind::UnexpectedEof.into()),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::app::EXARCH;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};

    const NAME: &str = "2026-12-24-101502-4711";

    /// The folder that the exarchates of a state home of the test's own listen in.
    fn with_folder(state: &std::path::Path) -> PathBuf {
        // SAFETY: the test has a process of its own.
        unsafe { std::env::set_var("XDG_STATE_HOME", state) };
        state.join("exarch/windows")
    }

    #[test]
    fn a_socket_is_its_users_and_takes_the_place_of_a_dead_one_only() {
        ral_core::isolated!(
            a_socket_is_its_users_and_takes_the_place_of_a_dead_one_only,
            || {
                let state = tempfile::tempdir().unwrap();
                let folder = with_folder(state.path());
                let at = folder.join(format!("{NAME}.sock"));
                let socket = Socket::bind(EXARCH, NAME).unwrap();
                #[cfg(unix)]
                for (path, mode) in [(&folder, 0o700), (&at, 0o600)] {
                    let found = std::fs::metadata(path).unwrap().permissions().mode();
                    assert_eq!(found & 0o777, mode, "{}", path.display());
                }
                let taken = Socket::bind(EXARCH, NAME).err().unwrap();
                assert_eq!(taken.kind(), ErrorKind::AddrInUse);
                reach(EXARCH, NAME).unwrap();
                drop(socket);
                assert!(at.symlink_metadata().is_err());
                reach(EXARCH, NAME).unwrap_err();

                std::fs::write(folder.join("notes.sock"), "").unwrap();
                drop(UnixListener::bind(&at).unwrap());
                // `exists` follows reparse points, and a socket is one on Windows.
                assert!(at.symlink_metadata().is_ok());
                assert!(
                    reach(EXARCH, NAME)
                        .unwrap_err()
                        .to_string()
                        .contains("no exarchate")
                );
                assert_eq!(survey(EXARCH).unwrap().count(), 0);
                drop(Socket::bind(EXARCH, NAME).unwrap());

                // Neither a link, a FIFO nor a folder is a dead exarchate's.
                #[cfg(unix)]
                {
                    symlink("elsewhere", &at).unwrap();
                    let taken = Socket::bind(EXARCH, NAME).err().unwrap().to_string();
                    assert!(taken.contains("no socket"), "{taken}");
                    assert!(!folder.join("elsewhere").exists());
                    std::fs::remove_file(&at).unwrap();
                    let made = std::process::Command::new("mkfifo").arg(&at).status();
                    assert!(made.unwrap().success());
                    Socket::bind(EXARCH, NAME).err().unwrap();
                    std::fs::remove_file(&at).unwrap();
                }
                std::fs::create_dir(&at).unwrap();
                Socket::bind(EXARCH, NAME).err().unwrap();
                std::fs::remove_dir(&at).unwrap();
                reach(EXARCH, "../elsewhere").unwrap_err();
            }
        );
    }

    /// The words and the end come before, while and after the read begins to wait.
    #[test]
    fn a_read_hears_the_last_words_and_the_end_whenever_they_come() {
        use std::sync::mpsc;
        let (hand, streams) = mpsc::channel();
        let (reading, began) = mpsc::channel();
        let (ended, end) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in streams {
                reading.send(()).unwrap();
                let mut heard = Vec::new();
                let read = SocketStream::new(stream, None).read_to_end(&mut heard);
                ended.send(read.map(|_| heard)).unwrap();
            }
        });
        for spins in (0..4096).step_by(16) {
            let (near, mut far) = UnixStream::pair().unwrap();
            hand.send(near).unwrap();
            began.recv().unwrap();
            (0..spins).for_each(|_| std::hint::spin_loop());
            far.write_all(b"last").unwrap();
            drop(far);
            let heard = end.recv_timeout(Duration::from_secs(20));
            assert_eq!(heard.expect("the end was missed").unwrap(), b"last");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_dies_unread_says_why() {
        let ssh = [
            "sh",
            "-c",
            "sleep 0.2; echo no route to box >&2; exit 255",
            "ssh",
        ];
        let (near, link) = Link::open(&ssh.map(str::to_owned), &["window"]).unwrap();
        let mut half = SocketStream::new(near, Some((link, Duration::MAX)));
        half.write_all(b"hello\n").unwrap();
        let why = half.read_to_end(&mut Vec::new()).unwrap_err().to_string();
        assert_eq!(why, "no route to box");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_may_be_slow_to_speak_but_is_given_up_once_it_falls_silent() {
        // One write, so that no pause of a busy machine is taken for silence.
        let words = "sleep 1.1; printf 1234; sleep 60";
        let ssh = ["sh", "-c", words, "ssh"].map(str::to_owned);
        let (near, link) = Link::open(&ssh, &["window"]).unwrap();
        let mut half = SocketStream::new(near, Some((link, Duration::from_secs(1))));
        // The limit is on each silence, and not on the whole.
        for word in b"1234" {
            let mut heard = [0];
            half.read_exact(&mut heard).unwrap();
            assert_eq!(heard, [*word]);
            std::thread::sleep(Duration::from_millis(400));
        }
        let mut heard = Vec::new();
        let why = half.read_to_end(&mut heard).unwrap_err().to_string();
        assert_eq!(heard, b"");
        assert_eq!(
            why,
            "nothing came over the link for 1 s, so it was given up"
        );

        // Where nobody can be asked for a password, it is not waited for either.
        let (near, link) = Link::open(&["sleep", "60"].map(str::to_owned), &[]).unwrap();
        let mut half = SocketStream::new(near, Some((link, Duration::from_millis(100))));
        half.limit();
        let why = half.read_to_end(&mut heard).unwrap_err().to_string();
        assert!(why.contains("given up"), "{why}");
    }

    #[test]
    fn a_folder_that_others_may_enter_or_a_path_too_long_is_refused_by_name() {
        ral_core::isolated!(
            a_folder_that_others_may_enter_or_a_path_too_long_is_refused_by_name,
            || {
                let state = tempfile::tempdir().unwrap();
                let folder = with_folder(state.path());
                std::fs::create_dir_all(&folder).unwrap();
                let refused = || Socket::bind(EXARCH, NAME).err().unwrap().to_string();
                // On Windows what `create_dir_all` made already inherits its parent's ACL.
                #[cfg(unix)]
                std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o755)).unwrap();
                assert!(refused().contains("remove it"), "{}", refused());
                std::fs::remove_dir(&folder).unwrap();
                #[cfg(unix)]
                {
                    symlink(state.path(), &folder).unwrap();
                    assert!(refused().contains("windows"), "{}", refused());
                }

                let long = state.path().join("l".repeat(100));
                let _ = with_folder(&long);
                assert!(refused().contains("give XDG_STATE_HOME a shorter one"));
            }
        );
    }

    /// A grant over the whole state home opens the socket, whose permissions do not count then:
    /// so exarch denies its folder, and hangs up on a program in a sandbox all the same.
    #[cfg(windows)]
    #[test]
    fn no_confined_command_speaks_through_the_socket() {
        use ral_core::authority::grant::freeze::GrantResolver;
        use ral_core::authority::grant::value::{Grant, Side, listed};
        use ral_core::test_helper::confinement::{self, Output, denied, probe};
        use ral_core::test_helper::{absolute, layer, stack};

        ral_core::isolated!(no_confined_command_speaks_through_the_socket, || {
            let proof = ral_core::require_confinement!();
            let state = tempfile::tempdir().unwrap();
            let at = with_folder(state.path()).join(format!("{NAME}.sock"));
            let socket = Socket::bind(EXARCH, NAME).unwrap();
            // Asked at once, while who connected still runs.
            let (met, meetings) = std::sync::mpsc::channel();
            let listener = socket.listener();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let answer = stream.and_then(|stream| from_a_sandbox(&stream));
                    if met.send(answer.map_err(|why| why.to_string())).is_err() {
                        break;
                    }
                }
            });
            let met = || meetings.recv_timeout(Duration::from_secs(20)).unwrap();
            let own = reach(EXARCH, NAME).unwrap();
            assert_eq!(met(), Ok(false));
            drop(own);

            let exe = std::env::current_exe().unwrap();
            let connect = probe::request(&["unix", at.to_str().unwrap()]);
            let resolve = probe::request(&["resolve", "localhost"]);
            let ambient = std::process::Command::new(&exe)
                .env("RAL_TEST_PROBE", &connect)
                .output()
                .unwrap();
            let control = Output::from(ambient);
            let _ = met();

            let everything = Grant {
                allow: Side {
                    read: listed([absolute(state.path()), absolute(&exe)]),
                    write: listed([absolute(state.path())]),
                    ..Side::default()
                },
                ..Grant::default()
            };
            let granted = stack([layer(everything)]);
            let cwd = ral_core::path::CwdPath::new(state.path().to_path_buf()).unwrap();
            let resolver = GrantResolver::at(ral_core::environ::EnvVars::new(), cwd);
            let sealed = crate::policy::secure_host_stack(granted.clone(), &[], &resolver).unwrap();

            let here = ral_core::path::shown(state.path());
            let probing = |request: &str| {
                format!(
                    "within [dir: '{here}', env: [:, RAL_TEST_PROBE: #'{request}'#]] {{ {} }}",
                    ral_core::path::shown(&exe)
                )
            };
            let reached = confinement::run(granted, &probing(&connect));
            confinement::admitted(&proof, &reached, "ok\n");
            let stranger = met();
            assert_ne!(stranger, Ok(false), "taken for a window of the person's");
            eprintln!("the exarchate says of a confined program: {stranger:?}");

            // The seal does launch the probe: what follows is not ral's refusal.
            let ran = confinement::run(sealed.clone(), &probing(&resolve));
            confinement::admitted(&proof, &ran, "ok\n");
            let out = confinement::run(sealed, &probing(&connect));
            denied(&proof, &control, &out, "ok\n");
            assert!(out.stderr.contains("os error"), "{out:?}");
        });
    }
}
