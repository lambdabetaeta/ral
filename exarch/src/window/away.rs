//! The time that a window is without its exarchate, which is on another machine and is dialled
//! again and again.

use super::messages::{Past, Rejoin};
use super::{Ends, Incoming, hello, read};
use crate::failure::one_line;
use crate::record::{Cursor, Token};
use jiff::Zoned;
use std::convert::Infallible;
use std::io::{self, BufReader};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::Duration;

/// How a window on an exarchate at another machine finds it again.
#[derive(Clone)]
pub(crate) struct Redial {
    /// The name of the place.
    pub(crate) place: String,
    pub(crate) dial: Arc<dyn Fn() -> io::Result<Ends> + Send + Sync>,
    /// Called whenever there is more to hear.
    pub(crate) notify: Arc<dyn Fn() + Send + Sync>,
}

/// The waits before each dial, in seconds; the last again and again.
const PAUSES: [u64; 4] = if cfg!(test) {
    [0, 0, 0, 30]
} else {
    [1, 2, 4, 30]
};

pub(super) struct Away {
    /// What he is told of it.
    pub(super) said: String,
    since: Zoned,
    /// How often it was dialled in vain.
    failed: usize,
    /// Dropped, it ends the wait for the next dial.
    _wait: Sender<Infallible>,
    /// Where the log stood at the new greeting.
    pub(super) written: Option<Cursor>,
}

impl Away {
    /// Dial after a while, longer each time that it was in vain, and read what comes.
    ///
    /// # Errors
    /// The system gives no thread.
    pub(super) fn begin(
        redial: &Redial,
        before: Option<Self>,
        why: &io::Error,
        rejoin: (Token, Rejoin),
    ) -> io::Result<(Self, Receiver<io::Result<Incoming>>)> {
        let (since, failed) = before.map_or_else(
            || (Zoned::now(), 0),
            |before| (before.since, before.failed + 1),
        );
        let pause = Duration::from_secs(PAUSES[failed.min(PAUSES.len() - 1)]);
        let (wait, stop) = mpsc::channel();
        let (sender, incoming) = mpsc::sync_channel(16);
        let again = redial.clone();
        let _dialling = thread::Builder::new()
            .spawn(move || dial_again(pause, &stop, &again, rejoin, sender))?;
        let said = format!(
            "no link to {} since {}, trying again: {}",
            redial.place,
            since.strftime("%H:%M"),
            one_line(&why.to_string())
        );
        let away = Self {
            said,
            since,
            failed,
            _wait: wait,
            written: None,
        };
        Ok((away, incoming))
    }
}

/// Dial after `pause` and read the new stream, unless `stop` has lost its sender.
fn dial_again(
    pause: Duration,
    stop: &Receiver<Infallible>,
    Redial { dial, notify, .. }: &Redial,
    (window, rejoin): (Token, Rejoin),
    incoming: SyncSender<io::Result<Incoming>>,
) {
    if stop.recv_timeout(pause) != Err(RecvTimeoutError::Timeout) {
        return;
    }
    match dial() {
        Ok((input, mut out)) => {
            hello(&mut out, window, Some(Past::Rejoin(rejoin)));
            // Handed on at once, so that dropping the window always ends the reading.
            if incoming.send(Ok(Incoming::Out(out))).is_ok() {
                read(BufReader::new(input), incoming, || notify());
            }
        }
        Err(why) => {
            drop(incoming.send(Err(why)));
            notify();
        }
    }
}
