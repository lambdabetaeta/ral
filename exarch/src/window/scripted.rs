//! Starts an exarchate on a test thread instead of in a child process.

use super::messages::RunInfo;
use super::serve::Hub;
use super::{Ends, Opening};
use crate::account_store::StoreErrors;
use crate::card::Card;
use crate::child_stderr::ended;
use crate::host::Host;
use ral_core::own::OwnDir;
use ral_core::sync::LockExt as _;
use std::io::{self, PipeReader, Read};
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
    let (from_window, to_run) = io::pipe()?;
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
        let run_info = RunInfo {
            folder: String::new(),
            run: ral_core::path::shown(host.run_dir().path()),
            card: Card(Vec::new()),
            resumed: host.resumed().clone(),
            alone: None,
        };
        let provider_source = Arc::clone(host.provider_source());
        let reread = Arc::new(|_: &_| StoreErrors::new());
        let hub = Hub::new(
            host.directory(),
            provider_source,
            run_info,
            Ok(project),
            reread,
        );
        thread::scope(|scope| {
            let _window = scope.spawn(|| {
                drop(hub.serve(from_window, to_window, true));
                hub.end_run();
            });
            let uncertified = hub.follow(host.feed());
            let _ = hub.ended(uncertified, host.end());
        });
    })?;
    let ends: Ends = (Box::new(ChildOutput { stream, why }), Box::new(to_run));
    Opening::on(ends, notify)
}
