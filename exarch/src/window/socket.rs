//! Where a run listens: a socket of the run's name, in the folder that its user alone may enter and
//! that no grant over files reaches.

use super::words::{SHAPE, Up, say};
use crate::app::{EXARCH, parse_run_name};
use crate::failure::one_line;
use crate::place::Link;
use crate::record::Token;
use crate::site::{Silent, site};
use ral_core::own::OwnDir;
use ral_core::path::{Kind, XdgKind};
use std::collections::BTreeSet;
use std::fs::Permissions;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const SUFFIX: &str = ".sock";
/// How long a run may take over its greeting before it is listed without one.
const PATIENCE: Duration = Duration::from_secs(2);

/// A run's socket; the name goes when this does.
pub(crate) struct Socket {
    folder: OwnDir,
    name: String,
    listener: UnixListener,
}

/// `run`'s place in `folder`, as the system takes it.
fn address(folder: &OwnDir, run: &str) -> io::Result<(PathBuf, SocketAddr)> {
    if parse_run_name(run).is_none() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("{run:?} is not a name that exarch gives a run"),
        ));
    }
    let path = folder.path().join(format!("{run}{SUFFIX}"));
    let address = SocketAddr::from_pathname(&path).map_err(|why| {
        io::Error::new(
            why.kind(),
            format!(
                "{} is no path for a socket ({why}): give XDG_STATE_HOME a shorter one",
                ral_core::path::shown(&path)
            ),
        )
    })?;
    Ok((path, address))
}

impl Socket {
    /// Listen as `run`, whose lock the caller holds: so a socket of that name at which nobody
    /// answers is a dead life's, and is replaced.
    pub(crate) fn bind(run: &str) -> io::Result<Self> {
        let folder = EXARCH.windows()?;
        let (path, address) = address(&folder, run)?;
        let name = format!("{run}{SUFFIX}");
        // Looked at first, since macOS binds through a link where Linux refuses.
        if let Some(stat) = folder.try_stat(&name)? {
            let dead = stat.kind == Kind::Other
                && UnixStream::connect_addr(&address)
                    .is_err_and(|why| why.kind() == ErrorKind::ConnectionRefused);
            if !dead {
                return Err(io::Error::new(
                    ErrorKind::AddrInUse,
                    format!(
                        "{} is taken, by a run that lives or by what is no socket",
                        ral_core::path::shown(&path)
                    ),
                ));
            }
            folder.remove(&name)?;
        }
        let listener = UnixListener::bind_addr(&address)?;
        let socket = Self {
            folder,
            name,
            listener,
        };
        // The folder has kept everybody else out since before the socket was there.
        site!(
            Silent::SocketMode,
            std::fs::set_permissions(path, Permissions::from_mode(0o600))
        )?;
        Ok(socket)
    }

    pub(super) fn listener(&self) -> io::Result<UnixListener> {
        self.listener.try_clone()
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.folder.remove(&self.name);
    }
}

/// Reach the run of that name on this machine.
///
/// # Errors
/// It is no run's name, or no such run lives.
pub(super) fn reach(run: &str) -> io::Result<UnixStream> {
    let (_, address) = address(&EXARCH.windows()?, run)?;
    UnixStream::connect_addr(&address).map_err(|why| match why.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => io::Error::new(
            ErrorKind::NotFound,
            format!("no run {run} lives here; `exarch runs` lists those that do"),
        ),
        _ => why,
    })
}

/// The names of the runs that listen on this machine: somebody answers a connect. Nothing is
/// greeted, waited for or written.
pub(crate) fn living() -> BTreeSet<String> {
    let folder = || {
        let state = OwnDir::xdg_existing(EXARCH.name(), XdgKind::State).ok()??;
        state.within(&EXARCH.windows_dir()?).ok()
    };
    let Some(folder) = folder() else {
        return BTreeSet::new();
    };
    (folder.list().into_iter().flatten())
        .filter_map(|entry| {
            let run = entry.name.strip_suffix(SUFFIX)?;
            let (_, address) = address(&folder, run).ok()?;
            UnixStream::connect_addr(&address).ok()?;
            Some(run.to_owned())
        })
        .collect()
}

/// Every run on this machine that is not known to be dead, with the line of its greeting, if it gave
/// one in time.
pub(super) fn survey() -> io::Result<Vec<(String, Option<String>)>> {
    let mut runs = Vec::new();
    for entry in EXARCH.windows()?.list()? {
        let run = entry.name.strip_suffix(SUFFIX);
        let Some(run) = run.filter(|run| parse_run_name(run).is_some()) else {
            continue;
        };
        match reach(run) {
            Err(dead) if dead.kind() == ErrorKind::NotFound => {}
            reached => runs.push((run.to_owned(), reached.and_then(greeting).ok())),
        }
    }
    Ok(runs)
}

/// One direction of a stream between a window and its run, and its clone the other; whichever goes
/// first ends both, so that neither waits for the other, nor for the far end.
#[derive(Clone)]
pub(super) struct Half {
    stream: Arc<UnixStream>,
    /// What carries it to a place.
    link: Option<Arc<Link>>,
}

impl Half {
    pub(super) fn new(stream: UnixStream, link: Option<Link>) -> Self {
        Self {
            stream: Arc::new(stream),
            link: link.map(Arc::new),
        }
    }
}

impl Drop for Half {
    fn drop(&mut self) {
        if let Some(link) = &self.link {
            link.kill();
        }
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Read for Half {
    /// The end of a link that had something to say is an error, in its words.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = match (&*self.stream).read(buffer) {
            // The far end left before it had read all that was said to it.
            Err(why) if why.kind() == ErrorKind::ConnectionReset => 0,
            read => read?,
        };
        if let Some(link) = &self.link
            && read == 0
        {
            let words = one_line(&link.last_words());
            if !words.is_empty() {
                return Err(io::Error::other(words));
            }
        }
        Ok(read)
    }
}

impl Write for Half {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (&*self.stream).write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.stream).flush()
    }
}

/// Whether the run of that name is to be reached.
///
/// # Errors
/// It is, and does not greet in time.
pub(super) fn answers(run: &str) -> io::Result<bool> {
    let Ok(stream) = reach(run) else {
        return Ok(false);
    };
    greeting(stream).map(|_| true)
}

fn greeting(mut stream: UnixStream) -> io::Result<String> {
    stream.set_read_timeout(Some(PATIENCE))?;
    let hello = Up::Hello {
        shape: SHAPE,
        window: Token::mint()?,
    };
    say(&mut stream, &hello)?;
    let mut line = String::new();
    let _ = BufReader::new(stream).read_line(&mut line)?;
    match line.pop() {
        Some('\n') => Ok(line),
        _ => Err(ErrorKind::UnexpectedEof.into()),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const RUN: &str = "2026-12-24-101502-4711";

    /// The folder that the runs of a state home of the test's own listen in.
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
                let at = folder.join(format!("{RUN}.sock"));
                let socket = Socket::bind(RUN).unwrap();
                for (path, mode) in [(&folder, 0o700), (&at, 0o600)] {
                    let found = std::fs::metadata(path).unwrap().permissions().mode();
                    assert_eq!(found & 0o777, mode, "{}", path.display());
                }
                let taken = Socket::bind(RUN).err().unwrap();
                assert_eq!(taken.kind(), ErrorKind::AddrInUse);
                reach(RUN).unwrap();
                drop(socket);
                assert!(!at.exists());
                reach(RUN).unwrap_err();

                std::fs::write(folder.join("notes.sock"), "").unwrap();
                drop(UnixListener::bind(&at).unwrap());
                assert!(at.exists());
                assert!(reach(RUN).unwrap_err().to_string().contains("no run"));
                assert_eq!(survey().unwrap(), []);
                drop(Socket::bind(RUN).unwrap());

                // Neither a link nor a folder is a dead run's.
                symlink("elsewhere", &at).unwrap();
                let taken = Socket::bind(RUN).err().unwrap().to_string();
                assert!(taken.contains("no socket"), "{taken}");
                assert!(!folder.join("elsewhere").exists());
                std::fs::remove_file(&at).unwrap();
                std::fs::create_dir(&at).unwrap();
                Socket::bind(RUN).err().unwrap();
                std::fs::remove_dir(&at).unwrap();
                reach("../elsewhere").unwrap_err();
            }
        );
    }

    #[test]
    fn a_link_that_dies_unread_says_why() {
        let (near, far) = UnixStream::pair().unwrap();
        let ssh = [
            "sh",
            "-c",
            "sleep 0.2; echo no route to box >&2; exit 255",
            "ssh",
        ];
        let link = Link::open(&ssh.map(str::to_owned), &["window"], far).unwrap();
        let mut half = Half::new(near, Some(link));
        half.write_all(b"hello\n").unwrap();
        let why = half.read_to_end(&mut Vec::new()).unwrap_err().to_string();
        assert_eq!(why, "no route to box");
    }

    #[test]
    fn a_folder_that_others_may_enter_or_a_path_too_long_is_refused_by_name() {
        ral_core::isolated!(
            a_folder_that_others_may_enter_or_a_path_too_long_is_refused_by_name,
            || {
                let state = tempfile::tempdir().unwrap();
                let folder = with_folder(state.path());
                std::fs::create_dir_all(&folder).unwrap();
                let refused = || Socket::bind(RUN).err().unwrap().to_string();
                std::fs::set_permissions(&folder, Permissions::from_mode(0o755)).unwrap();
                assert!(refused().contains("chmod it to 700"), "{}", refused());
                std::fs::remove_dir(&folder).unwrap();
                symlink(state.path(), &folder).unwrap();
                assert!(refused().contains("windows"), "{}", refused());

                let long = state.path().join("l".repeat(100));
                let _ = with_folder(&long);
                assert!(refused().contains("give XDG_STATE_HOME a shorter one"));
            }
        );
    }
}
