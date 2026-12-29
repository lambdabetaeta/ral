//! Drain an abandoned edge and report the first byte past its snapshot.

use super::collect::{Event, StageSender};
use crate::io::pending_bytes;
use std::io::Read;
use std::sync::{Arc, Weak};

/// Upgrade the weak hold for each read; return EOF once it expires, though a
/// descendant keep the write end. On Windows the job's end closes that.
struct WhileHeld(Weak<os_pipe::PipeReader>);

impl Read for WhileHeld {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        while let Some(reader) = self.0.upgrade()
            && crate::io::poll_slice(&*reader, rustix::event::PollFlags::IN)?.is_none()
        {}
        self.0.upgrade().map_or(Ok(0), |r| (&*r).read(buf))
    }
}

/// Discard the snapshot's buffered bytes and report the next write. Keep
/// draining for surviving writers, including shielded cleanup.
///
/// # Errors
/// The system refused the thread.
pub(super) fn listen(
    reader: &Arc<os_pipe::PipeReader>,
    sender: StageSender,
) -> std::io::Result<()> {
    #[cfg(unix)]
    let owed = pending_bytes(reader).unwrap_or(0);
    let hold = Arc::downgrade(reader);
    std::thread::Builder::new().spawn(move || {
        // A synchronous Windows peek can block.
        #[cfg(windows)]
        let owed = hold.upgrade().map_or(0, |r| pending_bytes(&r).unwrap_or(0));
        let mut edge = WhileHeld(hold);
        if std::io::copy(&mut edge.by_ref().take(owed), &mut std::io::sink()).is_err() {
            return;
        }
        if edge.read_exact(&mut [0u8; 1]).is_ok() {
            sender.send(Event::Wrote(sender.ix));
            // Let the event channel close even if draining continues.
            drop(sender);
            let _ = std::io::copy(&mut edge, &mut std::io::sink());
        }
    })?;
    Ok(())
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_helper::eventually;
    use std::io::Write;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    #[test]
    fn the_sentinel_excludes_the_pending_prefix() {
        let (r, mut w) = crate::process::cloexec_pipe().expect("a pipe");
        let hold = Arc::new(r);
        w.write_all(b"prefix").expect("write before arming");
        let (tx, rx) = channel();
        listen(&hold, StageSender { ix: 0, tx }).expect("sentinel");
        drop(w);
        assert!(
            matches!(
                rx.recv_timeout(Duration::from_secs(5)),
                Err(RecvTimeoutError::Disconnected)
            ),
            "expected EOF without a cue for the pending prefix"
        );
        assert_eq!(pending_bytes(&hold).expect("count at EOF"), 0);
    }

    /// A descendant that outlives its stage can keep the write end for good.
    #[test]
    fn a_dropped_hold_ends_the_sentinel_though_a_writer_stays() {
        let (r, mut w) = crate::process::cloexec_pipe().expect("a pipe");
        let hold = Arc::new(r);
        w.write_all(b"prefix").expect("write before arming");
        let (tx, rx) = channel();
        listen(&hold, StageSender { ix: 0, tx }).expect("sentinel");
        let taken = || (pending_bytes(&hold).expect("count") == 0).then_some(());
        eventually(Duration::from_secs(5), taken).expect("the sentinel takes the prefix");
        drop(hold);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Disconnected)
        ));
        drop(w);
    }

    #[test]
    fn the_sentinel_drains_past_its_cue_until_the_hold_is_dropped() {
        let (r, mut w) = crate::process::cloexec_pipe().expect("a pipe");
        let hold = Arc::new(r);
        let (tx, rx) = channel();
        listen(&hold, StageSender { ix: 0, tx }).expect("sentinel");
        w.write_all(b"x").expect("write one byte after arming");
        assert!(
            matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Wrote(0))),
            "a raw write after arming did not produce a cue"
        );
        let (done, landed) = channel();
        let writer = std::thread::spawn(move || {
            let _ = done.send(w.write_all(&vec![0u8; 1 << 20]).is_ok());
            w
        });
        assert_eq!(
            landed.recv_timeout(Duration::from_secs(5)),
            Ok(true),
            "a write past the cue blocked"
        );
        let w = writer.join().expect("the writer");
        drop(hold);
        let deadline = Instant::now() + Duration::from_secs(5);
        let closed = loop {
            match (&w).write(b"y") {
                Ok(_) => assert!(Instant::now() < deadline, "the edge outlived its hold"),
                Err(e) => break e,
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(closed.kind(), std::io::ErrorKind::BrokenPipe);
    }
}
