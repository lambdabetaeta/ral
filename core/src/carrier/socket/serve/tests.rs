use super::*;
use crate::authority::policy::GrantStack;
use crate::carrier::testkit::{
    Answers, BARE, assert_normalized, definition, enquiring_runtime, foreign_frame, host_error,
};
use crate::carrier::{Host, IdentityTransport, SocketTransport, Transport, dispatch_to_report};
use crate::data::datum::tag;
use crate::fact::{ExitCode as _, OWN_FAILURE, Reason, WorkerState};
use crate::path::EnginePath;
use crate::process::{CancelCause, SessionScope};
use crate::protocol::channel::Liveness;
use crate::protocol::{Ending, PROTOCOL_VERSION, RunResult};
use crate::shell::runtime::{EventSink, SurfaceSink, Surfaced};
use crate::source::SourceOrigin;
use crate::test_helper::{SLEEP, eventually};
use std::sync::atomic::AtomicUsize;

const WAIT: Duration = Duration::from_secs(10);
/// Longer than any test here.
const PATIENCE: Duration = Duration::from_secs(60);

fn captured(source: &str) -> Run {
    Run::captured(source, SourceOrigin::named("<test>"))
}

fn cancelled() -> SessionScope {
    let scope = SessionScope::default();
    scope.cancel(RootCause::Cancelled);
    scope
}

// ── Enquiries, with the answers supplied directly ─────────────────────

/// The engine's host, and the front end's side of its socket.
fn channel_host() -> (ChannelHost, channel::Channel) {
    let (front, back) = crate::process::cloexec_socketpair().unwrap();
    let writer = Arc::new(Mutex::new(channel::Channel::from_stream(back)));
    let host = ChannelHost {
        writer,
        fault: Arc::default(),
        next: AtomicU64::default(),
        senders: Mutex::default(),
    };
    (host, channel::Channel::from_stream(front))
}

fn question(id: EnquiryId) -> Frame {
    let request = FOValue::Unit;
    let run = None;
    Frame::Session(SessionEvent::Enquiry { id, run, request })
}

/// Every way out of an enquiry deregisters it.
fn assert_drained(host: &ChannelHost) {
    assert!(host.senders.lock_ignore_poison().is_empty());
}

#[test]
fn an_enquiry_wakes_and_withdraws_when_its_scope_is_cancelled_parked_or_not() {
    for parked in [true, false] {
        let scope = SessionScope::default().child();
        let (host, mut peer) = channel_host();
        let cancel = || scope.cancel(CancelCause::Cancelled);
        let stopped = std::thread::scope(|threads| {
            if parked {
                threads.spawn(|| {
                    let sent = || !host.senders.lock_ignore_poison().is_empty();
                    let sent = eventually(WAIT, || sent().then_some(()));
                    cancel();
                    assert!(sent.is_some());
                });
            } else {
                cancel();
            }
            host.ask(question, &scope)
        });
        assert!(stopped.is_err(), "parked={parked}");
        assert_eq!(peer.read_frame().unwrap(), Some(question(EnquiryId(0))));
        let withdrawn = Frame::Session(SessionEvent::Withdrawn(EnquiryId(0)));
        assert_eq!(peer.read_frame().unwrap(), Some(withdrawn));
        host.answer(EnquiryId(0), Ok(FOValue::Unit));
        assert_drained(&host);
    }
}

#[test]
fn an_answer_already_in_hand_outranks_cancellation() {
    let (host, _peer) = channel_host();
    let ready = |answer: Result<FOValue, Fault>| {
        let frame = |id| {
            host.answer(id, answer);
            question(id)
        };
        host.ask(frame, &cancelled().child())
    };
    let answered = FOValue::Int { value: 42 };
    assert_eq!(ready(Ok(answered.clone())).unwrap(), answered);
    let refusal = || host_error(Reason::raised(std::num::NonZeroU8::MIN, "no"));
    let error = ready(Err(refusal().into())).unwrap_err();
    assert_normalized(&refusal(), &error);
    assert_drained(&host);
}

#[test]
fn two_askers_at_once_each_get_their_own_answer() {
    let (host, mut peer) = channel_host();
    let value = |EnquiryId(id)| FOValue::Int {
        value: id.cast_signed(),
    };
    std::thread::scope(|threads| {
        for _ in 0..2 {
            threads.spawn(|| {
                let mut mine = None;
                let frame = |id| question(*mine.insert(id));
                let got = host.ask(frame, &SessionScope::default()).unwrap();
                assert_eq!(Some(got), mine.map(value));
            });
        }
        let asked = [(); 2].map(|()| peer.read_frame().unwrap());
        for frame in asked.into_iter().rev() {
            let Some(Frame::Session(SessionEvent::Enquiry { id, .. })) = frame else {
                panic!("{frame:?}");
            };
            host.answer(id, Ok(value(id)));
        }
    });
}

#[test]
fn an_enquiry_that_cannot_be_sent_says_why() {
    let (host, peer) = channel_host();
    drop(peer);
    let refused = (host.ask(question, &SessionScope::default())).unwrap_err();
    let lost = ProtocolFailure::ConnectionLostDuringEnquiry;
    assert_eq!(refused.reason, Reason::Protocol(Box::new(lost)));
    assert_drained(&host);
}

// ── The session, against a front end the test plays ───────────────────

type Session = std::thread::JoinHandle<u8>;

/// A session of `definitions`, and the front end's side of its socket.
fn session(
    definitions: &'static [EngineDefinition],
    write_stall: Duration,
) -> (UnixStream, Session) {
    let (front, back) = crate::process::cloexec_socketpair().unwrap();
    let engine = std::thread::spawn(move || {
        let channel = channel::Channel::from_stream(back);
        engine_session(
            channel,
            definitions,
            &GrantStack::default(),
            PATIENCE,
            write_stall,
        )
    });
    (front, engine)
}

/// The test process's own cwd, so that attaching does not change it.
fn attach(definition: &str) -> Attach {
    Attach::new(
        definition,
        EnginePath::Host(std::env::current_dir().unwrap()),
    )
}

struct Front {
    channel: channel::Channel,
    /// Kept to half-close: the engine reads EOF while its reports still cross.
    end: UnixStream,
    /// Frames read past while awaiting another.
    seen: Vec<Frame>,
    engine: Session,
}

impl Front {
    fn unattached(write_stall: Duration) -> Self {
        static DEFINITIONS: [EngineDefinition; 1] = [definition(
            "test",
            |_| {
                let mut runtime = crate::shell::boot::boot_runtime(
                    crate::io::terminal::TerminalState::default(),
                    crate::shell::boot::BakedPrelude::runtime(),
                    &crate::shell::boot::Builtins::default(),
                )?;
                runtime.install_builtins(crate::shell::builtins::SURFACE_BUILTIN);
                Ok(runtime)
            },
            |_, _| Ok(GrantStack::default()),
        )];
        let (front, engine) = session(&DEFINITIONS, write_stall);
        Self {
            end: front.try_clone().unwrap(),
            channel: channel::Channel::from_stream(front),
            seen: Vec::new(),
            engine,
        }
    }

    fn attached(write_stall: Duration) -> Self {
        let mut front = Self::unattached(write_stall);
        front.send(Frame::Attach(attach("test")));
        front
    }

    fn send(&mut self, frame: Frame) {
        self.channel.write_frame(frame).unwrap();
    }

    fn dispatch(&mut self, id: u64, source: &str) {
        self.send(Frame::Dispatch {
            id: DispatchId(id),
            run: Box::new(captured(source)),
        });
    }

    fn expect<T>(&mut self, wanted: impl Fn(&Frame) -> Option<T>) -> T {
        if let Some(found) = self.seen.iter().find_map(&wanted) {
            return found;
        }
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let readable = self.channel.poll_readable(Some(left)).unwrap();
            assert!(readable, "no such frame in {WAIT:?}: {:?}", self.seen);
            let frame = self.channel.read_frame().unwrap().expect("a living engine");
            if let Some(found) = wanted(&frame) {
                return found;
            }
            self.seen.push(frame);
        }
    }

    fn report(&mut self, dispatch: u64) -> Report {
        self.expect(|frame| match frame {
            Frame::Event {
                id,
                event: Event::Report(report),
            } if id.0 == dispatch => Some(report.clone()),
            _ => None,
        })
    }

    fn hang_up(self) -> u8 {
        self.end.shutdown(std::net::Shutdown::Write).unwrap();
        self.engine.join().unwrap()
    }
}

fn is_two(report: &Report) -> bool {
    matches!(
        report,
        Report::Ran(RunResult {
            ending: Ending::Ok(FOValue::Int { value: 2 }),
            ..
        })
    )
}

#[test]
fn detach_acknowledges_engine_and_loose_worker_teardown() {
    let mut front = Front::attached(PATIENCE);
    front.dispatch(1, "let h = spawn { /bin/sleep 30 }");
    front.report(1);
    front.send(Frame::Detach);
    front.expect(|f| matches!(f, Frame::Session(SessionEvent::Ended)).then_some(()));
    assert_eq!(front.engine.join().unwrap(), 0);
}

#[test]
fn a_session_never_attached_ends_with_its_status() {
    use std::io::Write as _;
    let unattached = || Front::unattached(PATIENCE);
    assert_eq!(unattached().hang_up(), 0, "a hangup is an orderly close");
    let mut early = unattached();
    early.send(Frame::Ping(1));
    assert_eq!(
        early.engine.join().unwrap(),
        OWN_FAILURE.get(),
        "only an attach comes first"
    );

    let refusal = |front: &mut Front| {
        front.expect(|f| match f {
            Frame::Session(SessionEvent::Refused(why)) => Some(why.reason.clone()),
            _ => None,
        })
    };
    let mut unknown = unattached();
    unknown.send(Frame::Attach(attach("no-such-definition")));
    let failure = ProtocolFailure::UnknownDefinition("no-such-definition".into());
    assert_eq!(refusal(&mut unknown), Reason::Protocol(Box::new(failure)));
    assert_eq!(unknown.engine.join().unwrap(), OWN_FAILURE.get());

    let mut foreign = unattached();
    foreign.end.write_all(&foreign_frame()).unwrap();
    let failure = ProtocolFailure::VersionMismatch {
        front: PROTOCOL_VERSION + 1,
        engine: PROTOCOL_VERSION,
    };
    assert_eq!(refusal(&mut foreign), Reason::Protocol(Box::new(failure)));
    assert_eq!(foreign.engine.join().unwrap(), OWN_FAILURE.get());
}

#[test]
fn a_frame_out_of_protocol_ends_the_session() {
    let mut front = Front::attached(PATIENCE);
    front.send(Frame::Pong(1));
    assert_eq!(front.engine.join().unwrap(), OWN_FAILURE.get());
}

#[test]
fn a_busy_engine_refuses_a_dispatch_and_a_probe_and_hangup_ends_its_run() {
    let mut front = Front::attached(PATIENCE);
    front.dispatch(1, "/bin/sleep 30");
    front.dispatch(2, "$[1 + 1]");
    let busy = Report::refused(Reason::Protocol(Box::new(ProtocolFailure::Busy)));
    assert_eq!(front.report(2), busy);
    front.send(Frame::Probe {
        id: DispatchId(3),
        probe: Probe::Cwd,
    });
    let reading = front.expect(|f| match f {
        Frame::Event {
            id: DispatchId(3),
            event: Event::Reading(answer),
        } => Some(answer.clone()),
        _ => None,
    });
    assert_eq!(reading, Err(ProbeFailure::Busy));
    assert_eq!(front.hang_up(), 0);
}

/// The strike follows its dispatch at once, before the worker has begun it.
#[test]
fn an_interrupt_unwinds_the_run_it_names_and_the_session_lives_on() {
    let mut front = Front::attached(PATIENCE);
    front.dispatch(1, "/bin/sleep 30");
    front.send(Frame::Strike {
        dispatch: DispatchId(1),
        cause: CancelCause::Interrupted,
    });
    assert_eq!(front.report(1).code(), 130);
    front.dispatch(2, "$[1 + 1]");
    assert!(is_two(&front.report(2)));
    assert_eq!(front.hang_up(), 0);
}

#[test]
fn a_worker_settled_after_its_dispatch_crosses_as_a_session_frame() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = tmp.path().join("gate");
    let mut front = Front::attached(PATIENCE);
    let wait = format!("until [ -e {} ]; do sleep 0.01; done", gate.display());
    front.dispatch(1, &format!("let h = spawn {{ sh -c '{wait}' }}"));
    front.report(1);
    std::fs::write(gate, "").unwrap();
    let batch = front.expect(|f| match f {
        Frame::Session(SessionEvent::DeferredSurface(batch)) => Some(batch.clone()),
        _ => None,
    });
    assert!(matches!(batch.last(), Some(Surfaced::Done(_))), "{batch:?}");
    assert_eq!(front.hang_up(), 0);
}

/// The writer is recorded as at fault before the reader can see the socket's end.
#[test]
fn a_failed_write_is_recorded_and_shuts_the_channel() {
    let (channel, mut peer) = channel::Channel::pair().unwrap();
    channel
        .set_write_deadline(Duration::from_millis(5))
        .unwrap();
    let (writer, fault) = (Mutex::new(channel), AtomicBool::new(false));
    let flood = || write_or_disconnect(&writer, &fault, Frame::Ping(7));
    let error = std::iter::repeat_with(flood).find_map(Result::err);
    assert!(matches!(error, Some(WriteError::Disconnected)));
    assert!(fault.load(Ordering::SeqCst));
    while let Ok(Some(_)) = peer.read_frame() {}
}

/// Between frames, or inside one: only an engine that nobody has spoken to waits for ever.
#[test]
fn a_front_end_that_falls_silent_is_treated_as_dead() {
    use std::io::Write as _;
    let patience = Duration::from_millis(60);
    let session = |patience| {
        let (front, back) = crate::process::cloexec_socketpair().unwrap();
        let engine = std::thread::spawn(move || {
            let (channel, house) = (channel::Channel::from_stream(back), GrantStack::default());
            engine_session(channel, &BARE, &house, patience, PATIENCE)
        });
        (front, engine)
    };
    let mut whole = Vec::new();
    let frame = encode(Frame::Attach(attach("bare"))).unwrap();
    crate::protocol::frame::put(&mut whole, &frame).unwrap();
    for said in [&whole[..2], &whole[..40], &whole[..]] {
        let (mut front, engine) = session(patience);
        front.write_all(said).unwrap();
        assert_eq!(
            engine.join().unwrap(),
            OWN_FAILURE.get(),
            "{} bytes",
            said.len()
        );
    }
    let (front, engine) = session(patience);
    std::thread::sleep(2 * patience);
    assert!(!engine.is_finished());
    drop(front);
    assert_eq!(engine.join().unwrap(), 0);
}

/// The front end hangs up only on the engine's side: its socket stays open.
#[test]
fn a_front_end_that_stops_reading_is_treated_as_dead() {
    let mut front = Front::attached(Duration::from_millis(50));
    let word = "x".repeat(1 << 16);
    let big = "$w".repeat(16);
    front.dispatch(1, &format!("let w = '{word}'; surface `data \"{big}\""));
    let ended = eventually(WAIT, || front.engine.is_finished().then_some(()));
    assert!(ended.is_some(), "a stalled surface write ends the session");
    assert_eq!(front.engine.join().unwrap(), OWN_FAILURE.get());
}

// ── The session, against the socket carrier ─────────────────────────────

fn adopt(front: UnixStream, definition: &str) -> SocketTransport {
    let transport = SocketTransport::adopt(front, Liveness::default()).unwrap();
    transport.attach(attach(definition));
    transport.await_attached(None).unwrap();
    transport
}

fn identity(definitions: &'static [EngineDefinition], tag: &str) -> IdentityTransport {
    IdentityTransport::boot(definitions, attach(tag), SessionScope::default()).unwrap()
}

/// Dispatch `run` under a host that answers `answer`, `surfaced` or not yet.
fn answered(
    transport: &dyn Transport,
    run: Run,
    surfaced: bool,
    answer: Result<FOValue, Error>,
) -> Report {
    let surfaced = Arc::new(Flag(AtomicBool::new(surfaced)));
    let mut host = Answering { surfaced, answer };
    dispatch_to_report(transport, run, &mut host, &SessionScope::default()).unwrap()
}

/// Answers enquiries with `answer`, once `surface-first` has surfaced.
#[derive(Default)]
struct Flag(AtomicBool);

impl EventSink for Flag {
    fn emit(&self, value: Surfaced, _: &Scope) {
        if value == Surfaced::Script(tag("surface-first", None)) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

struct Answering {
    surfaced: Arc<Flag>,
    answer: Result<FOValue, Error>,
}

impl Host for Answering {
    fn listener(&self) -> SurfaceSink {
        self.surfaced.clone()
    }

    fn enquire(&mut self, _: FOValue, _: &Scope) -> Result<FOValue, Error> {
        assert!(
            self.surfaced.0.load(Ordering::SeqCst),
            "a surface reaches the host before an enquiry"
        );
        self.answer.clone()
    }
}

#[test]
fn both_carriers_surface_before_they_ask_and_report_the_answer_or_refusal() {
    static DEFINITIONS: [EngineDefinition; 1] = [definition(
        "asking",
        |spec| {
            let mut runtime = enquiring_runtime(spec)?;
            runtime.install_builtins(crate::shell::builtins::SURFACE_BUILTIN);
            Ok(runtime)
        },
        |_, _| Ok(GrantStack::default()),
    )];
    let ask = |transport: &dyn Transport, answer| {
        let run = captured("surface `surface-first; ask-host");
        answered(transport, run, false, answer)
    };
    let exercise = |transport: &dyn Transport| {
        assert!(is_two(&ask(transport, Ok(FOValue::Int { value: 2 }))));
        let reason = Reason::host(&crate::fact::TestCause {
            message: "refused".into(),
            advice: vec!["host advice".into()],
        });
        let Report::Ran(RunResult {
            ending: Ending::Err(fact),
            rendered,
            ..
        }) = ask(transport, Err(host_error(reason.clone())))
        else {
            panic!("a host refusal is an evaluated error");
        };
        // The host's own place in its source stays with the host.
        assert_eq!(fact.reason(), &reason);
        assert_eq!(fact.frame(), "ask-host");
        assert_eq!(&*fact.site().script, "<test>");
        let mut rest = rendered.as_str();
        for word in ["outer: inner", "refused", "first", "second", "host advice"] {
            let (_, after) = rest.split_once(word).expect(&rendered);
            rest = after;
        }
    };

    exercise(&identity(&DEFINITIONS, "asking"));
    let (front, engine) = session(&DEFINITIONS, PATIENCE);
    let transport = adopt(front, "asking");
    exercise(&transport);
    transport.end(None).unwrap();
    assert_eq!(engine.join().unwrap(), 0);
}

/// A run aside computes and asks; whatever else it tries is refused, and the
/// session keeps its names, its worker and its powers.
#[test]
fn both_carriers_run_aside_without_powers_names_or_workers() {
    use crate::shell::builtins::{DETACH_BUILTIN, WATCH_BUILTIN};
    static DEFINITIONS: [EngineDefinition; 1] = [definition(
        "beside",
        |spec| {
            let mut runtime = enquiring_runtime(spec)?;
            runtime.install_builtins(DETACH_BUILTIN);
            runtime.install_builtins(WATCH_BUILTIN);
            crate::shell::run::tests::install_act(&mut runtime, "panic-now", |_, _| panic!("boom"));
            Ok(runtime)
        },
        |_, _| Ok(GrantStack::default()),
    )];
    let exercise = |transport: &dyn Transport| {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name).display().to_string();
        std::fs::write(at("m.ral"), "let a = $[2]\n").unwrap();
        let (module, out) = (at("m.ral"), at("out"));
        let run = |aside, src: &str| {
            let run = Run {
                aside,
                ..captured(src)
            };
            answered(transport, run, true, Ok(FOValue::Int { value: 2 }))
        };
        let reads = format!("let m = use '{module}'; return $m[a]");
        let writes = format!("echo hi > '{out}'");
        let born = format!("let mine = $[2]; let w = spawn {{ {SLEEP} 60 }}; return $mine");
        let made = || std::fs::exists(&out).unwrap();
        assert!(is_two(&run(false, &born)));

        for src in [
            "return $[1 + 1]",
            "ask-host",
            "let theirs = $[2]; return $theirs",
        ] {
            assert!(is_two(&run(true, src)), "{src}");
        }
        for (src, why) in [
            (writes.as_str(), "does not allow write access"),
            (
                &format!("from-string < '{module}'"),
                "does not allow read access",
            ),
            ("ls", "denied by active grant"),
            (&format!("{SLEEP} 0"), "denied by active grant"),
            ("cd /", "cd requires `allow: [shell: [`chdir]]`"),
            (
                &format!("detach 'x' '{SLEEP}' ['0']"),
                "an active grant withholds it",
            ),
            ("spawn { return $[1] }", "this run may start no worker"),
            ("watch 'x' { return $[1] }", "this run may start no worker"),
        ] {
            let Report::Ran(RunResult {
                ending: Ending::Err(fact),
                rendered,
                ..
            }) = run(true, src)
            else {
                panic!("{src} is refused as it runs");
            };
            assert!(rendered.contains(why), "{src}: {rendered}");
            assert_eq!(&*fact.site().script, "<test>", "{src}");
        }
        let unread = |aside, src: &str, why: &str| {
            let Report::Static { rendered, .. } = run(aside, src) else {
                panic!("{src} is refused before it runs");
            };
            assert!(rendered.contains(why), "{src}: {rendered}");
        };
        unread(true, &reads, "reading this module was denied");
        unread(true, "return $mine", "undefined variable");
        unread(false, "return $theirs", "undefined variable");
        assert!(!made());

        let Report::Ran(RunResult { ending, .. }) = run(true, "panic-now") else {
            panic!("a panic is a run's ending");
        };
        assert_eq!(ending, Ending::Panic("boom".into()));
        assert!(is_two(&run(false, &reads)));
        assert!(matches!(run(false, &writes), Report::Ran(_)) && made());
        let workers = transport.workers().unwrap();
        assert!(
            matches!(workers.as_slice(), [w] if w.state == WorkerState::Running),
            "{workers:?}"
        );
        assert!(is_two(&run(false, "cancel $w; return $mine")));
    };
    exercise(&identity(&DEFINITIONS, "beside"));
    let (front, engine) = session(&DEFINITIONS, PATIENCE);
    let transport = adopt(front, "beside");
    exercise(&transport);
    transport.end(None).unwrap();
    assert_eq!(engine.join().unwrap(), 0);
}

static ASKING: [EngineDefinition; 1] = [definition("asking", enquiring_runtime, |_, _| {
    Ok(GrantStack::default())
})];

#[test]
fn both_carriers_answer_workers_and_stages_from_the_session_host() {
    let exercise = |transport: &dyn Transport| {
        // Answers 2, once no writer holds the gate.
        let gate = Arc::new(std::sync::RwLock::new(()));
        let held = gate.clone();
        transport.set_session_host(Arc::new(Answers(move |_, _: &Scope| {
            drop(held.read().unwrap());
            Ok(FOValue::Int { value: 2 })
        })));
        let run = |aside, src: &str| {
            let run = Run {
                aside,
                ..captured(src)
            };
            answered(transport, run, true, Ok(FOValue::Int { value: 9 }))
        };
        let holds = |src: &str| {
            let Report::Ran(RunResult { ending, .. }) = run(false, src) else {
                panic!("{src} runs");
            };
            assert!(matches!(ending, Ending::Ok(_)), "{src}: {ending:?}");
        };
        // A worker asks the session host, its run's own thread that run's.
        let shut = gate.write().unwrap();
        holds("let a = spawn { ask-host }");
        drop(shut);
        holds(
            "if $[!{await $a} != 2 || !{ask-host} != 9] { fail [status: 1, message: 'crossed'] } else {}",
        );
        // A stage of a plain run asks the session host, one of an aside run nobody.
        let staged = "!{ let x = ask-host; to-string \"$x\" } | from-string";
        holds(&format!(
            "let s = {staged}; if $[$s != '2'] {{ fail [status: 1, message: 'crossed'] }} else {{}}"
        ));
        let Report::Ran(RunResult {
            ending: Ending::Err(fact),
            ..
        }) = run(true, staged)
        else {
            panic!("an aside stage has nobody to ask");
        };
        let nobody = crate::fact::StateFailure::NoEnquiryHandler;
        assert_eq!(fact.reason(), &Reason::State(Box::new(nobody)));
    };
    exercise(&identity(&ASKING, "asking"));
    let (front, engine) = session(&ASKING, PATIENCE);
    let transport = adopt(front, "asking");
    exercise(&transport);
    transport.end(None).unwrap();
    assert_eq!(engine.join().unwrap(), 0);
}

/// The front end ends an answer once the run is stopped, before the engine knows.
#[test]
fn a_stop_outranks_the_error_that_it_made_of_an_answer() {
    let own = "try { ask-host } { |_| ask-host }";
    let staged = "!{ let x = try { ask-host } { |_| ask-host }; to-string \"$x\" } | from-string";
    let wall = Some(Duration::from_millis(200));
    for (source, wall, cause) in [
        (own, wall, CancelCause::TimedOut),
        (staged, wall, CancelCause::TimedOut),
        (staged, None, CancelCause::Interrupted),
    ] {
        let within = SessionScope::default().child();
        let asked = Arc::new(AtomicUsize::new(0));
        let (count, esc) = (asked.clone(), within.clone());
        let mut host = Answers(move |_, scope: &Scope| {
            count.fetch_add(1, Ordering::SeqCst);
            if wall.is_none() {
                esc.cancel(cause);
            } else {
                while scope.cause().is_none() {
                    std::hint::spin_loop();
                }
            }
            let no = Reason::raised(std::num::NonZeroU8::MIN, "no");
            Err(host_error(no))
        });
        let run = Run {
            wall,
            ..captured(source)
        };
        let (report, _) = relayed(&ASKING, "asking", |transport| {
            transport.set_session_host(Arc::new(host.clone()));
            dispatch_to_report(transport, run, &mut host, &within).unwrap()
        });
        let Report::Ran(RunResult { ending, .. }) = report else {
            panic!("{source} runs");
        };
        assert_eq!(ending, Ending::Stopped(cause), "{source}");
        assert_eq!(asked.load(Ordering::SeqCst), 1, "{source}: the handler ran");
    }
}

/// `run` over a socket engine, and the frames the front end sent it. The relay records
/// each before the engine can answer it, which hears of a run and of its stop late.
fn relayed<R>(
    definitions: &'static [EngineDefinition],
    tag: &str,
    run: impl FnOnce(&SocketTransport) -> R,
) -> (R, Vec<Frame>) {
    let (front, relay_front) = crate::process::cloexec_socketpair().unwrap();
    let (relay_back, engine) = session(definitions, PATIENCE);
    let traffic = |f: &Frame| matches!(f, Frame::Dispatch { .. } | Frame::Strike { .. });
    let end = relay_back.try_clone().unwrap();
    let mut from_front = channel::Channel::from_stream(relay_front);
    let mut to_front = from_front.try_clone().unwrap();
    let mut from_back = channel::Channel::from_stream(relay_back);
    let mut to_back = from_back.try_clone().unwrap();
    let uplink = std::thread::spawn(move || {
        let mut frames = Vec::new();
        while let Ok(Some(frame)) = from_front.read_frame() {
            frames.push(frame.clone());
            if traffic(&frame) {
                std::thread::sleep(POLL_SLICE * 3);
            }
            if to_back.write_frame(frame).is_err() {
                break;
            }
        }
        end.shutdown(std::net::Shutdown::Write).unwrap();
        frames
    });
    let downlink = std::thread::spawn(move || {
        while let Ok(Some(frame)) = from_back.read_frame() {
            // Hold a report across polls, to expose a second strike.
            if matches!(
                &frame,
                Frame::Event {
                    event: Event::Report(_),
                    ..
                }
            ) {
                std::thread::sleep(POLL_SLICE * 3);
            }
            if to_front.write_frame(frame).is_err() {
                break;
            }
        }
        to_front.shutdown();
    });
    let transport = adopt(front, tag);
    let result = run(&transport);
    drop(transport);
    let frames = uplink.join().unwrap();
    downlink.join().unwrap();
    assert_eq!(engine.join().unwrap(), 0);
    (result, frames.into_iter().filter(traffic).collect())
}

fn dispatch(transport: &SocketTransport, source: &str, within: &Scope) -> Report {
    dispatch_to_report(transport, captured(source), &mut (), within).unwrap()
}

#[test]
fn cancelling_within_strikes_its_socket_dispatch_once_and_not_the_next() {
    let tmp = tempfile::tempdir().unwrap();
    let running = tmp.path().join("running");
    let source = format!("sh -c 'touch {}; exec sleep 30'", running.display());
    let within = SessionScope::default().child();
    let ((first, next), frames) = relayed(&BARE, "bare", |transport| {
        let first = std::thread::scope(|threads| {
            threads.spawn(|| {
                let started = eventually(WAIT, || running.exists().then_some(()));
                within.cancel(CancelCause::Cancelled);
                assert!(started.is_some());
            });
            dispatch(transport, &source, &within)
        });
        (
            first,
            dispatch(transport, "$[1 + 1]", &SessionScope::default()),
        )
    });
    assert_eq!(first.code(), Ending::Stopped(CancelCause::Cancelled).code());
    assert!(is_two(&next));
    let [
        Frame::Dispatch { id, .. },
        Frame::Strike {
            dispatch,
            cause: CancelCause::Cancelled,
        },
        Frame::Dispatch { .. },
    ] = &frames[..]
    else {
        panic!("one strike, before the next dispatch: {frames:?}")
    };
    assert_eq!(dispatch, id);
}

/// Even a cause that would end a session ends only the dispatch it struck.
#[test]
fn a_dispatch_under_a_cancelled_scope_is_struck_first_and_runs_no_effect() {
    let tmp = tempfile::tempdir().unwrap();
    let effect = tmp.path().join("effect");
    let causes = [
        CancelCause::ReaderGone,
        CancelCause::Interrupted,
        CancelCause::Cancelled,
        CancelCause::TimedOut,
        CancelCause::Terminated,
        CancelCause::Aborted,
    ];
    let ((), frames) = relayed(&BARE, "bare", |transport| {
        for cause in causes {
            let within = SessionScope::default().child();
            within.cancel(cause);
            let source = format!("touch {}", effect.display());
            let Report::Ran(RunResult { ending, .. }) = dispatch(transport, &source, &within)
            else {
                panic!("a struck run still reports its ending");
            };
            assert_eq!(ending, Ending::Stopped(cause));
            assert_eq!(transport.session_ended(), Ok(None));
        }
        assert!(is_two(&dispatch(
            transport,
            "$[1 + 1]",
            &SessionScope::default()
        )));
    });
    assert!(!effect.exists());
    for (pair, cause) in frames.chunks(2).zip(causes) {
        let [
            Frame::Strike {
                dispatch,
                cause: struck,
            },
            Frame::Dispatch { id, .. },
        ] = pair
        else {
            panic!("the strike goes ahead of its dispatch: {pair:?}")
        };
        assert_eq!((dispatch, *struck), (id, cause));
    }
    assert_eq!(frames.len(), 2 * causes.len() + 1);
}
