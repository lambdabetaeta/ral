use super::*;
use crate::data::FOValue;
use crate::data::datum::Datum as _;
use crate::fact::Reason;
use crate::fact::{
    Done, ErrorRecord, FailureCode as _, InvalidCause, IoOperation, IoSubject, StandardStream,
};
use crate::io::{ByteBuffer, CapturedBytes, Streams, new_buffer};
use crate::process::{CancelCause, RootCause, Scope, SessionScope};
use crate::protocol::Run;
use crate::protocol::probe::WorkerState;
use crate::shell::concurrency::{
    WorkerGroupGuard, WorkerGroupOwner, WorkerParent, convert_own_stop, exit_worker_group,
    first_ready, legible_title,
};
use crate::shell::run::RunReport;
use crate::shell::runtime::{
    Break, DoneEvent, End, Escape, Owner, Provenance, ReapCause, SessionHost, Stop, Surfaced,
    TitlePolicy, WatchEvent, WorkerId,
};
use crate::source::{Source, SourceOrigin};
use crate::test_helper::{BOOM, SLEEP, core_shell, eventually, shell_with};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const WITHIN: Duration = Duration::from_secs(5);

/// A titled spawn's birth.
fn spawned(title: &str) -> Birth<'_> {
    Birth::Spawn { title: Some(title) }
}

fn spawn_with(
    m: &Mooring,
    shell: &mut Shell,
    work: impl FnOnce(&Mooring, &mut Shell) -> Settled<Value> + Send + 'static,
) -> HandleInner {
    spawn_child(m, shell, spawned("w"), work).expect("a birth")
}

fn returning(shell: &mut Shell, n: i64) -> HandleInner {
    spawn_with(&Mooring::adrift(), shell, move |_, _| Ok(Value::int(n)))
}

/// A body that yields until its scope is struck.
fn until_struck(_: &Mooring, child: &mut Shell) -> Settled<Value> {
    loop {
        child.poll()?;
        std::thread::yield_now();
    }
}

/// [`until_struck`], but slow to end, as an external's teardown is.
fn slow_to_end(m: &Mooring, child: &mut Shell) -> Settled<Value> {
    let stopped = until_struck(m, child);
    std::thread::sleep(Duration::from_millis(20));
    stopped
}

/// A worker that ignores its cancel until the sender is dropped or used.
fn gated(m: &Mooring, shell: &mut Shell, n: i64) -> (HandleInner, mpsc::Sender<()>) {
    let (open, gate) = mpsc::channel();
    let handle = spawn_with(m, shell, move |_, _| {
        let _ = gate.recv();
        Ok(Value::int(n))
    });
    (handle, open)
}

/// A handle no thread is behind, over `buffers`, and its end: a panic if
/// dropped uncalled.
fn unborn(buffers: Streams<ByteBuffer>) -> (HandleInner, impl FnOnce(End)) {
    let node = SessionScope::default().child();
    let (handle, permit) = HandleInner::new(WorkerId::mint(), "w".into(), node, buffers);
    (handle, move |end| {
        let done = end.done(&crate::test_helper::core_shell());
        permit.finish(end, done);
    })
}

fn wait_ended(handle: &HandleInner) {
    eventually(WITHIN, || handle.sample().has_ended().then_some(())).expect("the worker ends");
}

fn arg(handle: &HandleInner) -> [Value; 1] {
    [Value::handle(handle.clone())]
}

fn list(handles: &[&HandleInner]) -> [Value; 1] {
    let handles = handles.iter().map(|&h| Value::handle(h.clone()));
    [Value::list(handles.collect())]
}

/// Make `shell`'s births the children of a gather, whose guard this is.
fn gathering(shell: &mut Shell) -> WorkerGroupGuard {
    let group = WorkerGroupGuard::new(WorkerGroupOwner::Gather);
    shell.control_mut().workers = WorkerParent::owning(shell.scope().clone(), group.group());
    group
}

fn tagged(v: &Value) -> (&str, &Value) {
    match v.view() {
        View::Variant { label, payload } => (label, payload),
        _ => panic!("expected a tag, got {v:?}"),
    }
}

fn field<'a>(record: &'a Value, key: &str) -> &'a Value {
    let fields = record.as_map("test").expect("a record");
    fields
        .get(key)
        .unwrap_or_else(|| panic!("no `{key}` in {record:?}"))
}

fn error(broke: Break) -> Error {
    match broke {
        Break::Error(error) => error,
        Break::Escape(escape) => panic!("expected an error, got {escape:?}"),
    }
}

fn claimed(verb: &str) -> Reason {
    Reason::State(Box::new(StateFailure::WorkerClaimed(verb.into())))
}

fn captured(src: impl Into<String>) -> Run {
    Run::captured(src.into(), SourceOrigin::named("<test>"))
}

/// How `run` ended, and what it wrote to stdout.
fn ran(shell: &mut Shell, run: Run) -> (End, String) {
    match shell.run(run) {
        RunReport::Ran {
            ending, captured, ..
        } => {
            let bytes = captured.map_or_default(|c| c.stdout.bytes);
            (ending, String::from_utf8(bytes).expect("text"))
        }
        refused => (refused.expect_ran(), String::new()),
    }
}

fn watch(surfaced: &Surfaced) -> Option<&WatchEvent> {
    match surfaced {
        Surfaced::Watch(line) => Some(line),
        _ => None,
    }
}

fn done(surfaced: &Surfaced) -> Option<&DoneEvent> {
    match surfaced {
        Surfaced::Done(done) => Some(done),
        _ => None,
    }
}

/// A session host that records what it is handed, then panics as `panics`
/// says of a watched line.
#[derive(Default)]
struct Deferred {
    delivered: Mutex<Vec<Surfaced>>,
    panics: Option<fn(&WatchEvent) -> Option<&'static str>>,
}

impl SessionHost for Deferred {
    fn deliver(&self, _: &Scope, ev: Surfaced) -> std::io::Result<()> {
        let line = watch(&ev).cloned();
        self.delivered.lock().unwrap().push(ev);
        if let (Some(line), Some(panics)) = (line, self.panics)
            && let Some(message) = panics(&line)
        {
            panic!("{message}");
        }
        Ok(())
    }
}

impl Deferred {
    fn mooring(self) -> (Arc<Self>, Mooring<'static>) {
        let sink = Arc::new(self);
        let mooring = Mooring {
            session: Some(sink.clone()),
            ..Mooring::adrift()
        };
        (sink, mooring)
    }

    /// What the first settled worker delivered before its `done`, and that `done`.
    fn settled(&self) -> (Vec<Surfaced>, DoneEvent) {
        eventually(WITHIN, || {
            let mut told = self.delivered.lock().unwrap().clone();
            let at = told.iter().position(|ev| done(ev).is_some())?;
            let ended = done(&told[at])?.clone();
            told.truncate(at);
            Some((told, ended))
        })
        .expect("a worker reports its end")
    }

    /// The watched lines so far, as `label: line`.
    fn lines(&self) -> Vec<String> {
        let surfaced = self.delivered.lock().unwrap().clone();
        let lines = surfaced.iter().filter_map(watch);
        lines.map(|w| format!("{}: {}", w.label, w.line)).collect()
    }
}

// ── handles and their observers ──────────────────────────────────────

/// Sleeping out a slice per await would take twice the bound. The best of three
/// tries, the suite running in parallel.
#[test]
fn an_await_wakes_at_the_publication_it_waits_for() {
    let mut shell = core_shell();
    let mut fifty_awaits = || {
        let start = Instant::now();
        for n in 0..50 {
            let handle = returning(&mut shell, n);
            let awaited = await_handle(&handle, "await", &mut shell);
            assert_eq!(awaited.unwrap(), Value::int(n));
        }
        start.elapsed()
    };
    let bound = 25 * crate::process::POLL_SLICE;
    assert!((0..3).any(|_| fifty_awaits() < bound));
}

/// In each state a worker passes through, whichever way it is claimed, the
/// three observers agree, and none of them claims it or removes its row.
#[test]
fn observers_report_each_state_and_claim_nothing() {
    let mut shell = core_shell();
    let m = Mooring::adrift();
    let observe = |shell: &Shell, handle: &HandleInner| {
        let polled = builtin_poll(&arg(handle), shell).expect("poll is total");
        let (state, payload) = tagged(&polled);
        assert!(matches!(field(payload, "elapsed").view(), View::Float(s) if s.get() >= 0.0));
        let done = builtin_is_done(&arg(handle)).unwrap() == Value::bool(true);
        let rows = builtin_workers(shell);
        let rows = rows.as_list("workers").unwrap();
        let row = rows
            .get(0)
            .map(|row| tagged(field(row, "state")).0.to_owned());
        (state.to_owned(), done, row)
    };
    let expect = |state: &str, done| (state.to_owned(), done, Some(state.to_owned()));
    for cancelled in [false, true] {
        let (handle, open) = gated(&m, &mut shell, 7);
        for _ in 0..2 {
            assert_eq!(observe(&shell, &handle), expect("running", false));
        }
        if cancelled {
            builtin_cancel(&arg(&handle)).unwrap();
            assert_eq!(observe(&shell, &handle), expect("stopping", false));
        }
        drop(open);
        wait_ended(&handle);
        if !cancelled {
            for _ in 0..2 {
                assert_eq!(observe(&shell, &handle), expect("ready", true));
            }
            assert_eq!(
                await_handle(&handle, "await", &mut shell).unwrap(),
                Value::int(7)
            );
        }
        let awaited = await_handle(&handle, "await", &mut shell);
        assert_eq!(error(awaited.unwrap_err()).reason, claimed("await"));
        assert_eq!(observe(&shell, &handle), ("consumed".into(), true, None));
        builtin_cancel(&arg(&handle)).expect("a claimed handle is not stopped again");
        assert_eq!(handle.home().is_cancelled(), cancelled);
    }
}

#[test]
fn a_withheld_handle_is_refused_by_each_verb() {
    let mut shell = core_shell();
    let one = [Value::withheld("parent worker")];
    let many = [Value::list(one.to_vec())];
    for (verb, result) in [
        ("await", builtin_await(&one, &mut shell)),
        ("cancel", builtin_cancel(&one)),
        ("poll", builtin_poll(&one, &shell)),
        ("is-done", builtin_is_done(&one)),
        ("first-settled", builtin_first_settled(&many, &shell)),
        ("race", builtin_race(&many, &Mooring::adrift(), &mut shell)),
    ] {
        let why = error(result.expect_err(verb)).describe();
        assert!(why.contains("parent worker"), "{verb}: {why}");
    }
}

/// A defect is not its observer's to survive; `is-done` alone observes no
/// result.
#[test]
fn a_workers_panic_is_reraised() {
    let mut shell = core_shell();
    let mut raises = |verb: fn(&HandleInner, &mut Shell) -> Settled<Value>| {
        let (handle, _) = unborn(Streams::default());
        catch_unwind(AssertUnwindSafe(|| verb(&handle, &mut shell))).is_err()
    };
    assert!(raises(|h, shell| builtin_poll(&arg(h), shell)));
    assert!(raises(|h, shell| await_handle(h, "await", shell)));
    assert!(raises(|h, shell| builtin_race(
        &list(&[h]),
        &Mooring::adrift(),
        shell
    )));
    assert!(!raises(|h, _| builtin_is_done(&arg(h))));
}

/// An `exit`, and a stop owned outside the worker, are data to `poll`, which
/// claims nothing, and end whoever awaits; the stop is located where the worker
/// met it.
#[test]
fn an_exit_and_a_foreign_stop_are_polled_as_data_and_awaited_as_themselves() {
    for exit in [true, false] {
        let mut shell = core_shell();
        let foreign = shell.session.root.id();
        let handle = spawn_with(&Mooring::adrift(), &mut shell, move |_, _| {
            Err(if exit {
                Break::Escape(Escape::Exit(3))
            } else {
                Break::stopped(CancelCause::Terminated, Some(foreign))
            })
        });
        wait_ended(&handle);
        let polled = builtin_poll(&arg(&handle), &shell).expect("poll only observes");
        let outcome = field(tagged(&polled).1, "outcome");
        let expected = if exit {
            Value::variant("exited", Some(Value::int(3)))
        } else {
            Value::variant("stopped", Some(Value::from_datum(CancelCause::Terminated)))
        };
        assert_eq!(outcome.to_string(), expected.to_string());
        match await_handle(&handle, "await", &mut shell) {
            Err(Break::Escape(Escape::Exit(3))) if exit => {}
            Err(Break::Escape(Escape::Stopped(Stop {
                cause: CancelCause::Terminated,
                at: Some(_),
                ..
            }))) if !exit => {}
            other => panic!("exit={exit}: {other:?}"),
        }
    }
}

/// A failure is completed once, at the worker: whoever reads it, from
/// wherever, gets one record, and the awaiter its typed reason and hints too.
#[test]
fn a_workers_failure_is_one_record_to_every_observer() {
    type Body = fn(&Mooring, &mut Shell) -> Settled<Value>;
    let torn: Body = |_, _| {
        let subject = IoSubject::Stream(StandardStream::Stdout);
        let torn = std::io::Error::from(crate::sync::PoisonedLock);
        Err(Error::io(IoOperation::Write, subject, &torn)
            .with_context("output")
            .with_hint("a site's hint")
            .into())
    };
    let timed_out: Body = |m, child| {
        m.home.cancel(CancelCause::TimedOut);
        child.poll()?;
        unreachable!("the poll reports the stop")
    };
    let source = |name| Arc::new(Source::from_text(SourceOrigin::named(name), "spawn"));
    for (body, status, hints) in [(torn, 125, &["a site's hint"][..]), (timed_out, 124, &[])] {
        let (sink, m) = Deferred::default().mooring();
        let mut shell = core_shell();
        let (_, birthplace) = shell.register_root(&source("birth.ral"));
        shell.control_mut().site = birthplace.clone();
        let handle = spawn_with(&m, &mut shell, body);
        let (_, done) = sink.settled();
        let Done::Err(done) = done.outcome else {
            panic!("a failure, got {:?}", done.outcome)
        };
        assert_eq!(
            (&*done.site.script, done.status.get()),
            ("birth.ral", status)
        );

        let (_, elsewhere) = shell.register_root(&source("reader.ral"));
        shell.control_mut().site = elsewhere;
        let polled = builtin_poll(&arg(&handle), &shell).unwrap();
        let (_, polled) = tagged(field(tagged(&polled).1, "outcome"));
        assert_eq!(
            ErrorRecord::decode(&FOValue::try_from(polled).unwrap()),
            Ok(done.clone())
        );

        let awaited = error(await_handle(&handle, "await", &mut shell).unwrap_err());
        assert_eq!(awaited.provenance, Some(birthplace.held(shell.sources())));
        assert_eq!(
            awaited.hints().iter().map(|h| &**h).collect::<Vec<_>>(),
            hints
        );
        assert_eq!(awaited.fact(&shell).record(), done);
    }
}

/// The parent never held the worker's own file, and may since have filled its
/// id with another.
#[test]
fn a_workers_failure_brings_the_text_of_its_own_file() {
    use crate::source::Span;
    let mut shell = core_shell();
    let handle = spawn_with(&Mooring::adrift(), &mut shell, |_, child| {
        let file =
            child.install_script_context(&SourceOrigin::named("mod.ral"), "let x = 1\nfail\n");
        let error = Error::new(Reason::raised(std::num::NonZeroU8::MIN, "boom"));
        Err(Break::from(error).locate("fail", Some(Span::new(file, 10, 10)), child))
    });
    wait_ended(&handle);
    shell.install_script_context(&SourceOrigin::named("later"), "unrelated\n");
    let error = error(await_handle(&handle, "await", &mut shell).unwrap_err());
    let site = error.fact(&shell).site;
    assert_eq!((&*site.script, site.line), ("mod.ral", 2));
}

/// A cancel struck anywhere inside the session, a parent worker's node
/// included, is the worker's own error; the host's, or an unnamed one, passes.
#[test]
fn a_worker_converts_only_a_stop_from_inside_the_session() {
    let root = SessionScope::default();
    let parent = root.child();
    let at = Some(Provenance::resolved("op", crate::test_helper::site()));
    for (cause, owner, own) in [
        (CancelCause::Cancelled, Some(parent.id()), true),
        (CancelCause::Cancelled, Some(root.id()), false),
        (CancelCause::Cancelled, None, false),
    ] {
        let stop = Stop {
            cause,
            owner,
            at: at.clone(),
        };
        match convert_own_stop(End::Stopped(stop), &root) {
            End::Err(e) if own => {
                assert_eq!((e.reason, e.provenance), (Reason::Cancelled, at.clone()));
            }
            End::Stopped(_) if !own => {}
            other => panic!("{cause:?}: {other:?}"),
        }
    }
}

/// `await` replays the prefix of a cut stream and its loss, and fails if the
/// block returned; a block that failed keeps its failure, and a note tells.
#[test]
fn await_fails_for_a_cut_stream() {
    let mut shell = core_shell();
    let mut awaited = |out: &[u8], err: &[u8], end| {
        let buffers = Streams::both(|| Arc::new(CapturedBytes::new(4)));
        buffers.stdout.append(out);
        buffers.stderr.append(err);
        let (handle, finish) = unborn(buffers);
        finish(end);
        let (sinks, written) = Streams::both(new_buffer).unzip();
        let io = shell.control_mut().io_mut();
        (io.stdout, io.stderr) = (sinks.stdout, sinks.stderr);
        let ended = await_handle(&handle, "await", &mut shell);
        (ended, written.map(|buf| buf.take()))
    };
    let one = || End::Ok(Value::int(1));
    let cut = |stream| {
        format!("worker 'w' wrote 8 bytes to {stream}, of which only the first 4 were kept")
    };

    let (whole, _) = awaited(b"abcd", b"err\n", one());
    assert_eq!(whole.unwrap(), Value::int(1));

    let (ended, written) = awaited(b"abcdefgh", b"err\n", one());
    assert_eq!(error(ended.unwrap_err()).reason.to_string(), cut("stdout"));
    assert_eq!(
        (&*written.stdout.bytes, written.stdout.total),
        (&b"abcd"[..], 8)
    );
    assert_eq!(written.stderr.bytes, b"err\n");

    let (ended, written) = awaited(b"", b"abcdefgh", one());
    assert_eq!(error(ended.unwrap_err()).reason.to_string(), cut("stderr"));
    assert_eq!(written.stderr.total, 8);

    let failed = End::Err(Error::new(Reason::TimedOut));
    let (ended, written) = awaited(b"abcdefgh", b"", failed);
    assert_eq!(error(ended.unwrap_err()).reason, Reason::TimedOut);
    let note = String::from_utf8(written.stderr.bytes).unwrap();
    assert!(
        note.starts_with(&format!("note: {}; redirect", cut("stdout"))),
        "{note}"
    );

    let buffers = Streams::both(|| Arc::new(CapturedBytes::new(4)));
    buffers.stdout.append(b"abcdefgh");
    let (handle, finish) = unborn(buffers);
    finish(End::Err(Error::new(Reason::TimedOut)));
    let unwritable = std::fs::File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    shell.control_mut().io_mut().stderr = crate::io::Sink::File(Arc::new(unwritable.unwrap()));
    let ended = await_handle(&handle, "await", &mut shell);
    assert_eq!(error(ended.unwrap_err()).reason, Reason::TimedOut);
}

// ── waits ────────────────────────────────────────────────────────────

/// `tests/run/builtins/first-settled.ral` pins the same of `first-settled`.
#[test]
fn race_skips_claimed_handles_and_fails_with_none_left() {
    let mut shell = core_shell();
    let m = Mooring::adrift();
    let spent = returning(&mut shell, 1);
    await_handle(&spent, "await", &mut shell).unwrap();
    let live = returning(&mut shell, 2);
    let mut race = |handles: &[&HandleInner]| builtin_race(&list(handles), &m, &mut shell);
    assert_eq!(race(&[&spent, &live]).unwrap(), Value::int(2));
    assert_eq!(
        error(race(&[&spent, &live]).unwrap_err()).reason,
        claimed("race")
    );
    let empty = Reason::State(Box::new(StateFailure::EmptyWait("race".into())));
    assert_eq!(error(race(&[]).unwrap_err()).reason, empty);
}

/// What happens during a wait's sweep is seen by the next: a claim ends it
/// with nothing, a stop of the waiter's scope as that stop, claiming nothing.
#[test]
fn a_wait_sees_a_claim_and_a_stop_made_during_it() {
    let mut shell = core_shell();
    let foreground = SessionScope::default().child();
    shell.control_mut().scope = Scope::clone(&foreground);
    let wait = |during: &dyn Fn(&HandleInner)| {
        let (handle, _finish) = unborn(Streams::default());
        let sweep = |handle: &HandleInner| {
            let sample = handle.sample();
            during(handle);
            sample
        };
        let waited = first_ready(std::slice::from_ref(&handle), sweep, &shell);
        (waited, handle.sample().is_claimed())
    };
    assert!(matches!(
        wait(&HandleInner::claim_and_stop),
        (Ok(None), true)
    ));
    let (waited, claimed) = wait(&|_| {
        foreground.cancel(CancelCause::Interrupted);
    });
    assert!(!claimed);
    assert!(matches!(
        waited,
        Err(Break::Escape(Escape::Stopped(Stop { cause: CancelCause::Interrupted, owner: Some(id), .. })))
            if id == foreground.id()
    ));
}

/// A stop pending on the waiter comes before even a ready result: `await`,
/// `first-settled` and `race` leave the worker as it was.
#[test]
fn a_stopped_waiter_takes_no_result() {
    type Wait = fn(&HandleInner, &mut Shell) -> Settled<Value>;
    let waits: [Wait; 3] = [
        |h, shell| await_handle(h, "await", shell),
        |h, shell| builtin_first_settled(&list(&[h]), shell),
        |h, shell| builtin_race(&list(&[h]), &Mooring::adrift(), shell),
    ];
    for ready in [false, true] {
        for wait in waits {
            let mut shell = core_shell();
            let handle = if ready {
                returning(&mut shell, 1)
            } else {
                spawn_with(&Mooring::adrift(), &mut shell, until_struck)
            };
            if ready {
                wait_ended(&handle);
            }
            let foreground = SessionScope::default().child();
            foreground.cancel(CancelCause::Interrupted);
            shell.control_mut().scope = Scope::clone(&foreground);
            assert!(matches!(
                wait(&handle, &mut shell),
                Err(Break::Escape(Escape::Stopped(_)))
            ));
            assert!(!handle.sample().is_claimed());
            assert_eq!(handle.sample().has_ended(), ready);
        }
    }
}

/// `race` waits the grace and no longer: a loser that outlives it is still
/// listed, still `stopping`, and still holds its seat.
#[test]
fn a_loser_that_outlives_the_grace_keeps_its_seat() {
    let mut shell = core_shell();
    let m = Mooring {
        worker_cap: Some(1),
        cleanup_grace: Duration::from_millis(20),
        ..Mooring::adrift()
    };
    let (stubborn, open) = gated(&m, &mut shell, 1);
    let winner = returning(&mut shell, 2);
    let won = builtin_race(&list(&[&stubborn, &winner]), &m, &mut shell);
    assert_eq!(won.unwrap(), Value::int(2));
    assert_eq!(stubborn.sample(), Sample::Stopping);
    assert_eq!(shell.session.workers.count(), 1);
    let refused = spawn_child(&m, &mut shell, spawned("next"), |_, _| Ok(Value::UNIT));
    let refused = error(refused.unwrap_err());
    assert_eq!(
        refused.reason,
        Reason::State(Box::new(StateFailure::WorkerCap(1usize.into())))
    );
    let advice = refused.reason.advice().join("\n");
    assert!(
        advice.contains("`workers`") && advice.contains("cancel"),
        "{advice}"
    );
    drop(open);
    wait_ended(&stubborn);
    spawn_with(&m, &mut shell, |_, _| Ok(Value::UNIT));
}

// ── births ───────────────────────────────────────────────────────────

/// Only a session worker's birth is the run's to announce, by its title or
/// where it was written; a worker's or a gather's child is its owner's.
#[test]
fn a_session_workers_birth_is_announced_with_its_title() {
    let (sink, _) = Deferred::default().mooring();
    let mut shell = core_shell();
    for (src, titles) in [
        ("audit { spawn \"named\" { return 1 } }", &["named"][..]),
        (
            "audit {\n echo x\n spawn { return 1 }\n}",
            &["block at <test>, line 3"],
        ),
        ("audit { gather { spawn \"g\" { return 1 } } }", &[]),
        (
            "audit { await !{spawn \"outer\" { spawn \"inner\" { return 1 } }} }",
            &["outer"],
        ),
    ] {
        let request = crate::shell::run::RunRequest {
            session: Some(sink.clone()),
            ..captured(src).into()
        };
        let report = shell.run(request).expect_ran().into_settled().expect(src);
        let trail = field(&report, "trail").as_list("trail").unwrap();
        let births: Vec<_> = trail
            .iter()
            .map(|seen| tagged(field(seen, "what")))
            .filter(|(kind, _)| *kind == "worker")
            .collect();
        let named: Vec<_> = births
            .iter()
            .map(|(_, b)| field(b, "title").to_string())
            .collect();
        assert_eq!(named, titles, "{src}");
        for (_, birth) in births {
            assert!(
                matches!(field(birth, "id").view(), View::Int(_)),
                "{birth:?}"
            );
        }
    }
    shell.session.workers.cancel_all();
    let announced = |title: &str| {
        let surfaced = sink.delivered.lock().unwrap().clone();
        let dones = surfaced.iter().filter_map(done);
        dones.filter(|done| done.title == title).count()
    };
    assert_eq!(
        (announced("outer"), announced("inner"), announced("g")),
        (1, 0, 0)
    );
}

#[test]
fn a_refused_birth_leaves_no_worker_and_no_announcement() {
    use crate::fact::StateFailure::{GatherClosed, WorkerCap};
    for closed in [true, false] {
        let mut shell = core_shell();
        let (sink, mut m) = Deferred::default().mooring();
        let group = gathering(&mut shell);
        let expected = if closed {
            group.close();
            GatherClosed
        } else {
            m.worker_cap = Some(0);
            WorkerCap(0usize.into())
        };
        let trail = shell.local.audit.open(crate::protocol::CapturePolicy::Off);
        let refused = spawn_child(&m, &mut shell, spawned("late"), |_, _| Ok(Value::UNIT));
        assert_eq!(
            error(refused.unwrap_err()).reason,
            Reason::State(Box::new(expected))
        );
        assert!(shell.session.workers.is_drained() && shell.workers().is_empty());
        assert_eq!(shell.local.audit.close(trail), []);
        assert!(sink.delivered.lock().unwrap().is_empty());
    }
}

#[test]
fn a_title_is_one_legible_line_and_required_where_the_host_says() {
    let mut shell = core_shell();
    for (src, title, cause) in [
        (
            "spawn \"\" { return 1 }",
            TitlePolicy::Optional,
            InvalidCause::Empty,
        ),
        (
            "spawn \"a\nb\" { return 1 }",
            TitlePolicy::Optional,
            InvalidCause::Multiline(2usize.into()),
        ),
        (
            "spawn { return 1 }",
            TitlePolicy::Required,
            InvalidCause::TitleRequired,
        ),
    ] {
        let run = Run {
            worker_title: title,
            ..captured(src)
        };
        let refused = error(shell.run(run).expect_ran().into_settled().unwrap_err());
        let Reason::Invalid(failure) = &refused.reason else {
            panic!("{src}: {refused}")
        };
        assert_eq!(
            (&*failure.operation, &failure.detail.cause),
            ("spawn", &cause)
        );
        assert!(!refused.reason.advice().is_empty(), "{src}");
        assert_eq!(shell.session.workers.count(), 0, "{src}");
    }
    for (label, cause) in [
        ("", InvalidCause::Empty),
        ("a\nb", InvalidCause::Multiline(2usize.into())),
    ] {
        let args = [Value::string(label), Value::UNIT];
        let refused = error(builtin_watch(&args, &Mooring::adrift(), &mut shell).unwrap_err());
        let Reason::Invalid(failure) = &refused.reason else {
            panic!("{label:?}: {refused}")
        };
        assert_eq!(
            (&*failure.operation, &failure.detail.cause),
            ("watch", &cause)
        );
        assert!(!refused.reason.advice().is_empty(), "{label:?}");
        assert_eq!(shell.session.workers.count(), 0, "{label:?}");
    }
    assert_eq!(
        legible_title(&Value::string("  build docs  "), "spawn").unwrap(),
        "build docs"
    );
}

/// A worker's row is filed before its thread starts.
#[test]
fn a_worker_finds_its_own_row() {
    let mut shell = core_shell();
    let workers: Vec<_> = (0..50)
        .map(|i| {
            let title = i.to_string();
            let own = title.clone();
            spawn_child(
                &Mooring::adrift(),
                &mut shell,
                spawned(&title),
                move |_, child| {
                    let rows = child.workers();
                    Ok(Value::bool(
                        rows.iter().any(|row| row.handle.title() == own),
                    ))
                },
            )
            .unwrap()
        })
        .collect();
    for worker in &workers {
        let found = await_handle(worker, "await", &mut shell).unwrap();
        assert_eq!(found, Value::bool(true), "{}", worker.title());
    }
}

/// A worker's `explain` answers for its creator's session, and its `use` runs
/// a module closed to it.
#[test]
fn a_worker_reads_its_creators_session_but_its_modules_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let module = dir.path().join("m.ral");
    std::fs::write(&module, "let cfg = 7\nlet v = $cfg\n").unwrap();
    let mut shell = core_shell();
    let source = format!(
        "let cfg = 99\nawait !{{spawn {{ explain cfg }}}}\n\
         let m = !{{await !{{spawn {{ use '{}' }}}}}}\necho $m[v]",
        module.display()
    );
    let (ending, out) = ran(&mut shell, captured(source));
    ending.into_settled().expect("both workers return");
    assert!(
        out.starts_with("cfg · session") && out.ends_with("\n7\n"),
        "{out}"
    );
}

/// A listing names a worker's failure in a file the lister does not hold.
#[test]
fn a_listing_needs_none_of_the_failed_workers_sources() {
    let mut shell = core_shell();
    let (ending, _) = ran(
        &mut shell,
        captured("let b = spawn { fail [status: 7, message: late] }; first-settled [$b]"),
    );
    ending.into_settled().expect("the worker settles");
    let row = core_shell().worker_row(&shell.workers()[0]);
    assert!(matches!(
        row.map(|row| row.state),
        Some(WorkerState::Ready(Done::Err(record))) if record.message == "late"
    ));
}

// ── ownership ────────────────────────────────────────────────────────

/// A session worker answers to the session's root, not to the run that
/// started it.
#[test]
fn a_session_worker_outlives_its_run_but_not_its_session() {
    let mut shell = core_shell();
    let m = Mooring::adrift();
    let worker = spawn_with(&m, &mut shell, until_struck);
    assert_eq!(shell.session.workers.snapshot()[0].owner, Owner::Session);
    m.home.cancel(CancelCause::Interrupted);
    assert!(!worker.home().is_cancelled());
    shell.session.root.cancel(RootCause::Aborted);
    wait_ended(&worker);
    assert!(matches!(
        worker.snapshot(|completed| completed.end.clone()).state,
        Sample::Ready(End::Stopped(stop)) if stop.cause == CancelCause::Aborted
    ));
}

#[test]
fn dropping_a_shell_ends_its_workers() {
    let mut shell = core_shell();
    let worker = spawn_with(&Mooring::adrift(), &mut shell, until_struck);
    drop(shell);
    assert!(worker.home().is_cancelled() && worker.sample().has_ended());
}

#[test]
fn cancelling_a_worker_cancels_its_children() {
    let mut shell = core_shell();
    let (tx, rx) = mpsc::channel();
    let outer = spawn_with(&Mooring::adrift(), &mut shell, move |m, child| {
        tx.send(spawn_with(m, child, until_struck)).unwrap();
        until_struck(m, child)
    });
    let inner = rx.recv().unwrap();
    let rows = shell.session.workers.snapshot();
    let row = rows.iter().find(|row| row.handle.id() == inner.id());
    assert_eq!(
        row.expect("filed in the session").owner,
        Owner::Worker(outer.id())
    );
    builtin_cancel(&arg(&outer)).unwrap();
    wait_ended(&outer);
    assert_eq!(inner.home().cause(), Some(CancelCause::Cancelled));
    assert_eq!(inner.sample(), Sample::Consumed);
    assert_eq!(shell.session.workers.count(), 0);
}

/// `body` as a gather's, then as a worker's.
fn owners(body: &str) -> [String; 2] {
    [
        format!("gather {{ {body} }}"),
        format!("await !{{spawn \"outer\" {{ {body} }}}}"),
    ]
}

/// A gather and a worker end with their children: joined on return, in birth
/// order after the body's own bytes; ended on a halt, a panic or a stop.
#[test]
fn an_owner_ends_with_its_children() {
    let nap = format!("spawn \"nap\" {{ {SLEEP} 30 }}");
    type Ended = fn(&End) -> bool;
    let failed: Ended = |end| matches!(end, End::Err(e) if e.failure_code().get() == 1);
    let panicked: Ended = |end| matches!(end, End::Panic(text) if text == "boom");
    let cases: [(String, Ended, &str); 7] = [
        (
            "spawn \"c\" { echo child; return $[2] }; echo parent; return $[1]".into(),
            |end| matches!(end, End::Ok(v) if v.as_int() == Some(1)),
            "parent\nchild\n",
        ),
        (
            "spawn \"c\" { fail [status: 1, message: 'c'] }; return $[1]".into(),
            failed,
            "",
        ),
        (
            // Polling a failed child claims nothing, so it is still joined.
            "let c = spawn \"c\" { fail [status: 1, message: 'c'] }; let _ = first-settled [$c]; \
             let _ = poll $c; return $[1]"
                .into(),
            failed,
            "",
        ),
        (
            format!("{nap}; fail [status: 1, message: 'halt']"),
            failed,
            "",
        ),
        (
            format!("{nap}; exit 3"),
            |end| matches!(end, End::Exited(3)),
            "",
        ),
        (format!("{nap}; boom"), panicked, ""),
        (
            format!("spawn \"c\" {{ boom }}; {nap}; return $[1]"),
            panicked,
            "",
        ),
    ];
    for (body, ended, out) in &cases {
        for src in owners(body) {
            let mut shell = shell_with(&BOOM);
            let started = Instant::now();
            let (ending, wrote) = ran(&mut shell, captured(&*src));
            assert!(ended(&ending), "{src}: {ending:?}");
            assert_eq!(wrote, *out, "{src}");
            // A panic stops the children without waiting for them.
            let drained = || shell.session.workers.is_drained().then_some(());
            eventually(WITHIN, drained).unwrap_or_else(|| panic!("{src}: a child is left"));
            assert_eq!(shell.session.workers.count(), 0, "{src}");
            assert!(started.elapsed() < Duration::from_secs(20), "{src}");
        }
    }
}

#[test]
fn a_walled_gather_drains_its_children_within_the_grace() {
    let mut shell = core_shell();
    let run = Run {
        wall: Some(Duration::from_millis(50)),
        ..captured(format!(
            "gather {{ spawn \"c\" {{ {SLEEP} 30 }}; {SLEEP} 30 }}"
        ))
    };
    let ending = shell.run(run).expect_ran();
    assert!(matches!(ending, End::Stopped(stop) if stop.cause == CancelCause::TimedOut));
    assert_eq!(shell.session.workers.count(), 0);
    // The gather waits for its child's ending, which the thread outlives.
    let drained = || shell.session.workers.is_drained().then_some(());
    eventually(WITHIN, drained).expect("the child's thread ends");
}

/// A child hangs under the scope its gather was entered in, so a stop of the
/// run strikes it directly.
#[test]
fn a_gathers_child_ends_with_the_run() {
    let mut shell = core_shell();
    let m = Mooring::adrift();
    shell.control_mut().scope = Scope::clone(&m.home);
    let _group = gathering(&mut shell);
    let child = spawn_with(&m, &mut shell, until_struck);
    assert_eq!(shell.session.workers.snapshot()[0].owner, Owner::Gather);
    m.home.cancel(CancelCause::Interrupted);
    wait_ended(&child);
    assert_eq!(child.home().cause(), Some(CancelCause::Interrupted));
}

/// A child the body cancelled is claimed, but its owner still waits for it to
/// end, however the owner itself ends; so does `race`.
#[test]
fn a_child_already_stopping_is_waited_for() {
    let m = Mooring::adrift();
    let raised = || Break::from(Error::new(Reason::raised(std::num::NonZeroU8::MIN, "halt")));
    for case in ["return", "halt", "race"] {
        let mut shell = core_shell();
        let group = gathering(&mut shell);
        let slow = spawn_with(&m, &mut shell, slow_to_end);
        builtin_cancel(&arg(&slow)).unwrap();
        assert_eq!(slow.sample(), Sample::Stopping);
        if case == "race" {
            let winner = returning(&mut shell, 5);
            let won = builtin_race(&list(&[&slow, &winner]), &m, &mut shell);
            assert_eq!(won.unwrap(), Value::int(5));
        } else {
            let body = if case == "halt" {
                Err(raised())
            } else {
                Ok(Value::UNIT)
            };
            let exited = exit_worker_group(&group, body, WITHIN, &mut shell);
            assert_eq!(exited.is_err(), case == "halt");
        }
        assert!(slow.sample().has_ended(), "{case}");
    }
}

// ── retention ────────────────────────────────────────────────────────

fn sweep_after(shell: &Shell, calls: u64) -> usize {
    for _ in 0..calls {
        shell.session.workers.tick_epoch();
    }
    shell.session.workers.sweep_retention();
    shell.session.workers.count()
}

/// Unarmed, a settled worker is kept; armed, it is reaped that many calls
/// after the first sweep to see it settled, though it was polled since.
#[test]
fn retention_reaps_a_settled_worker_at_its_bound() {
    let mut shell = core_shell();
    let worker = returning(&mut shell, 1);
    wait_ended(&worker);
    assert_eq!(sweep_after(&shell, 1_000), 1, "unarmed");
    shell.arm_worker_retention(2);
    assert_eq!(sweep_after(&shell, 5), 1, "stamped");
    builtin_poll(&arg(&worker), &shell).unwrap();
    assert_eq!(sweep_after(&shell, 1), 1, "within the bound");
    assert_eq!(shell.take_worker_reap_notices(), []);
    assert_eq!(sweep_after(&shell, 1), 0, "at the bound");
    let notices = shell.take_worker_reap_notices();
    let [notice] = notices.as_slice() else {
        panic!("one notice, got {notices:?}")
    };
    assert_eq!(
        (notice.id, notice.cause),
        (worker.id(), ReapCause::Retention)
    );
}

/// Bug 21: retention leaves a running worker's settled child to the parent
/// that will join it.
#[test]
fn retention_spares_a_running_workers_settled_child() {
    let mut shell = core_shell();
    shell.arm_worker_retention(1);
    let (tx, rx) = mpsc::channel();
    let (open, gate) = mpsc::channel::<()>();
    let outer = spawn_with(&Mooring::adrift(), &mut shell, move |_, child| {
        tx.send(returning(child, 2)).unwrap();
        let _ = gate.recv();
        Ok(Value::UNIT)
    });
    wait_ended(&rx.recv().unwrap());
    for _ in 0..3 {
        assert_eq!(sweep_after(&shell, 5), 2);
    }
    drop(open);
    await_handle(&outer, "await", &mut shell).expect("the parent joins its child");
    assert_eq!(shell.session.workers.count(), 0);
}

// ── the session host ─────────────────────────────────────────────────

/// Whatever ends it, a session worker tells what its body
/// surfaced, then a `done` naming it.
#[test]
fn a_worker_delivers_as_it_goes_and_done_last() {
    type Body = fn() -> Settled<Value>;
    let bodies: [(Body, &str); 3] = [
        (|| Ok(Value::UNIT), "ok"),
        (
            || Err(Error::new(Reason::raised(std::num::NonZeroU8::MIN, "boom")).into()),
            "err",
        ),
        (|| panic!("boom"), "panic"),
    ];
    for (body, expected) in bodies {
        let mut shell = core_shell();
        let (sink, m) = Deferred::default().mooring();
        let card = Value::variant("card", None);
        let surfaced = card.clone();
        let worker = spawn_with(&m, &mut shell, move |m, _| {
            m.surface(&surfaced);
            body()
        });
        let (before, done) = sink.settled();
        assert_eq!(
            before,
            [Surfaced::Script(FOValue::try_from(&card).unwrap())]
        );
        assert_eq!((done.id, &*done.title), (worker.id(), "w"));
        let (outcome, _) = crate::data::datum::untag(&done.outcome.encode())
            .map(|(label, body)| (label.to_owned(), body.is_some()))
            .expect("a tagged outcome");
        assert_eq!(outcome, expected);
        assert_eq!(sink.delivered.lock().unwrap().len(), 2);
    }
}

/// The end is published before the sink is called, so a sink that panics or
/// blocks delays no `await`.
#[test]
fn a_session_host_cannot_hold_up_an_await() {
    struct Misbehaving {
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
    }
    impl SessionHost for Misbehaving {
        fn deliver(&self, _: &Scope, _: Surfaced) -> std::io::Result<()> {
            self.entered.lock().unwrap().send(()).unwrap();
            let release = self
                .release
                .lock()
                .unwrap()
                .take()
                .expect("a sink that panics");
            let _ = release.recv();
            Ok(())
        }
    }
    for blocks in [true, false] {
        let mut shell = core_shell();
        let (open, gate) = mpsc::channel();
        let (entered, delivering) = mpsc::channel();
        let m = Mooring {
            session: Some(Arc::new(Misbehaving {
                entered: Mutex::new(entered),
                release: Mutex::new(blocks.then_some(gate)),
            })),
            ..Mooring::adrift()
        };
        let worker = spawn_with(&m, &mut shell, |_, _| Ok(Value::int(9)));
        delivering
            .recv_timeout(WITHIN)
            .expect("the worker delivers");
        assert_eq!(
            await_handle(&worker, "await", &mut shell).unwrap(),
            Value::int(9)
        );
        drop(open);
    }
}

// ── watch ────────────────────────────────────────────────────────────

/// A `watch` whose body is `work`, ended: its lines, its end, and its `done`.
fn watched(
    panics: Option<fn(&WatchEvent) -> Option<&'static str>>,
    work: impl FnOnce(&Mooring, &mut Shell) -> Settled<Value> + Send + 'static,
) -> (Vec<String>, End) {
    let mut shell = core_shell();
    let (sink, m) = Deferred {
        panics,
        ..Deferred::default()
    }
    .mooring();
    let handle = spawn_child(&m, &mut shell, Birth::Watch { label: "job" }, work).unwrap();
    let (_, done) = sink.settled();
    let Sample::Ready(end) = handle.snapshot(|completed| completed.end.clone()).state else {
        panic!("a reported worker is ready")
    };
    assert_eq!(done.outcome, end.done(&shell));
    (sink.lines(), end)
}

#[test]
fn watched_lines_surface_one_by_one() {
    let (lines, end) = watched(None, |_, child| {
        child.write_stdout(b"one\ntwo")?;
        child.write_stderr(b"bad\r\n")?;
        Ok(Value::UNIT)
    });
    assert_eq!(lines, ["job: one", "job:err: bad", "job: two"]);
    assert!(matches!(end, End::Ok(_)));
}

/// Unterminated tails are flushed even when joining a child panics, each even
/// if the other's flush panics; the body's panic outranks stdout's, and
/// stdout's stderr's.
#[test]
fn watched_tails_are_flushed_whatever_panics() {
    type Panics = fn(&WatchEvent) -> Option<&'static str>;
    let both: Panics = |line| Some(if line.label == "job" { "out" } else { "err" });
    let err_only: Panics = |line| (line.label == "job:err").then_some("err");
    for (body, panics, expected) in [
        (Some("body"), None, "body"),
        (Some("child"), None, "child"),
        (Some("body"), Some(both), "body"),
        (None, Some(both), "out"),
        (None, Some(err_only), "err"),
    ] {
        let (lines, end) = watched(panics, move |m, child| {
            child.write_stdout(b"tail").unwrap();
            child.write_stderr(b"oops").unwrap();
            match body {
                Some("child") => drop(spawn_with(m, child, |_, _| panic!("child"))),
                Some(message) => panic!("{message}"),
                None => {}
            }
            Ok(Value::UNIT)
        });
        assert_eq!(lines, ["job: tail", "job:err: oops"], "{expected}");
        assert!(
            matches!(&end, End::Panic(text) if text == expected),
            "{expected}: {end:?}"
        );
    }
}

/// The panic passes the capture that holds the body's stdout; the watched stream comes back.
#[test]
fn a_panic_inside_a_capture_still_hands_on_the_watched_partial_line() {
    let mut shell = crate::Builtins {
        statics: vec![crate::shell::builtins::WATCH_BUILTIN, &BOOM],
        ..crate::Builtins::default()
    }
    .shell(
        crate::io::terminal::TerminalState::default(),
        crate::test_helper::process_cwd(),
    )
    .expect("a test host resolves its baseline");
    let (sink, _) = Deferred::default().mooring();
    let source = "await !{watch 'job' { to-string tail\n\
                  let x = within [handlers: [:]] { to-string lost\nboom\nto-string a }\nreturn $x }}";
    let request = crate::shell::run::RunRequest {
        session: Some(sink.clone()),
        ..captured(source).into()
    };
    let ending = shell.run(request).expect_ran();
    assert!(
        matches!(&ending, End::Panic(text) if text == "boom"),
        "{ending:?}"
    );
    assert_eq!(sink.lines(), ["job: tail"]);
}

/// A sink that panics on a whole line has taken the write: neither that line
/// nor those after it are flushed again at the end.
#[test]
fn a_panicking_line_is_not_delivered_again() {
    let (lines, end) = watched(Some(|_| Some("line")), |_, child| {
        child.write_stdout(b"a\nb\nc").unwrap();
        Ok(Value::UNIT)
    });
    assert_eq!(lines, ["job: a"]);
    assert!(matches!(end, End::Panic(text) if text == "line"));
}

/// A native pipeline stage owns a clone of the watched sink, with a pending
/// tail of its own.
#[test]
fn a_watched_pipelines_stage_flushes_its_own_tail() {
    let mut shell = shell_with(crate::shell::builtins::WATCH_BUILTIN);
    let (sink, _) = Deferred::default().mooring();
    let source = "await !{watch 'job' { \
                  to-string 'tail' | !{ let text = from-string; to-string $text } }}";
    let request = crate::shell::run::RunRequest {
        session: Some(sink.clone()),
        ..captured(source).into()
    };
    shell
        .run(request)
        .expect_ran()
        .into_settled()
        .expect("the pipeline returns");
    assert_eq!(sink.lines(), ["job: tail"]);
}

// ── `detach` ─────────────────────────────────────────────────────────

/// Nothing is born of a refused `detach`; the program is looked up past
/// handlers and argv builtins, and one not found fails as a command does.
#[cfg(unix)]
#[test]
fn detach_vets_its_arguments_and_looks_up_a_program() {
    let mut shell = shell_with(crate::shell::builtins::DETACH_BUILTIN);
    let mut detach = |src: &str| shell.run(captured(src)).expect_ran().into_settled();
    for (src, status) in [
        ("detach 'x' '' []", 125),
        ("detach '  ' 'true' []", 125),
        ("detach \"one\ntwo\" 'true' []", 125),
        ("detach 'x' definitely-not-a-real-tool-xyz []", 127),
    ] {
        let refused = error(detach(src).expect_err(src));
        assert_eq!(refused.failure_code().get(), status, "{src}: {refused}");
    }
    for src in [
        "within [handlers: [:, true: { |args| echo ...$args }]] { detach 'x' 'true' [] }",
        "within [handler: { |n _a| echo $n }] { detach 'x' 'true' [] }",
        "detach 'x' echo ['hi']",
    ] {
        let born = detach(src).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        assert!(
            field(&born, "pid").as_int().is_some_and(|pid| pid > 0),
            "{src}"
        );
    }
}
