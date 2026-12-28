//! The time that a window is without its exarchate, which is on another machine and is dialled
//! again and again.

use super::messages::Rejoin;
use super::{Dial, Ends, Incoming, hello, read};
use crate::failure::one_line;
use crate::record::{Cursor, Token};
use jiff::{Timestamp, tz::TimeZone};
use std::convert::Infallible;
use std::io::{self, BufReader, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::Duration;
use std::{fmt, thread};

/// How a window on an exarchate at another machine finds it again.
pub(crate) struct Redial {
    /// The name of the place.
    pub(crate) place: String,
    pub(crate) dial: Arc<dyn Fn() -> io::Result<Ends> + Send + Sync>,
}

/// The waits before each dial, in seconds; the last again and again.
const PAUSES: [u64; 4] = if cfg!(test) {
    [0, 0, 0, 30]
} else {
    [1, 2, 4, 30]
};

/// What a window without a link knows of it.
pub struct LostLink {
    place: String,
    since: Timestamp,
    why: String,
}

impl fmt::Display for LostLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { place, since, why } = self;
        let since = since.to_zoned(TimeZone::system()).strftime("%H:%M");
        write!(f, "no link to {place} since {since}, trying again: {why}")
    }
}

pub(super) struct Away {
    pub(super) link: LostLink,
    /// How often it was dialled in vain.
    failed: usize,
    /// Dropped, it ends the wait for the next dial.
    _wait: Sender<Infallible>,
    pub(super) out: Option<Box<dyn Write + Send>>,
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
            || (Timestamp::now(), 0),
            |before| (before.link.since, before.failed + 1),
        );
        let pause = Duration::from_secs(PAUSES[failed.min(PAUSES.len() - 1)]);
        let (wait, stop) = mpsc::channel();
        let (sender, incoming) = mpsc::sync_channel(16);
        let dial = Arc::clone(&redial.dial);
        let _dialling = thread::Builder::new()
            .spawn(move || dial_again(pause, &stop, &*dial, rejoin, sender))?;
        let link = LostLink {
            place: redial.place.clone(),
            since,
            why: one_line(&why.to_string()),
        };
        let away = Self {
            link,
            failed,
            _wait: wait,
            out: None,
            written: None,
        };
        Ok((away, incoming))
    }
}

/// Dial after `pause` and read the new stream, unless `stop` has lost its sender.
fn dial_again(
    pause: Duration,
    stop: &Receiver<Infallible>,
    dial: &Dial<'_>,
    (window, rejoin): (Token, Rejoin),
    incoming: SyncSender<io::Result<Incoming>>,
) {
    if stop.recv_timeout(pause) != Err(RecvTimeoutError::Timeout) {
        return;
    }
    match dial() {
        Ok((input, mut out)) => {
            hello(&mut out, window, Some(rejoin));
            // Handed on at once, so that dropping the window always ends the reading.
            if incoming.send(Ok(Incoming::Out(out))).is_ok() {
                read(BufReader::new(input), incoming, || {});
            }
        }
        Err(why) => drop(incoming.send(Err(why))),
    }
}
