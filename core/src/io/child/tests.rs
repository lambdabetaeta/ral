use super::*;
use crate::io::new_buffer;
use crate::process::{Placement, SessionScope};
use std::cell::RefCell;
use std::io::Write;
use std::sync::{Arc, mpsc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Point {
    BeforeRead,
    AfterRead,
    BeforeCount,
    AfterCount,
}

type Hook = Box<dyn FnMut(Point) -> io::Result<()>>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(super) fn checkpoint(point: Point) -> io::Result<()> {
    HOOK.with_borrow_mut(|hook| hook.as_mut().map_or(Ok(()), |hook| hook(point)))
}

fn start_drain(
    sink: Sink,
    fd: OutFd,
    hook: impl FnMut(Point) -> io::Result<()> + Send + 'static,
) -> (DrainThread, os_pipe::PipeWriter) {
    let (reader, writer) = crate::process::cloexec_pipe().unwrap();
    #[cfg(not(target_os = "linux"))]
    let _ = fd;
    let drain = PendingDrain {
        reader,
        sink,
        #[cfg(target_os = "linux")]
        stream: match fd {
            OutFd::Stdout => StandardStream::Stdout,
            OutFd::Stderr => StandardStream::Stderr,
        },
    }
    .start_with(Scope::clone(&SessionScope::default().child()), move || {
        HOOK.set(Some(Box::new(hook)));
    })
    .unwrap();
    (drain, writer)
}

fn wait<T>(receiver: &mpsc::Receiver<T>) -> T {
    receiver
        .recv_timeout(crate::test_helper::NEVER_RETURNS)
        .unwrap()
}

fn in_background<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (result, outcome) = mpsc::channel();
    thread::spawn(move || result.send(f()).is_ok());
    outcome
}

fn pause() -> (impl FnOnce() + Send, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrived, waiting) = mpsc::channel();
    let (resume, proceed) = mpsc::channel();
    (
        move || {
            arrived.send(()).unwrap();
            wait(&proceed);
        },
        waiting,
        resume,
    )
}

struct NotifyOnDrop(mpsc::Sender<()>);

impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

#[test]
fn a_drain_already_owns_its_reader_before_any_child_exists() {
    let (sink, bytes) = new_buffer();
    let mut pending = PendingDrains::default();
    let StdioSpec::Owned(writer) = pending.bind(&sink, OutFd::Stdout).unwrap() else {
        panic!("a drain has a writer");
    };
    let scope = SessionScope::default().child();
    let drains = pending.start(&scope).unwrap();
    let mut writer = std::fs::File::from(writer);
    writer.write_all(b"owned reader").unwrap();
    drop(writer);
    drains.join_under(&scope, || panic!("not cancelled"));
    assert_eq!(bytes.take().bytes, b"owned reader");
}

#[test]
fn joined_destinations_have_one_drain_and_separate_destinations_have_two() {
    let (stdout, _) = new_buffer();
    let (stderr, _) = new_buffer();
    let joined = Connection::new(&Source::Empty, &stdout, &stdout).unwrap();
    assert!(matches!(joined.stderr, Stderr::Stdout));
    assert_eq!(joined.drains.0.len(), 1);
    let separate = Connection::new(&Source::Empty, &stdout, &stderr).unwrap();
    assert!(matches!(separate.stderr, Stderr::Separate(_)));
    assert_eq!(separate.drains.0.len(), 2);
}

#[test]
fn a_downstream_writer_moves_without_a_drain_or_retained_duplicate() {
    let (mut reader, writer) = crate::process::cloexec_pipe().unwrap();
    let io = Connection::to_pipe(&Source::Empty, writer, &Sink::Stderr).unwrap();
    assert!(io.drains.0.is_empty());
    let mut launch = Launch::new("unused");
    let _pending = io.install(&mut launch);
    drop(launch);
    assert_eq!(reader.read(&mut [0; 1]).unwrap(), 0);
}

#[test]
fn failed_spawn_releases_writers_without_starting_drains() {
    let (sink, bytes) = new_buffer();
    let mut launch = Launch::new("ral-no-such-program-exists");
    let pending = Connection::new(&Source::Empty, &sink, &sink)
        .unwrap()
        .install(&mut launch);
    let scope = SessionScope::default().child();
    assert!(launch.spawn(Placement::Inherit, &scope).is_err());
    let drains = pending.start(&scope).unwrap();
    drains.join_under(&scope, || panic!("not cancelled"));
    assert_eq!(bytes.take().bytes, b"");
}

#[test]
fn merged_child_streams_reach_the_same_reader_on_each_platform() {
    #[cfg(unix)]
    let mut launch = Launch::new("/bin/sh");
    #[cfg(unix)]
    launch.args(["-c", "printf 'OUT\\n'; printf 'ERR\\n' >&2"]);
    #[cfg(windows)]
    let mut launch = Launch::new(
        std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("Windows system root"))
            .join("System32")
            .join("cmd.exe"),
    );
    #[cfg(windows)]
    launch.args(["/d", "/c", "echo OUT&echo ERR 1>&2"]);

    let (sink, bytes) = new_buffer();
    let pending = Connection::new(&Source::Empty, &sink, &sink)
        .unwrap()
        .install(&mut launch);
    let scope = SessionScope::default().child();
    let mut child = launch.spawn(Placement::Inherit, &scope).unwrap().child;
    assert!(child.take_stdout().is_none());
    assert!(child.take_stderr().is_none());
    let drains = pending.start(&scope).unwrap();
    assert!(child.reap().unwrap().success());
    drains.finish_cut().unwrap();
    let output = bytes.take();
    let lines: Vec<_> = std::str::from_utf8(&output.bytes)
        .unwrap()
        .lines()
        .map(str::trim)
        .collect();
    assert_eq!(lines, ["OUT", "ERR"]);
}

#[test]
fn a_drain_flushes_a_watch_tail_once() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let sink = Sink::Watch {
        line: Arc::new(move |line| log.lock().unwrap().push(line.to_vec())),
        pending: Vec::new(),
    };
    let mut pending = PendingDrains::default();
    let StdioSpec::Owned(writer) = pending.bind(&sink, OutFd::Stdout).unwrap() else {
        panic!("a drain has a writer");
    };
    let scope = SessionScope::default().child();
    let drains = pending.start(&scope).unwrap();
    let mut writer = std::fs::File::from(writer);
    writer.write_all(b"line\ntail").unwrap();
    drop(writer);
    drains.join_under(&scope, || panic!("not cancelled"));
    assert_eq!(*seen.lock().unwrap(), [b"line".to_vec(), b"tail".to_vec()]);
}

#[test]
fn a_drain_strikes_the_stage_even_though_it_discards_the_dead_write_result() {
    use crate::io::{Edge, tee_with_buffer};
    use crate::process::CancelCause;

    let session = SessionScope::default();
    let stage = session.child();
    let (mut downstream, writer) = crate::process::cloexec_pipe().unwrap();
    let edge = Edge::new();
    edge.mark_dead();
    let (sink, captured) = tee_with_buffer(
        Sink::Pipe {
            writer: Arc::new(writer),
            edge,
            stage: stage.clone(),
        },
        16,
    );
    let mut pending = PendingDrains::default();
    let StdioSpec::Owned(feed) = pending.bind(&sink, OutFd::Stdout).unwrap() else {
        panic!("a tee uses a drain");
    };
    drop(sink);
    let drains = pending.start(&stage.child()).unwrap();
    let mut feed = std::fs::File::from(feed);
    feed.write_all(b"x").unwrap();
    drop(feed);
    drains.join_under(&session, || panic!("only the stage should be struck"));

    let stop = stage.poll().expect_err("the ignored write still strikes");
    assert_eq!(
        (stop.cause, stop.owner),
        (CancelCause::ReaderGone, stage.id())
    );
    assert_eq!(captured.take().bytes, b"x");
    let mut landed = [0];
    downstream.read_exact(&mut landed).unwrap();
    assert_eq!(&landed, b"x");
    session.poll().expect("the enclosing scope stays live");
}

#[cfg(unix)]
#[test]
fn a_drain_blocked_on_a_full_edge_still_drains_its_source_after_cancellation() {
    use crate::io::Edge;
    use crate::process::CancelCause;
    use rustix::event::PollFlags;
    use std::time::{Duration, Instant};

    let scope = SessionScope::default().child();
    let (_reader, writer) = crate::process::cloexec_pipe().unwrap();
    while crate::io::poll_slice(&writer, PollFlags::OUT)
        .unwrap()
        .is_some()
    {
        (&writer).write_all(&[0; libc::PIPE_BUF]).unwrap();
    }
    let sink = Sink::Pipe {
        writer: Arc::new(writer),
        edge: Edge::new(),
        stage: scope.clone(),
    };
    let (reader, mut feed) = crate::process::cloexec_pipe().unwrap();
    let feeder = std::thread::spawn(move || feed.write_all(&vec![b'x'; 1 << 20]).unwrap());
    let drains = PendingDrains(vec![PendingDrain {
        reader,
        sink,
        #[cfg(target_os = "linux")]
        stream: crate::fact::StandardStream::Stdout,
    }])
    .start(&scope)
    .unwrap();
    std::thread::sleep(Duration::from_millis(30));
    assert!(!drains.0[0].thread.is_finished());
    scope.cancel(CancelCause::Interrupted);
    let start = Instant::now();
    while !drains.0[0].thread.is_finished() {
        assert!(start.elapsed() < crate::test_helper::NEVER_RETURNS);
        std::thread::sleep(Duration::from_millis(1));
    }
    drains.join_under(&scope, || {});
    feeder.join().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_hand_off_delivers_what_a_held_pipe_holds_and_keeps_it_open() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let sink = Sink::Watch {
        line: Arc::new(move |line| log.lock().unwrap().push(line.to_vec())),
        pending: Vec::new(),
    };
    let mut pending = PendingDrains::default();
    let StdioSpec::Owned(writer) = pending.bind(&sink, OutFd::Stderr).unwrap() else {
        panic!("a drain has a writer");
    };
    let scope = SessionScope::default().child();
    let drains = pending.start(&scope).unwrap();
    let mut writer = std::fs::File::from(writer);
    writer.write_all(b"line\ntail").unwrap();
    let (held, delivery) = drains.hand_off();
    delivery.unwrap().unwrap();
    assert_eq!(held, [StandardStream::Stderr]);
    assert_eq!(*seen.lock().unwrap(), [b"line".to_vec(), b"tail".to_vec()]);
    // No `EPIPE`: the discarding drain still holds the read end.
    writer.write_all(b"later\n").unwrap();
    drop(writer);
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[cfg(target_os = "linux")]
#[test]
fn a_hand_off_names_no_stream_once_every_writer_closed() {
    let (sink, bytes) = new_buffer();
    let mut pending = PendingDrains::default();
    let StdioSpec::Owned(writer) = pending.bind(&sink, OutFd::Stdout).unwrap() else {
        panic!("a drain has a writer");
    };
    let scope = SessionScope::default().child();
    let drains = pending.start(&scope).unwrap();
    let mut writer = std::fs::File::from(writer);
    writer.write_all(b"everything").unwrap();
    drop(writer);
    let (held, delivery) = drains.hand_off();
    delivery.unwrap().unwrap();
    assert_eq!(held, []);
    assert_eq!(bytes.take().bytes, b"everything");
}

#[test]
fn finite_finish_closes_an_idle_reader_without_waiting_for_its_writer() {
    let (sink, bytes) = new_buffer();
    let (drain, mut writer) = start_drain(sink, OutFd::Stdout, |_| Ok(()));
    wait(&in_background(move || Drains(vec![drain]).finish_cut())).unwrap();
    assert_eq!(
        writer.write(b"later").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(bytes.take().bytes, b"");
}

#[test]
fn a_closed_source_can_finish_before_the_cut_is_requested() {
    let (released, sink_gone) = mpsc::channel();
    let released = NotifyOnDrop(released);
    let (line, output) = mpsc::channel();
    let sink = Sink::Watch {
        line: Arc::new(move |bytes| {
            let _release_with_sink = &released;
            line.send(bytes.to_vec()).unwrap();
        }),
        pending: Vec::new(),
    };
    let (drain, mut writer) = start_drain(sink, OutFd::Stdout, |_| Ok(()));
    writer.write_all(b"EOF tail").unwrap();
    drop(writer);
    wait(&sink_gone);
    wait(&in_background(move || Drains(vec![drain]).finish_cut())).unwrap();
    assert_eq!(wait(&output), b"EOF tail");
    assert!(matches!(
        output.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
}

#[test]
fn a_racing_read_precedes_the_snapshot_but_later_bytes_do_not() {
    let (pause_read, read, resume_read) = pause();
    let (pause_count, counted, resume_count) = pause();
    let (mut pause_read, mut pause_count) = (Some(pause_read), Some(pause_count));
    let (sink, bytes) = new_buffer();
    let (drain, mut writer) = start_drain(sink, OutFd::Stdout, move |point| {
        if point == Point::AfterRead
            && let Some(pause) = pause_read.take()
        {
            pause();
        }
        if point == Point::AfterCount
            && let Some(pause) = pause_count.take()
        {
            pause();
        }
        Ok(())
    });
    writer.write_all(b"racing ").unwrap();
    wait(&read);
    assert_eq!(bytes.peek(), b"");
    writer.write_all(b"queued").unwrap();
    drain.request_finish();
    #[cfg(windows)]
    drain.interrupt_read();
    resume_read.send(()).unwrap();
    wait(&counted);
    assert_eq!(bytes.peek(), b"racing ");
    writer.write_all(b"too late").unwrap();
    resume_count.send(()).unwrap();
    wait(&in_background(move || drain.thread.join()))
        .unwrap()
        .unwrap();
    let output = bytes.take();
    assert_eq!(output.bytes, b"racing queued");
    assert_eq!(output.total, 13);
}

#[test]
fn cut_wakes_a_peer_while_a_sink_is_blocked_and_waits_to_report_its_failure() {
    let (resume_read, mut resume_write) = crate::process::cloexec_pipe().unwrap();
    let (entered, sink_blocked) = mpsc::channel();
    let (delivered, output) = mpsc::channel();
    let sink = Sink::Watch {
        line: Arc::new(move |bytes| {
            if bytes == b"block" {
                entered.send(()).unwrap();
                (&resume_read).read_exact(&mut [0]).unwrap();
            }
            delivered.send(bytes.to_vec()).unwrap();
        }),
        pending: Vec::new(),
    };
    let (blocked, mut feed) = start_drain(sink, OutFd::Stdout, |_| Ok(()));
    feed.write_all(b"block\ntail").unwrap();
    wait(&sink_blocked);
    let (failing, failed) = mpsc::channel();
    let released = NotifyOnDrop(failing);
    let sink = Sink::Watch {
        line: Arc::new(move |_| {
            let _release_with_sink = &released;
        }),
        pending: Vec::new(),
    };
    #[cfg(windows)]
    let (in_window, peer_reading) = mpsc::channel();
    let (peer, _held) = start_drain(sink, OutFd::Stderr, move |point| {
        #[cfg(windows)]
        if point == Point::BeforeRead {
            in_window.send(()).unwrap();
        }
        if point == Point::BeforeCount {
            Err(io::Error::other("injected count failure"))
        } else {
            Ok(())
        }
    });
    #[cfg(windows)]
    wait(&peer_reading);
    let result = in_background(move || Drains(vec![blocked, peer]).finish_cut());
    wait(&failed);
    assert!(matches!(result.try_recv(), Err(mpsc::TryRecvError::Empty)));
    resume_write.write_all(b"x").unwrap();
    assert_eq!(
        wait(&result).unwrap_err().to_string(),
        "injected count failure"
    );
    assert_eq!(wait(&output), b"block");
    assert_eq!(wait(&output), b"tail");
    assert!(matches!(
        output.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    assert_eq!(
        feed.write(b"later").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn an_early_source_error_is_retained_after_tail_flush_and_sink_release() {
    let (released, sink_gone) = mpsc::channel();
    let released = NotifyOnDrop(released);
    let (line, output) = mpsc::channel();
    let sink = Sink::Watch {
        line: Arc::new(move |bytes| {
            let _release_with_sink = &released;
            line.send(bytes.to_vec()).unwrap();
        }),
        pending: Vec::new(),
    };
    let (pause_read, prefix_read, resume_read) = pause();
    let mut pause_read = Some(pause_read);
    let mut first = true;
    let (drain, mut writer) = start_drain(sink, OutFd::Stdout, move |point| match point {
        Point::AfterRead => {
            pause_read.take().unwrap()();
            Ok(())
        }
        Point::BeforeRead if !std::mem::replace(&mut first, false) => {
            Err(io::Error::other("injected read failure"))
        }
        _ => Ok(()),
    });
    writer.write_all(b"tail before error").unwrap();
    wait(&prefix_read);
    writer.write_all(b"make the next read ready").unwrap();
    resume_read.send(()).unwrap();
    wait(&sink_gone);
    assert_eq!(wait(&output), b"tail before error");
    assert_eq!(
        wait(&in_background(move || Drains(vec![drain]).finish_cut()))
            .unwrap_err()
            .to_string(),
        "injected read failure"
    );
    assert!(matches!(
        output.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    assert_eq!(
        writer.write(b"closed").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn finite_finish_rethrows_an_early_callback_panic_without_waiting_for_eof() {
    let (released, sink_gone) = mpsc::channel();
    let released = NotifyOnDrop(released);
    let sink = Sink::Watch {
        line: Arc::new(move |line| {
            let _release_with_sink = &released;
            assert_eq!(line, b"panic");
            std::panic::panic_any(37u32);
        }),
        pending: Vec::new(),
    };
    let (drain, mut writer) = start_drain(sink, OutFd::Stdout, |_| Ok(()));
    writer.write_all(b"panic\n").unwrap();
    wait(&sink_gone);
    let result = in_background(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Drains(vec![drain]).finish_cut()
        }))
    });
    assert_eq!(wait(&result).unwrap_err().downcast_ref::<u32>(), Some(&37));
    assert_eq!(
        writer.write(b"closed").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[cfg(all(unix, not(target_os = "linux")))]
#[test]
fn a_closed_wake_pipe_is_not_a_cut() {
    let (reader, mut writer) = crate::process::cloexec_pipe().unwrap();
    let (wake, coordinator) = crate::process::cloexec_pipe().unwrap();
    drop(coordinator);
    let mut wake = Some(&wake);
    assert!(!cut_before_read(&reader, &mut wake).unwrap());
    assert!(wake.is_none());
    writer.write_all(b"x").unwrap();
    assert!(!cut_before_read(&reader, &mut wake).unwrap());
    let mut bytes = [0];
    (&reader).read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"x");
}

#[cfg(all(unix, not(target_os = "linux")))]
#[test]
fn a_queued_wake_byte_survives_coordinator_close() {
    let (reader, _writer) = crate::process::cloexec_pipe().unwrap();
    let (wake, mut coordinator) = crate::process::cloexec_pipe().unwrap();
    coordinator.write_all(&[1]).unwrap();
    drop(coordinator);
    assert!(cut_before_read(&reader, &mut Some(&wake)).unwrap());
}

#[cfg(target_os = "linux")]
#[test]
fn a_hand_off_keeps_a_held_stream_even_if_delivery_failed_before_the_request() {
    let (released, sink_gone) = mpsc::channel();
    let released = NotifyOnDrop(released);
    let sink = Sink::Watch {
        line: Arc::new(move |_| {
            let _release_with_sink = &released;
        }),
        pending: Vec::new(),
    };
    let (drain, mut writer) = start_drain(sink, OutFd::Stderr, |point| {
        if point == Point::BeforeRead {
            Err(io::Error::other("injected read failure"))
        } else {
            Ok(())
        }
    });
    writer.write_all(b"queued").unwrap();
    wait(&sink_gone);
    let mut writer = wait(&in_background(move || {
        writer.write_all(&vec![b'x'; 1 << 20]).unwrap();
        writer
    }));
    let (held, delivery) = wait(&in_background(move || Drains(vec![drain]).hand_off()));
    assert_eq!(held, [StandardStream::Stderr]);
    assert_eq!(
        delivery.unwrap().unwrap_err().to_string(),
        "injected read failure"
    );
    writer.write_all(b"later").unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_hand_off_releases_both_sinks_and_discards_even_after_a_tail_flush_panics() {
    let (released, sink_gone) = mpsc::channel();
    let released = NotifyOnDrop(released);
    let (pause_flush, flushing, resume_flush) = pause();
    let pause_flush = std::sync::Mutex::new(Some(pause_flush));
    let sink = Sink::Watch {
        line: Arc::new(move |tail| {
            let _release_with_sink = &released;
            assert_eq!(tail, b"panic tail");
            pause_flush.lock().unwrap().take().unwrap()();
            std::panic::panic_any(37u32);
        }),
        pending: Vec::new(),
    };
    let (panicking, mut held) = start_drain(sink, OutFd::Stdout, |_| Ok(()));
    held.write_all(b"panic tail").unwrap();

    let (pause_peer, peer_blocked, resume_peer) = pause();
    let pause_peer = std::sync::Mutex::new(Some(pause_peer));
    let (line, output) = mpsc::channel();
    let sink = Sink::Watch {
        line: Arc::new(move |bytes| {
            if bytes == b"block" {
                pause_peer.lock().unwrap().take().unwrap()();
            }
            line.send(bytes.to_vec()).unwrap();
        }),
        pending: Vec::new(),
    };
    let (peer, mut peer_held) = start_drain(sink, OutFd::Stderr, |_| Ok(()));
    peer_held.write_all(b"block\n").unwrap();
    wait(&peer_blocked);
    peer_held.write_all(b"peer tail").unwrap();
    let result = in_background(move || Drains(vec![panicking, peer]).hand_off());
    wait(&flushing);
    resume_flush.send(()).unwrap();
    wait(&sink_gone);
    assert!(matches!(result.try_recv(), Err(mpsc::TryRecvError::Empty)));
    resume_peer.send(()).unwrap();
    let (streams, delivery) = wait(&result);
    assert_eq!(streams, [StandardStream::Stdout, StandardStream::Stderr]);
    assert_eq!(*delivery.unwrap_err().downcast::<u32>().unwrap(), 37);
    assert_eq!(wait(&output), b"block");
    assert_eq!(wait(&output), b"peer tail");
    assert!(matches!(
        output.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));

    // More than a pipe can hold: both readers must continue consuming without sinks.
    for mut writer in [held, peer_held] {
        wait(&in_background(move || {
            writer.write_all(&vec![b'x'; 1 << 20])
        }))
        .unwrap();
    }
}

#[cfg(windows)]
#[test]
fn finite_finish_retries_an_interrupt_sent_just_before_the_source_read() {
    let (pause_read, before_read, resume_read) = pause();
    let mut pause_read = Some(pause_read);
    let (sink, _) = new_buffer();
    let (drain, _writer) = start_drain(sink, OutFd::Stdout, move |point| {
        if point == Point::BeforeRead
            && let Some(pause) = pause_read.take()
        {
            pause();
        }
        Ok(())
    });
    wait(&before_read);
    drain.request_finish();
    drain.interrupt_read();
    resume_read.send(()).unwrap();
    wait(&in_background(move || Drains(vec![drain]).finish_cut())).unwrap();
}
