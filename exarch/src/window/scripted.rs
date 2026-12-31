//! Starts an exarchate on a test thread instead of in a child process.

use super::away::Redial;
use super::messages::ExarchateInfo;
use super::serve::Hub;
use super::{Ends, Opening, next_line};
use crate::account_store::StoreErrors;
use crate::card::Card;
use crate::child_stderr::ended;
use crate::host::Host;
use ral_core::own::OwnDir;
use ral_core::sync::LockExt as _;
use std::io::{self, BufReader, PipeReader, Read, Write as _};
use std::sync::{Arc, Mutex};
use std::thread;

/// The exarchate's output, including any startup error.
struct ChildOutput {
    stream: PipeReader,
    why: Arc<Mutex<String>>,
}

impl Read for ChildOutput {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.stream.read(buffer)? {
            0 => ended(&std::mem::take(&mut *self.why.lock_ignore_poison())),
            read => Ok(read),
        }
    }
}

/// Serve the exarchate that `begin` gives, whose models are saved in the folder beside it, and end
/// it once its window has gone.
///
/// # Errors
/// As [`Opening::on`].
pub fn scripted(
    begin: impl FnOnce() -> Result<(Host, OwnDir), String> + Send + 'static,
    notify: impl Fn() + Send + 'static,
) -> io::Result<Opening> {
    Opening::on(served(begin)?, None, notify)
}

/// What a window says, kept in `said` too.
struct Kept {
    out: Box<dyn io::Write + Send>,
    said: Arc<Mutex<Vec<u8>>>,
}

impl io::Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.out.write(bytes)?;
        (self.said.lock_ignore_poison()).extend_from_slice(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// As [`scripted`], but as if elsewhere: the link is cut after the first line that is the `last`,
/// which ends that exarchate, and no dial succeeds. `said` is told what the window says.
///
/// # Errors
/// As [`Opening::on`].
pub fn scripted_elsewhere(
    begin: impl FnOnce() -> Result<(Host, OwnDir), String> + Send + 'static,
    notify: impl Fn() + Send + Sync + 'static,
    mut last: impl FnMut(&str) -> bool + Send + 'static,
    said: Arc<Mutex<Vec<u8>>>,
) -> io::Result<Opening> {
    let (input, out) = served(begin)?;
    let (stream, mut relay) = io::pipe()?;
    let _cutting = thread::Builder::new().spawn(move || {
        let mut input = BufReader::new(input);
        while let Ok(Some(line)) = next_line(&mut input) {
            if relay.write_all(&line).is_err() || last(&String::from_utf8_lossy(&line)) {
                break;
            }
        }
    })?;
    let notify = Arc::new(notify);
    let told = Arc::clone(&notify);
    let out = Box::new(Kept { out, said });
    let mut opening = Opening::on((Box::new(stream), out), None, move || told())?;
    opening.redial = Some(Redial {
        place: "box".into(),
        dial: Arc::new(|| Err(io::Error::other("no dial succeeds here"))),
        notify,
    });
    Ok(opening)
}

fn served(
    begin: impl FnOnce() -> Result<(Host, OwnDir), String> + Send + 'static,
) -> io::Result<Ends> {
    let (from_window, to_exarchate) = io::pipe()?;
    let (stream, to_window) = io::pipe()?;
    let why = Arc::<Mutex<String>>::default();
    let said = Arc::clone(&why);
    let _starting = thread::Builder::new().spawn(move || {
        // Dropped once why is said.
        let to_window = to_window;
        let (host, project) = match begin() {
            Ok(begun) => begun,
            Err(why) => return *said.lock_ignore_poison() = why,
        };
        let info = ExarchateInfo {
            folder: String::new(),
            run: ral_core::path::shown(host.dir().path()),
            card: Card(Vec::new()),
            resumed: host.resumed().clone(),
            alone: None,
            told: Vec::new(),
        };
        let provider_source = Arc::clone(host.provider_source());
        let reread = Arc::new(|_: &_| StoreErrors::new());
        host.save_models_in(project);
        let hub = Hub::new(host.directory(), provider_source, info, reread);
        thread::scope(|scope| {
            let _window = scope.spawn(|| {
                drop(hub.serve(from_window, to_window, true));
                hub.end();
            });
            let uncertified = hub.await_roots(crate::exarchate::IdleLimit::Never);
            let _ = hub.ended(uncertified, host.end());
        });
    })?;
    Ok((
        Box::new(ChildOutput { stream, why }),
        Box::new(to_exarchate),
    ))
}
