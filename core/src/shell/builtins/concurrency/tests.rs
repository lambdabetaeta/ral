use super::*;
use crate::builtin::{BuiltinBody, BuiltinEntry};
use crate::data::FOValue;
use crate::fact::{ExitCode as _, FailureCode as _};
use crate::fact::{InvalidCause, Multiline, OperationState, Reason, StateFailure, WorkerCap};
use crate::io::{ByteBuffer, CapturedBytes, Streams, new_buffer};
use crate::ir::{MapRef, VClosRef, View};
use crate::process::{CancelCause, DurableRoot, Scope, ScopeNode};
use crate::shell::concurrency::{
    Birth, BroodGuard, BroodOwner, Cradle, HandleInner, Sample, await_handle, exit_brood,
    first_ready, legible_title, spawn_child,
};
use crate::shell::runtime::{
    Break, DeferredSink, End, Error, Escape, Owner, ReapCause, Stop, TitlePolicy, WatchEvent,
    WorkerId,
};
use crate::test_helper::SLEEP;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// Release-on-drop gate guard so a panicking assertion never parks a worker
/// thread for the rest of the test binary.
struct GateGuard(Option<mpsc::Sender<()>>);

impl GateGuard {
    fn new() -> (Self, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        (Self(Some(tx)), rx)
    }

    fn release(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.release();
    }
}

fn status(b: Break) -> u8 {
    match b {
        Break::Error(e) => e.failure_code().get(),
        other @ Break::Escape(_) => panic!("expected Break::Error, got {other:?}"),
    }
}

/// `verb`'s refusal of a handle whose result was already claimed: an ordinary
/// error, not a stop.
fn expect_claimed(b: Break, verb: &str) {
    match b {
        Break::Error(e) => {
            assert_eq!(
                e.reason,
                Reason::State(Box::new(StateFailure::WorkerClaimed(OperationState {
                    operation: verb.into()
                },)))
            );
            assert_eq!(e.hints(), []);
        }
        other @ Break::Escape(_) => panic!("expected the already-claimed error, got {other:?}"),
    }
}

/// A titled spawn's birth.
fn spawned(title: &str) -> Birth {
    Birth::Spawn {
        title: Some(title.into()),
    }
}

/// A handle whose worker dropped its completion permit unfinished, modelling a
/// panic. The buffers are pre-seeded so a ready outcome can be checked for them.
fn handle_with_panicked_worker(stdout: &[u8], stderr: &[u8]) -> HandleInner {
    let buffers = Streams::<ByteBuffer>::default();
    buffers.stdout.append(stdout);
    buffers.stderr.append(stderr);
    let (handle, _) = HandleInner::new(
        WorkerId::mint(),
        "<test>",
        DurableRoot::default().child(),
        buffers,
    );
    handle
}

fn expect_variant<'a>(v: impl Into<VClosRef<'a>>, label: &str) -> VClosRef<'a> {
    let v = v.into();
    match v.view() {
        View::Variant { label: l, payload } if l.as_ref() == label => payload,
        _ => panic!("expected `{label} with payload, got {v:?}"),
    }
}

fn expect_map<'a>(v: impl Into<VClosRef<'a>>) -> MapRef<'a> {
    let v = v.into();
    match v.view() {
        View::Map(m) => m,
        _ => panic!("expected Map, got {v:?}"),
    }
}

/// A record's field, borrowed.
fn field<'a>(record: &'a ValClos, key: &str) -> Option<VClosRef<'a>> {
    expect_map(record).get(key)
}

/// The [`FOValue`] dual of [`expect_variant`].
fn fo_expect_variant<'a>(v: &'a FOValue, label: &str) -> &'a FOValue {
    match v {
        FOValue::Variant {
            label: l,
            payload: Some(p),
        } if l == label => p,
        other => panic!("expected `{label} with payload, got {other:?}"),
    }
}

/// A worker whose completion permit is dropped unfinished publishes a panic,
/// not `running` — else `poll` reads `running` forever and `race` spins.
#[test]
fn a_dropped_settler_settles_as_panicked() {
    let handle = handle_with_panicked_worker(b"", b"");
    match handle.snapshot(|completed| completed.end.clone()).state {
        Sample::Ready(End::Panic(text)) => {
            assert!(text.contains("without reporting"), "{text}");
        }
        other => panic!("expected a ready panic, got {other:?}"),
    }
}

#[test]
fn a_withheld_handle_is_refused_by_each_concurrency_observer() {
    let mut shell = crate::test_helper::core_shell();
    let mooring = Mooring::adrift();
    let args = [ValClos::withheld("parent worker")];
    let list_args = [ValClos::list(args.to_vec())];
    for (verb, result) in [
        ("await", builtin_await(&args, &mut shell)),
        ("cancel", builtin_cancel(&args)),
        ("poll", builtin_poll(&args, &shell)),
        ("is-done", builtin_is_done(&args)),
        ("first-settled", builtin_first_settled(&list_args, &shell)),
        ("race", builtin_race(&list_args, &mooring, &mut shell)),
    ] {
        let Break::Error(error) = result.expect_err(verb) else {
            panic!("{verb} must refuse a withheld handle, not escape");
        };
        assert_eq!(
            error.reason,
            Reason::Evaluation(Box::new(crate::fact::EvalFailure::WithheldHandle(
                "parent worker".into()
            ))),
            "{verb}"
        );
        assert!(error.describe().contains("parent worker"), "{verb}");
    }
}

/// `poll` re-raises a panicked worker, as `await` does: a defect is not the
/// observer's to survive.
#[test]
fn a_polled_panic_is_reraised() {
    let shell = crate::test_helper::core_shell();
    let handle = handle_with_panicked_worker(b"out", b"err");
    let args = [ValClos::handle(handle)];
    let raised =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| builtin_poll(&args, &shell)));
    assert!(raised.is_err(), "poll must re-raise a worker's panic");
}

/// `await` re-raises a panicked worker.
#[test]
fn an_awaited_panic_is_reraised() {
    let mut shell = crate::test_helper::core_shell();
    let handle = handle_with_panicked_worker(b"", b"");
    let raised = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        await_handle(&handle, "await", &mut shell)
    }));
    assert!(raised.is_err(), "await must re-raise a worker's panic");
}

/// `race` re-raises a panicked winner.
#[test]
fn a_raced_panic_is_reraised() {
    let mut shell = crate::test_helper::core_shell();
    let handle = handle_with_panicked_worker(b"", b"");
    let args = [ValClos::list(vec![ValClos::handle(handle)])];
    let raised = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        builtin_race(&args, &Mooring::adrift(), &mut shell)
    }));
    assert!(raised.is_err(), "race must re-raise a worker's panic");
}

/// `cancel` claims the handle: `poll` observes `` `stopping `` while the worker
/// is still running and `` `consumed `` once it ends (each with `[elapsed]`),
/// while `await` fails because the result was already claimed.
#[test]
fn a_cancelled_handle_is_claimed() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let (mut gate, gate_rx) = GateGuard::new();
    let handle = spawn_child(&m, &mut shell, spawned("<test>"), move |_, _| {
        let _ = gate_rx.recv();
        Ok(ValClos::int(7))
    })
    .unwrap();
    let args = [ValClos::handle(handle.clone())];
    builtin_cancel(&args).unwrap();
    assert_eq!(handle.sample(), Sample::Stopping);

    let stopping = builtin_poll(&args, &shell).expect("poll on a stopping handle is total");
    let stopping_payload = expect_variant(&stopping, "stopping");
    let stopping_map = expect_map(stopping_payload);
    assert_eq!(stopping_map.len(), 1);
    assert!(matches!(
        stopping_map.get("elapsed").map(VClosRef::view),
        Some(View::Float(secs)) if secs.get() >= 0.0
    ));
    expect_claimed(
        await_handle(&handle, "await", &mut shell).expect_err("cancel claimed the handle"),
        "await",
    );

    gate.release();
    wait_ended(&handle);
    assert_eq!(handle.sample(), Sample::Consumed);

    let consumed = builtin_poll(&args, &shell).expect("poll on a consumed handle is total");
    let consumed_payload = expect_variant(&consumed, "consumed");
    let consumed_map = expect_map(consumed_payload);
    assert_eq!(consumed_map.len(), 1);
    assert!(matches!(
        consumed_map.get("elapsed").map(VClosRef::view),
        Some(View::Float(secs)) if secs.get() >= 0.0
    ));
    expect_claimed(
        await_handle(&handle, "await", &mut shell).expect_err("cancel claimed the handle"),
        "await",
    );
}

/// A worker polling its own scope, reporting the
/// status it saw once `cancel_via` fires.  `ready` confirms it is alive
/// first, so a test pins propagation, not a worker that never ran.
fn spawn_polling_worker(shell: &Shell, cancel_via: impl FnOnce(&ScopeNode)) -> (u8, ScopeNode) {
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let node = shell.session.root.child();
    let worker_mooring = Mooring::for_thread(&Mooring::adrift(), node.clone(), None);
    let _join = shell
        .spawn_worker(
            worker_mooring,
            crate::io::Streams::both(|| crate::io::new_buffer().0),
            move |_, child| {
                ready_tx.send(()).unwrap();
                loop {
                    if let Err(b) = child.poll() {
                        done_tx.send(b.code()).unwrap();
                        return;
                    }
                    std::thread::yield_now();
                }
            },
        )
        .expect("spawn_worker");
    ready_rx.recv().unwrap();
    cancel_via(&node);
    (done_rx.recv().unwrap(), node)
}

/// Cancelling a worker's own scope stops it and leaves a sibling from the
/// same shell alone — read off scopes no other test can reach, so no stray
/// cancellation can satisfy it.
#[test]
fn worker_scope_cancel_stops_the_worker() {
    let shell = crate::test_helper::core_shell();
    let sibling = shell.session.root.child();
    let sibling_mooring = Mooring::for_thread(&Mooring::adrift(), sibling.clone(), None);
    let _idle_join = shell
        .spawn_worker(
            sibling_mooring,
            crate::io::Streams::both(|| crate::io::new_buffer().0),
            |_, _| (),
        )
        .expect("spawn_worker");
    let (observed, worker_scope) = spawn_polling_worker(&shell, |c| {
        c.cancel(crate::process::CancelCause::Cancelled);
    });
    assert!(
        worker_scope.is_cancelled(),
        "the worker's own scope must observe its cancel"
    );
    assert!(
        !sibling.is_cancelled(),
        "cancelling one worker's scope must not cancel a sibling"
    );
    assert_eq!(observed, 143);
}

/// A root [`Aborted`](crate::process::CancelCause::Aborted) reaches the
/// worker: its scope descends from the root, so its next poll sees the flag.
#[test]
fn root_cancel_reaches_the_worker() {
    let shell = crate::test_helper::core_shell();
    let root = shell.session.root.clone();
    let (observed, worker_scope) = spawn_polling_worker(&shell, move |_| {
        root.cancel(crate::process::RootCause::Aborted);
    });
    assert!(
        worker_scope.is_cancelled(),
        "an Aborted root must cancel the worker's scope"
    );
    assert_eq!(observed, 131);
}

/// A foreground cancel spares a worker: it parents under the
/// durable root, so a run timeout cannot reap work meant to outlive the run.
#[test]
fn foreground_cancel_spares_worker() {
    let shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let worker_scope = shell.session.root.child();
    let worker_mooring = Mooring::for_thread(&m, worker_scope.clone(), None);
    let _join = shell
        .spawn_worker(
            worker_mooring,
            crate::io::Streams::both(|| crate::io::new_buffer().0),
            |_, _| (),
        )
        .expect("spawn_worker");
    m.home.cancel(crate::process::CancelCause::Interrupted);
    assert!(
        !worker_scope.is_cancelled(),
        "a foreground cancel must not reach a worker"
    );
}

/// A blocked `await` unwinds on a foreground cancel instead of sleeping on a
/// bare `recv`, yet the root-parented worker it awaited stays awaitable.
#[test]
fn await_unwinds_on_foreground_cancel_sparing_the_worker() {
    let mut shell = crate::test_helper::core_shell();

    // A still-running worker, root-parented as a real `spawn`'s is: its
    // permit stays alive, unfinished.
    let worker_scope = shell.session.root.child();
    let (handle, _permit) = HandleInner::new(
        WorkerId::mint(),
        "<test>",
        worker_scope.clone(),
        Streams::default(),
    );

    // Cancel the foreground (run deadline / interrupt), not the root.
    let m = Mooring::adrift();
    shell.scope = Scope::clone(&m.home);
    m.home.cancel(crate::process::CancelCause::Interrupted);

    let err = await_handle(&handle, "await", &mut shell)
        .expect_err("await must unwind on a foreground cancel, not block");
    assert!(matches!(err, Break::Escape(Escape::Stopped(_))));
    assert!(
        !worker_scope.is_cancelled(),
        "the foreground cancel must unblock await without reaping the root-parented worker"
    );
}

#[test]
fn first_ready_reraises_mid_wait_cancel_without_claiming_the_worker() {
    let mut shell = crate::test_helper::core_shell();
    let worker_scope = shell.session.root.child();
    // Retain the unfinished permit so the handle stays running.
    let (handle, _permit) = HandleInner::new(
        WorkerId::mint(),
        "<test>",
        worker_scope.clone(),
        Streams::default(),
    );
    let m = Mooring::adrift();
    shell.scope = Scope::clone(&m.home);
    let samples = Cell::new(0);
    let err = first_ready(
        std::slice::from_ref(&handle),
        |handle| {
            assert_eq!(
                samples.replace(samples.get() + 1),
                0,
                "poll must stop the next sweep"
            );
            let snapshot = handle.sample();
            assert_eq!(snapshot, Sample::Running(()));
            m.home.cancel(CancelCause::Interrupted);
            snapshot
        },
        &shell,
    )
    .expect_err("the next poll must re-raise the foreground stop");
    assert_eq!(samples.get(), 1);
    let Break::Escape(Escape::Stopped(stop)) = err else {
        panic!("the wait must re-raise the foreground stop, got {err:?}");
    };
    assert_eq!(stop.cause, CancelCause::Interrupted);
    assert_eq!(stop.owner, Some(m.home.id()));
    assert_eq!(handle.sample(), Sample::Running(()));
    assert!(!handle.sample().is_claimed());
    assert!(!worker_scope.is_cancelled());
    handle.claim_and_stop();
    assert!(handle.sample().is_claimed());
    assert_eq!(worker_scope.cause(), Some(CancelCause::Cancelled));
}

/// A body that stays `Running` until cancelled, polling its shell so
/// a reap genuinely unwinds the thread rather than flag a scope nobody reads.
fn check_loop(_mooring: &Mooring, child: &mut Shell) -> Settled<ValClos> {
    loop {
        child.poll()?;
        std::thread::yield_now();
    }
}

/// Block until `handle`'s worker has published a `Ready` completion.
fn wait_settled(handle: &HandleInner) {
    for _ in 0..500 {
        if handle.sample() == Sample::Ready(()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("worker never settled to Ready: {:?}", handle.sample());
}

/// Block until `handle`'s worker has ended (`Ready` or `Consumed`).
fn wait_ended(handle: &HandleInner) {
    for _ in 0..500 {
        if handle.sample().has_ended() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("worker never ended: {:?}", handle.sample());
}

struct EchoDesk;
impl crate::shell::runtime::EnquiryDesk for EchoDesk {
    fn enquire(
        &self,
        req: crate::data::FOValue,
        _scope: &crate::process::Scope,
    ) -> Settled<crate::data::FOValue> {
        Ok(req)
    }
}

/// Containment: a worker's own `enquire` answers the absence
/// error rather than reach the run's desk.
#[test]
fn spawned_worker_never_receives_the_enquiry_desk() {
    let mut shell = crate::test_helper::core_shell();
    let mut m = Mooring::adrift();
    m.desk = Some(Arc::new(EchoDesk) as crate::shell::runtime::Desk);
    let (tx, rx) = mpsc::channel::<Settled<crate::data::FOValue>>();
    let handle = spawn_child(&m, &mut shell, spawned("<test>"), move |mooring, child| {
        let outcome = child.enquire(mooring, crate::data::FOValue::Unit);
        let _ = tx.send(outcome);
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");
    wait_settled(&handle);
    let outcome = rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("worker must send its enquire outcome before settling");
    match outcome {
        Err(Break::Error(e)) => assert_eq!(e.reason, Reason::State(Box::new(StateFailure::NoDesk))),
        Err(other) => panic!("expected the absence error, got {other:?}"),
        Ok(_) => panic!("a worker must never reach the spawning run's desk"),
    }
}

/// `cancel` fires a worker's scope, transitions it through `stopping` to
/// `consumed` once it ends, removes its entry, and leaves no reap notice: an
/// explicit cancel is not policy.
#[test]
fn cancel_through_the_handle_ends_a_titled_worker() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handle =
        spawn_child(&m, &mut shell, spawned("<serve>"), check_loop).expect("spawn must succeed");

    builtin_cancel(&[ValClos::handle(handle.clone())])
        .expect("cancel must succeed on a running worker");

    assert!(
        handle.home.is_cancelled(),
        "cancel fires the worker's scope"
    );
    assert_eq!(
        handle.home.cause(),
        Some(crate::process::CancelCause::Cancelled)
    );
    wait_ended(&handle);
    assert_eq!(handle.sample(), Sample::Consumed);
    assert_eq!(
        shell.session.workers.count(),
        0,
        "once ended, a cancelled worker is consumed and pruned"
    );
    assert!(
        shell.take_worker_reap_notices().is_empty(),
        "an explicit cancel is not a reap: no notice"
    );
}

// ── `workers` listing ────────────────────────────────────────────────

/// `workers` lists running, stopping, and ready workers in id order as data,
/// and omits a cancelled worker once its execution ends (`consumed`).
#[test]
fn workers_lists_each_entry_as_data() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let (mut gate, gate_rx) = GateGuard::new();
    let gated = spawn_child(&m, &mut shell, spawned("gated"), move |_, _| {
        let _ = gate_rx.recv();
        Ok(ValClos::UNIT)
    })
    .unwrap();
    let answer = spawn_child(&m, &mut shell, spawned("answer"), |_, _| {
        Ok(ValClos::int(42))
    })
    .unwrap();
    wait_settled(&answer);

    let list_states = |shell: &Shell| -> Vec<(ValClos, String)> {
        let workers = builtin_workers(shell);
        let View::List(rows) = workers.view() else {
            panic!("workers is a list");
        };
        rows.iter()
            .map(|row| {
                let View::Map(r) = row.view() else {
                    panic!("a row is a record, got {row:?}");
                };
                let state = r.get("state").expect("a state");
                let View::Variant { label, .. } = state.view() else {
                    panic!("a state is a variant");
                };
                (
                    r.get("title").expect("a title").into_owned(),
                    label.to_string(),
                )
            })
            .collect()
    };

    assert_eq!(
        list_states(&shell),
        [
            (ValClos::string("gated"), "running".to_string()),
            (ValClos::string("answer"), "ready".to_string()),
        ]
    );

    builtin_cancel(&[ValClos::handle(gated.clone())]).unwrap();
    assert_eq!(gated.sample(), Sample::Stopping);
    assert_eq!(
        list_states(&shell),
        [
            (ValClos::string("gated"), "stopping".to_string()),
            (ValClos::string("answer"), "ready".to_string()),
        ]
    );

    gate.release();
    wait_ended(&gated);
    assert_eq!(gated.sample(), Sample::Consumed);
    assert_eq!(
        list_states(&shell),
        [(ValClos::string("answer"), "ready".to_string())]
    );
}

/// Run `src` as one capturing top-level run on a shell the caller dressed,
/// under `worker_cap`, with the bytes it wrote to stdout. Panics on a static
/// failure — every source here is expected to compile.
fn run_captured(
    shell: &mut Shell,
    src: &str,
    worker_cap: Option<usize>,
) -> (Settled<ValClos>, Vec<u8>) {
    run_framed(
        shell,
        crate::protocol::Run {
            worker_cap,
            ..crate::protocol::Run::captured(src, crate::source::SourceOrigin::named("<test>"))
        }
        .into(),
    )
}

/// [`run_captured`] under a frame, and with loans, the caller dressed.
fn run_framed(
    shell: &mut Shell,
    request: crate::shell::run::RunRequest,
) -> (Settled<ValClos>, Vec<u8>) {
    use crate::shell::run::RunReport;
    let src = format!("{:?}", request.run.program);
    match shell.run(request) {
        RunReport::Ran {
            ending, captured, ..
        } => (
            ending.into_settled(),
            captured.map_or_default(|c| c.stdout.bytes),
        ),
        RunReport::Checked { .. } => panic!("source fixture must run, not only check: {src}"),
        RunReport::Static { diagnostics, .. } => panic!(
            "well-formed source must run, not fail statically: {src}\n{}",
            diagnostics
                .render(&crate::shell::runtime::ExitHints::default())
                .0
        ),
    }
}

/// The observations an `audit { }` report collected.
fn trail_of(report: &ValClos) -> ValClos {
    field(report, "trail")
        .expect("a report carries its trail")
        .into_owned()
}

/// The `` `worker `` facts of a trail — a birth is read by its tag.
fn births(trail: &ValClos) -> Vec<ValClos> {
    trail
        .as_list("trail")
        .expect("a trail is a List")
        .iter()
        .filter_map(|o| {
            let View::Map(o) = o.view() else { return None };
            let View::Variant { label, payload } = o.get("what")?.view() else {
                return None;
            };
            (label.as_ref() == "worker" && matches!(payload.view(), View::Map(_)))
                .then(|| payload.into_owned())
        })
        .collect()
}

/// The one `` `worker `` fact of an `audit { }` report's trail, panicking
/// if there is not exactly one.
fn only_birth(trail: &ValClos) -> ValClos {
    match births(trail).as_mut_slice() {
        [birth] => std::mem::replace(birth, ValClos::UNIT),
        other => panic!("expected exactly one worker birth, got {other:?}"),
    }
}

/// `audit { spawn … }` records the birth in its trail as a `` `worker ``
/// fact carrying the spawn's own `title` and the minted `id` — so a later
/// reader can join the trail against the registry.
#[test]
fn audit_over_spawn_carries_the_birth_id_and_all() {
    let mut shell = crate::test_helper::core_shell();
    let report = run_captured(&mut shell, "audit { !{spawn { return 1 }} }", None)
        .0
        .expect("audit over a plain spawn must succeed");
    let birth = only_birth(&trail_of(&report));
    assert_eq!(
        field(&birth, "title").map(VClosRef::into_owned),
        Some(ValClos::string("block at <test>, line 1"))
    );
    assert!(
        matches!(field(&birth, "id").map(VClosRef::view), Some(View::Int(_))),
        "the birth carries the minted worker id: {birth:?}"
    );
}

/// A spawn refused at the cap observes no birth: no phantom worker
/// reaches an orphan join, though the refused dispatch itself still
/// records its own (failing) command entry.
#[test]
fn cap_refused_spawn_observes_no_birth() {
    let mut shell = crate::test_helper::core_shell();
    let report = run_captured(&mut shell, "audit { !{spawn { return 1 }} }", Some(0))
        .0
        .expect("audit swallows the refusal as data, not an error");
    let outcome = field(&report, "outcome").expect("a report carries its outcome");
    let error = expect_map(expect_variant(outcome, "err"));
    let reason = Reason::State(Box::new(StateFailure::WorkerCap(WorkerCap {
        limit: 0usize.into(),
    })));
    assert_eq!(
        error.get("message").map(VClosRef::into_owned),
        Some(ValClos::string(reason.describe().into_owned())),
        "the refused spawn's reason"
    );
    assert_eq!(
        error.get("frame").map(VClosRef::into_owned),
        Some(ValClos::string("spawn"))
    );
    let trail = trail_of(&report);
    assert!(
        births(&trail).is_empty(),
        "a spawn refused at the cap must observe no birth: {trail:?}"
    );
}

/// A worker's `explain` answers for its creator's session, as `!{ … }` does.
#[test]
fn a_worker_explains_against_its_creators_session() {
    let mut shell = crate::test_helper::core_shell();
    shell.set_var(
        "sess_name".into(),
        ValClos::int(1),
        crate::ty::Binders::close(|_| crate::ty::Ty::int()),
    );
    let (direct, printed) = run_captured(&mut shell, "!{ explain sess_name }", None);
    direct.expect("explain must run");
    assert!(String::from_utf8_lossy(&printed).contains("sess_name · session"));
    let (awaited, replayed) = run_captured(
        &mut shell,
        "let h = !{spawn { explain sess_name }}\nawait $h",
        None,
    );
    awaited.expect("the worker must run explain");
    assert_eq!(replayed, printed);
}

/// A worker's linked module uses its own definitions, not its creator's.
#[test]
fn a_worker_uses_a_closed_module() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let module = dir.path().join("m.ral");
    std::fs::write(&module, "let sess_cfg = 7\nlet v = $sess_cfg\n").expect("write the module");
    let mut shell = crate::test_helper::core_shell();
    let src = format!(
        "let sess_cfg = 99\nlet h = !{{spawn {{ use '{}' }}}}\nawait $h",
        module.display()
    );
    let awaited = run_captured(&mut shell, &src, None)
        .0
        .expect("the worker must load the module");
    assert_eq!(
        field(&awaited, "v").map(VClosRef::into_owned),
        Some(ValClos::int(7))
    );
}

/// A free session reference in a worker's module refuses the entire run statically.
#[test]
fn a_workers_module_cannot_read_its_creators_session() {
    use crate::shell::run::RunReport;

    let dir = tempfile::tempdir().expect("a temp dir");
    let module = dir.path().join("m.ral");
    std::fs::write(&module, "let v = $sess_cfg\n").expect("write the module");
    let mut shell = crate::test_helper::core_shell();
    let src = format!(
        "let sess_cfg = 7\nlet h = !{{spawn {{ use '{}' }}}}\nawait $h",
        module.display()
    );
    let RunReport::Static { diagnostics, .. } = shell.run(crate::protocol::Run::captured(
        src,
        crate::source::SourceOrigin::named("<test>"),
    )) else {
        panic!("a module's free session reference must be refused before evaluation");
    };
    let rendered = diagnostics.render(shell.exit_hints()).0;
    assert!(
        rendered.contains("undefined variable: $sess_cfg"),
        "unexpected diagnostic: {rendered}"
    );
    assert_eq!(shell.session.workers.count(), 0, "no worker may start");
    assert!(shell.scope_lookup("sess_cfg").is_none(), "no evaluation");
}

// ── `await` is the block run here ────────────────────────────────────

/// `await` writes what the worker wrote to the awaiter's own streams, then
/// returns its value.
#[test]
fn await_replays_the_workers_bytes_then_returns_its_value() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, stdout) = run_captured(
        &mut shell,
        "let h = spawn { echo out; warn err; return 4 }\n\
         let v = await $h\necho $v",
        None,
    );
    ended.expect("the block returned");
    assert_eq!(String::from_utf8_lossy(&stdout), "out\n4\n");
}

/// A handle's result is claimed once: a second `await` replays nothing and
/// fails, as an ordinary error.
#[test]
fn a_second_await_finds_the_result_claimed() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, stdout) = run_captured(
        &mut shell,
        "let h = spawn { echo out; return 4 }\n\
         let v = await $h\necho $v\n\
         try { let _ = await $h } { |e| echo $e[message] }",
        None,
    );
    ended.expect("the second await's failure is caught");
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "out\n4\nawait: worker was already claimed\n"
    );
}

/// A ready `poll` claims nothing: the handle stays awaitable, and the one
/// `await` replays its bytes once.
#[test]
fn a_settled_poll_leaves_the_handle_to_await() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, stdout) = run_captured(
        &mut shell,
        &format!(
            "let h = spawn {{ echo out; return 4 }}\n\
         let settle = {{ |h| case !{{poll $h}} [\n\
             `ready: {{ |s| return $s[outcome] }},\n\
             `running: {{ |_| {SLEEP} 0.01; settle $h }},\n\
             `stopping: {{ |_| fail \"unexpected stopping\" }},\n\
             `consumed: {{ |_| fail \"unexpected consumed\" }}\n\
         ] }}\n\
         let first = settle $h\n\
         let again = settle $h\n\
         await $h"
        ),
        None,
    );
    assert_eq!(
        ended.expect("the polled handle is awaited"),
        ValClos::int(4)
    );
    assert_eq!(String::from_utf8_lossy(&stdout), "out\n");
}

/// `cancel` after `await` is nothing: the result is claimed, so there is no
/// worker left for it to stop.
#[test]
fn cancel_after_await_is_nothing() {
    let mut shell = crate::test_helper::core_shell();
    let handle = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<answer>"),
        |_, _| Ok(ValClos::int(42)),
    )
    .unwrap();
    assert_eq!(
        await_handle(&handle, "await", &mut shell).expect("awaited"),
        ValClos::int(42)
    );
    let cancelled = builtin_cancel(&[ValClos::handle(handle.clone())])
        .expect("cancel of a claimed handle succeeds");
    assert_eq!(cancelled, ValClos::UNIT);
    assert!(
        !handle.home.is_cancelled(),
        "a claimed handle's worker is not stopped"
    );
}

/// A failed block's bytes are replayed before its failure is raised, as
/// they would have been written before it ran here.
#[test]
fn await_raises_a_failed_block_after_replaying() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, stdout) = run_captured(
        &mut shell,
        "let h = spawn { echo partial; fail 'boom' }\nawait $h",
        None,
    );
    assert_eq!(status(ended.expect_err("the block failed")), 1);
    assert_eq!(String::from_utf8_lossy(&stdout), "partial\n");
}

/// A stream its buffer cut replays as the prefix kept; `await` then says on
/// stderr, in ral's voice, how much was written and how much kept.
#[test]
fn await_replays_a_cut_stream_then_notes_the_cut() {
    let mut shell = crate::test_helper::core_shell();
    let buffers = Streams {
        stdout: Arc::new(CapturedBytes::new(4)),
        stderr: ByteBuffer::default(),
    };
    buffers.stdout.append(b"abcdefgh");
    buffers.stderr.append(b"err\n");
    let (handle, permit) = HandleInner::new(
        WorkerId::mint(),
        "<chatty>",
        DurableRoot::default().child(),
        buffers,
    );
    permit.finish(End::Ok(ValClos::UNIT));
    let (out_sink, out) = new_buffer();
    let (err_sink, err) = new_buffer();
    shell.io.stdout = out_sink;
    shell.io.stderr = err_sink;
    await_handle(&handle, "await", &mut shell).expect("awaited");
    assert_eq!(out.take().bytes, b"abcd");
    let err = String::from_utf8(err.take().bytes).unwrap();
    let (replayed, note) = err.split_at(4);
    assert_eq!(replayed, "err\n");
    assert!(
        note.starts_with(
            "note: worker '<chatty>' wrote 8 bytes to stdout; only the first 4 were kept."
        ),
        "{note}"
    );
    assert_eq!(
        note.matches("note:").count(),
        1,
        "a whole stderr earns no note: {note}"
    );
}

/// `poll` reports the seconds a block has run on every arm: so far while it
/// runs or stops, its whole run once it is ready or consumed.
#[test]
fn poll_reports_elapsed_on_both_arms() {
    let mut shell = crate::test_helper::core_shell();
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let gated = move |_: &Mooring, _: &mut Shell| {
        gate_rx.recv().unwrap();
        Ok(ValClos::UNIT)
    };
    let handle = spawn_child(&Mooring::adrift(), &mut shell, spawned("<gated>"), gated)
        .expect("spawn must succeed");
    let args = [ValClos::handle(handle.clone())];
    let elapsed = |polled: &ValClos, arm: &str| {
        let payload = expect_variant(polled, arm);
        match expect_map(payload).get("elapsed").map(VClosRef::view) {
            Some(View::Float(secs)) => secs.get(),
            _ => panic!("expected a Float `elapsed`, got {payload:?}"),
        }
    };

    let running = builtin_poll(&args, &shell).expect("poll is total");
    assert!(elapsed(&running, "running") >= 0.0);

    gate_tx.send(()).unwrap();
    wait_settled(&handle);
    let ready = builtin_poll(&args, &shell).expect("poll is total");
    let ran = handle.snapshot(|_| ()).elapsed.as_secs_f64();
    assert!(
        (elapsed(&ready, "ready") - ran).abs() < 0.05,
        "a ready poll reports the handle's run time, {ran}s"
    );

    await_handle(&handle, "await", &mut shell).expect("await ok");
    let consumed = builtin_poll(&args, &shell).expect("poll is total");
    assert!(
        (elapsed(&consumed, "consumed") - ran).abs() < 0.05,
        "a consumed poll reports the handle's frozen run time, {ran}s"
    );
}

/// `race` skips a handle another caller claimed and races the rest.
#[test]
fn race_skips_a_claimed_handle() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let claimed = spawn_child(&m, &mut shell, spawned("<claimed>"), |_, _| {
        Ok(ValClos::int(1))
    })
    .unwrap();
    await_handle(&claimed, "await", &mut shell).expect("awaited");
    let live = spawn_child(&m, &mut shell, spawned("<live>"), |_, _| {
        Ok(ValClos::int(2))
    })
    .unwrap();
    let args = [ValClos::list(vec![
        ValClos::handle(claimed),
        ValClos::handle(live),
    ])];
    assert_eq!(
        builtin_race(&args, &m, &mut shell).expect("the live handle wins"),
        ValClos::int(2)
    );
}

/// `race` over handles every one of which is claimed fails, stopping nothing.
#[test]
fn race_fails_when_every_handle_is_claimed() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let awaited = spawn_child(&m, &mut shell, spawned("<awaited>"), |_, _| {
        Ok(ValClos::int(1))
    })
    .unwrap();
    await_handle(&awaited, "await", &mut shell).expect("awaited");
    let cancelled = spawn_child(&m, &mut shell, spawned("<cancelled>"), check_loop).unwrap();
    builtin_cancel(&[ValClos::handle(cancelled.clone())]).unwrap();
    let args = [ValClos::list(vec![
        ValClos::handle(awaited),
        ValClos::handle(cancelled),
    ])];
    expect_claimed(
        builtin_race(&args, &m, &mut shell).expect_err("every handle is claimed"),
        "race",
    );
}

/// A handle claimed mid-wait is skipped; once the last pending one is
/// claimed too, `race` fails rather than wait on nothing.
#[test]
fn race_fails_when_every_handle_is_claimed_mid_wait() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let a = spawn_child(&m, &mut shell, spawned("<a>"), check_loop).unwrap();
    let b = spawn_child(&m, &mut shell, spawned("<b>"), check_loop).unwrap();
    let (outsider_a, outsider_b) = (a.clone(), b.clone());
    let outsider = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        outsider_a.claim_and_stop();
        std::thread::sleep(std::time::Duration::from_millis(50));
        outsider_b.claim_and_stop();
    });
    let args = [ValClos::list(vec![ValClos::handle(a), ValClos::handle(b)])];
    expect_claimed(
        builtin_race(&args, &m, &mut shell).expect_err("both were claimed mid-wait"),
        "race",
    );
    outsider.join().unwrap();
}

#[test]
fn race_refuses_an_empty_list() {
    let mut shell = crate::test_helper::core_shell();
    match builtin_race(&[ValClos::list(vec![])], &Mooring::adrift(), &mut shell) {
        Err(Break::Error(e)) => assert_eq!(
            e.reason,
            Reason::State(Box::new(StateFailure::EmptyWait(OperationState {
                operation: "race".into()
            }))),
        ),
        other => panic!("an empty race must be refused, got {other:?}"),
    }
}

// ── first-settled ────────────────────────────────────────────────────

/// `first-settled` names the released one of two gated workers and claims
/// nothing: both stay awaitable.
#[test]
fn first_settled_names_the_first_to_settle() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let gated = |shell: &mut Shell, title: &str, v: i64| {
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let handle = spawn_child(&m, shell, spawned(title), move |_, _| {
            gate_rx.recv().unwrap();
            Ok(ValClos::int(v))
        })
        .unwrap();
        (handle, gate_tx)
    };
    let (a, open_a) = gated(&mut shell, "<a>", 1);
    let (b, open_b) = gated(&mut shell, "<b>", 2);
    open_b.send(()).unwrap();
    let args = [ValClos::list(vec![
        ValClos::handle(a.clone()),
        ValClos::handle(b.clone()),
    ])];
    assert_eq!(
        builtin_first_settled(&args, &shell).expect("b settles"),
        ValClos::int(1)
    );
    open_a.send(()).unwrap();
    assert_eq!(
        await_handle(&a, "await", &mut shell).unwrap(),
        ValClos::int(1)
    );
    assert_eq!(
        await_handle(&b, "await", &mut shell).unwrap(),
        ValClos::int(2)
    );
}

/// A handle another caller claimed is skipped.
#[test]
fn first_settled_skips_a_claimed_handle() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let claimed = spawn_child(&m, &mut shell, spawned("<claimed>"), |_, _| {
        Ok(ValClos::int(1))
    })
    .unwrap();
    await_handle(&claimed, "await", &mut shell).expect("awaited");
    let live = spawn_child(&m, &mut shell, spawned("<live>"), |_, _| {
        Ok(ValClos::int(2))
    })
    .unwrap();
    let args = [ValClos::list(vec![
        ValClos::handle(claimed),
        ValClos::handle(live),
    ])];
    assert_eq!(
        builtin_first_settled(&args, &shell).expect("the live handle settles"),
        ValClos::int(1)
    );
}

#[test]
fn first_settled_fails_when_every_handle_is_claimed() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let awaited = spawn_child(&m, &mut shell, spawned("<awaited>"), |_, _| {
        Ok(ValClos::int(1))
    })
    .unwrap();
    await_handle(&awaited, "await", &mut shell).expect("awaited");
    let cancelled = spawn_child(&m, &mut shell, spawned("<cancelled>"), check_loop).unwrap();
    builtin_cancel(&[ValClos::handle(cancelled.clone())]).unwrap();
    let args = [ValClos::list(vec![
        ValClos::handle(awaited),
        ValClos::handle(cancelled),
    ])];
    expect_claimed(
        builtin_first_settled(&args, &shell).expect_err("every handle is claimed"),
        "first-settled",
    );
}

/// A foreground cancel unwinds the wait, and the handles stay unclaimed.
#[test]
fn first_settled_is_cancel_aware() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let running = spawn_child(&m, &mut shell, spawned("<running>"), check_loop).unwrap();
    let foreground = Mooring::adrift();
    shell.scope = Scope::clone(&foreground.home);
    foreground.home.cancel(CancelCause::Interrupted);
    let args = [ValClos::list(vec![ValClos::handle(running.clone())])];
    let err =
        builtin_first_settled(&args, &shell).expect_err("a cancelled foreground cuts the wait");
    assert!(matches!(err, Break::Escape(Escape::Stopped(_))));
    assert!(
        !running.sample().is_claimed(),
        "first-settled claims nothing"
    );
    running.claim_and_stop();
}

#[test]
fn first_settled_refuses_an_empty_list() {
    let shell = crate::test_helper::core_shell();
    match builtin_first_settled(&[ValClos::list(vec![])], &shell) {
        Err(Break::Error(e)) => assert_eq!(
            e.reason,
            Reason::State(Box::new(StateFailure::EmptyWait(OperationState {
                operation: "first-settled".into()
            }))),
        ),
        other => panic!("an empty first-settled must be refused, got {other:?}"),
    }
}

// ── `detach` ─────────────────────────────────────────────────────────

#[cfg(unix)]
fn detach_test_shell() -> Shell {
    crate::HostSurface {
        statics: vec![crate::shell::builtins::DETACH_BUILTIN],
        ..crate::HostSurface::default()
    }
    .shell(
        crate::io::terminal::TerminalState::default(),
        crate::test_helper::process_cwd(),
    )
    .expect("a test host resolves its baseline")
}

#[cfg(unix)]
#[test]
fn a_detach_missing_its_arguments_is_refused_statically() {
    let mut shell = detach_test_shell();
    for src in [r#"detach "a server""#, r#"detach "a server" /bin/echo"#] {
        let report = shell.run(crate::protocol::Run::captured(
            src,
            crate::source::SourceOrigin::named("<test>"),
        ));
        assert!(
            matches!(report, crate::shell::run::RunReport::Static { .. }),
            "{src} must be refused before evaluation"
        );
    }
}

#[cfg(unix)]
#[test]
fn an_empty_program_is_refused_before_lookup() {
    let mut shell = detach_test_shell();
    let Break::Error(error) = run_captured(&mut shell, r#"detach "x" "" []"#, None)
        .0
        .expect_err("an empty program must be refused")
    else {
        panic!("an invalid program must report an error");
    };
    let Reason::Invalid(failure) = &error.reason else {
        panic!("an empty program must not reach lookup: {error:?}");
    };
    assert_eq!(failure.operation, "detach");
    assert_eq!(failure.cause, InvalidCause::Empty);
}

/// A description is legible or refused, before any birth.
#[cfg(unix)]
#[test]
fn detach_rejects_an_illegible_description() {
    let mut shell = detach_test_shell();
    let empty = run_captured(&mut shell, r#"detach "   " /bin/echo ['hi']"#, None)
        .0
        .expect_err("an empty description must be refused");
    assert_eq!(status(empty), 1);
    let multiline = run_captured(&mut shell, "detach \"one\ntwo\" /bin/echo ['hi']", None)
        .0
        .expect_err("a multiline description must be refused");
    assert_eq!(status(multiline), 1);
}

/// The command is always a program: handlers and base frames are skipped.
#[cfg(unix)]
#[test]
fn detach_starts_the_program_past_handlers_and_base_frames() {
    let mut shell = detach_test_shell();
    for src in [
        r#"within [handlers: [:, true: { |args| echo ...$args }]] { detach "x" 'true' [] }"#,
        r#"within [handler: { |n _a| echo $n }] { detach "x" 'true' [] }"#,
        r#"detach "x" echo ['hi']"#,
    ] {
        let born = run_captured(&mut shell, src, None)
            .0
            .unwrap_or_else(|e| panic!("{src}: {e:?}"));
        assert!(expect_map(&born).contains_key("pid"), "{src}");
    }
}

/// Vetting is reused wholesale, so an unresolvable head gives the usual 127.
#[cfg(unix)]
#[test]
fn detach_reports_an_unknown_command_as_127() {
    let mut shell = detach_test_shell();
    let err = run_captured(
        &mut shell,
        r#"detach "a server" definitely-not-a-real-tool-xyz []"#,
        None,
    )
    .0
    .expect_err("an unknown head must not be born");
    assert_eq!(status(err), 127);
}

/// The whole of what a birth hands back: the caller's description and the
/// kernel's pid.  Nothing else — three `/dev/null` streams, no file anywhere.
#[cfg(unix)]
#[test]
fn detach_returns_a_receipt_of_a_pid_and_a_desc() {
    let mut shell = detach_test_shell();
    let born = run_captured(
        &mut shell,
        r#"detach "the greeter" /bin/echo ['hello']"#,
        None,
    )
    .0
    .expect("the birth must succeed");
    let fields = expect_map(&born);
    assert_eq!(
        fields.len(),
        2,
        "the receipt is a pid and a desc, and nothing else: {born:?}"
    );
    assert_eq!(
        fields.get("desc").map(VClosRef::into_owned),
        Some(ValClos::string("the greeter"))
    );
    assert!(matches!(fields.get("pid").map(VClosRef::view), Some(View::Int(p)) if p > 0));
}

#[test]
fn a_timed_out_workers_done_poll_and_await_records_are_identical() {
    use crate::data::datum::Datum as _;
    use crate::shell::runtime::Done;
    use crate::typecheck::builtins::{pure, thunk};

    let mut runtime = crate::test_helper::core_runtime();
    runtime.install_captured_builtins(
        &vec![BuiltinEntry::new(
            "timeout-now".into(),
            |_| thunk(pure(crate::ty::Ty::unit())),
            "test-only deterministic worker timeout",
            BuiltinBody::Static(|_, mooring, shell| {
                mooring.home.cancel(CancelCause::TimedOut);
                shell.poll()?;
                Ok(ValClos::UNIT)
            }),
        )]
        .into(),
    );
    let mut shell = Shell::root(runtime.into(), crate::test_helper::process_cwd());
    let batches = Arc::new(Mutex::new(Vec::new()));
    let request = crate::shell::run::RunRequest {
        deferred: Some(Arc::new(RecDeferred(batches.clone()))),
        ..crate::protocol::Run::captured(
            "let h = spawn {\n  timeout-now\n}\nreturn ()",
            crate::source::SourceOrigin::named("worker.ral"),
        )
        .into()
    };
    run_framed(&mut shell, request).0.expect("spawn");
    let batches = wait_for_batch(&batches);
    let done = crate::shell::runtime::DoneEvent::from_surface(batches[0].last().unwrap())
        .expect("done event");
    let Done::Err(done) = done.outcome else {
        panic!("worker timeout must be an error")
    };

    let (polled, _) = run_captured(&mut shell, "poll $h", None);
    let polled = polled.expect("poll");
    let ready = expect_variant(&polled, "ready");
    let outcome = expect_map(ready).get("outcome").unwrap();
    let polled = crate::fact::ErrorRecord::decode(
        &FOValue::try_from(expect_variant(outcome, "err")).expect("data"),
    )
    .expect("poll record");
    let (awaited, _) = run_captured(
        &mut shell,
        "try { let _ = await $h; fail 'expected worker timeout' } { |e| return $e }",
        None,
    );
    let awaited = crate::fact::ErrorRecord::decode(
        &FOValue::try_from(&awaited.expect("caught await")).expect("data"),
    )
    .expect("await record");
    assert_eq!(done, polled);
    assert_eq!(done, awaited);
    assert_eq!(done.message, crate::fact::Reason::TimedOut.describe());
    assert_eq!(done.status.get(), 124);
    assert_eq!(done.frame, "timeout-now");
    assert_eq!(done.site.script.as_ref(), "worker.ral");
    assert_eq!((done.site.line, done.site.col), (2, 3));
}

#[test]
fn an_unlocated_worker_error_is_completed_before_any_observer_sees_it() {
    let mut shell = crate::test_helper::core_shell();
    let (_, base) = shell.register_root(&crate::source::SourceOrigin::named("spawn.ral"), "spawn");
    let _spawned_at = shell.local.audit.enter_site(base.clone());
    let handle = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("unlocated"),
        |_, _| Err(Error::new(crate::fact::Reason::raised("unlocated worker refusal")).into()),
    )
    .expect("spawn");
    wait_settled(&handle);
    let Sample::Ready(settled) = handle.snapshot_io().state else {
        panic!("ready worker")
    };
    let End::Err(error) = settled.end else {
        panic!("worker error")
    };
    assert_eq!(error.prov, Some(base));
    let expected = error.fact(&shell);
    let (_, observer) =
        shell.register_root(&crate::source::SourceOrigin::named("observer.ral"), "poll");
    let _observed_at = shell.local.audit.enter_site(observer);
    let poll = builtin_poll(&[ValClos::handle(handle.clone())], &shell).expect("poll");
    let ready = expect_variant(&poll, "ready");
    let outcome = expect_map(ready).get("outcome").unwrap();
    assert_eq!(
        expect_variant(outcome, "err"),
        VClosRef::from(&ValClos::from_datum(expected.record()))
    );
    let Break::Error(awaited) = await_handle(&handle, "await", &mut shell).unwrap_err() else {
        panic!("worker error")
    };
    assert_eq!(awaited.fact(&shell), expected);
}

/// A deferred-sink double for the agent host: records what it is handed.
struct RecDeferred(Arc<Mutex<Vec<Vec<FOValue>>>>);

impl DeferredSink for RecDeferred {
    fn deliver(&self, batch: Vec<FOValue>) {
        self.0.lock().unwrap().push(batch);
    }
}

/// Spin until the deferred sink records a batch: a worker flushes on its own
/// thread, so completion is observed there, not on the result channel.
fn wait_for_batch(batches: &Arc<Mutex<Vec<Vec<FOValue>>>>) -> Vec<Vec<FOValue>> {
    for _ in 0..500 {
        {
            let got = batches.lock().unwrap();
            if !got.is_empty() {
                return got.clone();
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("worker never flushed its batch to the deferred sink");
}

/// The `outcome` label inside a batch's trailing `` `done ``.  Pins the shape
/// the exarch decoder matches: an `{id, title, elapsed-ms, outcome}` map over a
/// closed variant.
fn done_outcome_label(done: &FOValue) -> String {
    let done = fo_expect_variant(done, "done");
    match done.field("outcome").expect("outcome field") {
        FOValue::Variant { label, .. } => label.clone(),
        other => panic!("outcome must be a variant, got {other:?}"),
    }
}

/// With a deferred sink installed, a completed worker flushes its buffer plus
/// a trailing `` `done `` as one batch — a sink reached with no eliminator at
/// all — and each of the three outcomes stamps its own label.
#[test]
fn worker_flushes_done_to_deferred_sink() {
    fn run(
        work: impl FnOnce(&Mooring, &mut Shell) -> Settled<ValClos> + Send + 'static,
    ) -> Vec<FOValue> {
        let mut shell = crate::test_helper::core_shell();
        let batches = Arc::new(Mutex::new(Vec::new()));
        let mut m = Mooring::adrift();
        m.deferred = Some(Arc::new(RecDeferred(batches.clone())));
        // Hold the handle so the channel stays connected until the flush.
        let _handle = spawn_child(&m, &mut shell, spawned("<block>"), work).unwrap();
        let mut got = wait_for_batch(&batches);
        assert_eq!(got.len(), 1, "one batch per completed worker");
        let batch = got.pop().unwrap();
        let done = crate::shell::runtime::DoneEvent::from_surface(batch.last().unwrap()).unwrap();
        assert_eq!(done.id, shell.session.workers.snapshot()[0].handle.id);
        batch
    }

    let ok = run(|_, _child| Ok(ValClos::UNIT));
    assert_eq!(ok.len(), 1, "an empty body's batch is just the `done event");
    let done = &ok[0];
    assert_eq!(done_outcome_label(done), "ok");
    let fields = fo_expect_variant(done, "done");
    assert_eq!(
        fields.field("title").and_then(FOValue::as_str),
        Some("<block>")
    );

    let err = run(|_, _child| Err(Error::new(crate::fact::Reason::raised("boom")).into()));
    assert_eq!(done_outcome_label(&err[0]), "err");

    let panicked = run(|_, _child| panic!("worker exploded"));
    assert_eq!(done_outcome_label(&panicked[0]), "panic");
}

/// A watched worker's lines each leave as a `` `watch `` batch of one on
/// the deferred sink, stderr's under `label:err`, a partial last line
/// flushed at the end.
#[test]
fn watched_lines_surface_one_by_one() {
    let mut shell = crate::test_helper::core_shell();
    let batches = Arc::new(Mutex::new(Vec::new()));
    let mut m = Mooring::adrift();
    m.deferred = Some(Arc::new(RecDeferred(batches.clone())));
    let birth = Birth::Watch {
        label: "job".into(),
    };
    let handle = spawn_child(&m, &mut shell, birth, |_, child| {
        child.write_stdout(b"one\ntwo")?;
        child.write_stderr(b"bad\r\n")?;
        Ok(ValClos::UNIT)
    })
    .unwrap();
    await_handle(&handle, "await", &mut shell).expect("await ok");
    let lines: Vec<(String, String)> = batches
        .lock()
        .unwrap()
        .iter()
        .filter_map(|batch| match batch.as_slice() {
            [ev] => WatchEvent::from_surface(ev).map(|w| (w.label, w.line)),
            _ => None,
        })
        .collect();
    let pair = |l: &str, t: &str| (l.to_string(), t.to_string());
    assert_eq!(
        lines,
        [
            pair("job", "one"),
            pair("job:err", "bad"),
            pair("job", "two")
        ]
    );
}

/// A native pipeline stage owns a clone of the watched sink, including its
/// own pending tail; flushing only the worker's original sink loses that tail.
#[test]
fn watched_native_pipeline_flushes_unterminated_stage_output() {
    let mut shell = crate::HostSurface {
        statics: vec![crate::shell::builtins::WATCH_BUILTIN],
        ..crate::HostSurface::default()
    }
    .shell(
        crate::io::terminal::TerminalState::default(),
        crate::test_helper::process_cwd(),
    )
    .expect("a test host resolves its baseline");
    let batches = Arc::new(Mutex::new(Vec::new()));
    let request = crate::shell::run::RunRequest {
        deferred: Some(Arc::new(RecDeferred(batches.clone()))),
        ..crate::protocol::Run::captured(
            "let h = watch 'job' { to-string 'tail' | !{ let text = from-string; to-string $text } }; await $h",
            crate::source::SourceOrigin::named("watched-pipeline.ral"),
        )
        .into()
    };
    run_framed(&mut shell, request)
        .0
        .expect("watched native pipeline succeeds");

    let lines: Vec<_> = batches
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .filter_map(WatchEvent::from_surface)
        .map(|w| (w.label, w.line))
        .collect();
    assert_eq!(lines, [("job".to_string(), "tail".to_string())]);
}

/// The body's own events precede the trailing `` `done ``: the batch carries
/// the whole surface.  A panicking worker still settles through `Disconnected`.
#[test]
fn deferred_batch_carries_body_surface_before_done() {
    let mut shell = crate::test_helper::core_shell();
    let batches = Arc::new(Mutex::new(Vec::new()));
    let mut m = Mooring::adrift();
    m.deferred = Some(Arc::new(RecDeferred(batches.clone())));

    let handle = spawn_child(&m, &mut shell, spawned("<block>"), |mooring, _child| {
        if let Some(sink) = mooring.surface.as_ref() {
            sink.emit(&FOValue::Variant {
                label: "card".into(),
                payload: None,
            });
        }
        panic!("after surfacing");
    })
    .unwrap();

    let batch = wait_for_batch(&batches).pop().unwrap();
    assert_eq!(batch.len(), 2, "the body's card, then the `done event");
    assert_eq!(
        batch[0],
        FOValue::Variant {
            label: "card".into(),
            payload: None,
        },
        "the body's surface precedes the `done"
    );
    assert_eq!(done_outcome_label(&batch[1]), "panic");

    match handle.snapshot(|completed| completed.end.clone()).state {
        Sample::Ready(End::Panic(_)) => {}
        other => panic!("expected a panicked end, got {other:?}"),
    }
}

// ── worker registry (pure bookkeeping, no policy) ────────────────────

/// Every claimer removes the worker's entry once its execution ends, while
/// `poll`, on every non-consumed arm, leaves it.
#[test]
fn claimers_remove_the_entry_and_poll_never_does() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();

    // `await` removes.
    let h1 = spawn_child(&m, &mut shell, spawned("<a>"), |_, _c| Ok(ValClos::UNIT)).unwrap();
    await_handle(&h1, "await", &mut shell).expect("await ok");
    assert_eq!(shell.session.workers.count(), 0, "await removes its entry");

    // `cancel` removes once the worker has ended.
    let h2 = spawn_child(&m, &mut shell, spawned("<b>"), |_, _c| Ok(ValClos::UNIT)).unwrap();
    assert_eq!(shell.session.workers.count(), 1);
    builtin_cancel(&[ValClos::handle(h2.clone())]).expect("cancel ok");
    wait_ended(&h2);
    assert_eq!(shell.session.workers.count(), 0, "cancel removes its entry");

    // A ready `poll` leaves it; the `await` after it removes.
    let h3 = spawn_child(&m, &mut shell, spawned("<c>"), |_, _c| Ok(ValClos::UNIT)).unwrap();
    wait_settled(&h3);
    let polled = builtin_poll(&[ValClos::handle(h3.clone())], &shell).unwrap();
    expect_variant(&polled, "ready");
    assert_eq!(
        shell.session.workers.count(),
        1,
        "a ready poll leaves its entry"
    );
    await_handle(&h3, "await", &mut shell).expect("await ok");
    assert_eq!(
        shell.session.workers.count(),
        0,
        "the await after it removes"
    );

    // Block the worker on its own channel so the sample is deterministically
    // `` `running ``, with no timing guess.
    let (unblock_tx, unblock_rx) = mpsc::channel::<()>();
    let h4 = spawn_child(&m, &mut shell, spawned("<d>"), move |_, _c| {
        unblock_rx.recv().unwrap();
        Ok(ValClos::UNIT)
    })
    .unwrap();
    assert_eq!(shell.session.workers.count(), 1);
    let running = builtin_poll(&[ValClos::handle(h4.clone())], &shell).unwrap();
    assert!(
        matches!(running.view(), View::Variant { label, .. } if label.as_ref() == "running"),
        "the worker is blocked, so poll must observe it running: got {running:?}"
    );
    assert_eq!(
        shell.session.workers.count(),
        1,
        "a running poll must not touch the registry"
    );
    unblock_tx.send(()).unwrap();
    await_handle(&h4, "await", &mut shell).expect("await ok");
}

/// `race` removes the winner and every cancelled loser once drained: nothing
/// lingers in the registry once it returns.
#[test]
fn race_removes_winner_and_cancelled_losers() {
    let mut shell = crate::test_helper::core_shell();
    let mut m = Mooring::adrift();
    m.cleanup_grace = std::time::Duration::from_secs(5);
    let winner = spawn_child(&m, &mut shell, spawned("<winner>"), |_, _c| {
        Ok(ValClos::UNIT)
    })
    .unwrap();

    let loser1 = spawn_child(&m, &mut shell, spawned("<loser1>"), check_loop).unwrap();
    let loser2 = spawn_child(&m, &mut shell, spawned("<loser2>"), check_loop).unwrap();
    assert_eq!(shell.session.workers.count(), 3);

    let args = [ValClos::list(vec![
        ValClos::handle(winner),
        ValClos::handle(loser1.clone()),
        ValClos::handle(loser2.clone()),
    ])];
    builtin_race(&args, &m, &mut shell).expect("race must succeed");
    assert!(loser1.sample().has_ended() && loser2.sample().has_ended());
    assert_eq!(
        shell.session.workers.count(),
        0,
        "race removes the winner and both cancelled losers"
    );
}

/// The flow rule: a `spawn` nested in a worker's body registers into the
/// *same* registry the owning shell reads, not a copy.
#[test]
fn nested_spawn_registers_into_the_owning_shells_registry() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<usize>();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let _outer = spawn_child(
        &m,
        &mut shell,
        spawned("<outer>"),
        move |mooring, child_shell| {
            go_rx.recv().unwrap();
            let _inner = spawn_child(mooring, child_shell, spawned("<inner>"), |_, _c| {
                Ok(ValClos::UNIT)
            })
            .unwrap();
            ready_tx.send(child_shell.session.workers.count()).unwrap();
            // The body's exit joins `<inner>`, claiming it out of the registry.
            let _ = done_rx.recv();
            Ok(ValClos::UNIT)
        },
    )
    .unwrap();
    // A worker's thread starts before its entry is filed.
    go_tx.send(()).unwrap();

    assert_eq!(ready_rx.recv().unwrap(), 2, "the worker's shell sees both");
    assert_eq!(
        shell.session.workers.count(),
        2,
        "the parent's shell sees both"
    );
    done_tx.send(()).unwrap();
}

// ── settled retention (the epoch sweep) ──────────────────────────────

/// Tick the registry clock `n` times, as `n` source dispatches would.
fn tick(shell: &Shell, n: u64) {
    for _ in 0..n {
        shell.session.workers.tick_epoch();
    }
}

/// The retention ledger in integers: an unclaimed settled entry is stamped at
/// the first sweep that sees it settled, kept while `epoch − stamp <
/// retention`, expired with one `Retention` notice at the bound.
#[test]
fn retention_stamps_then_expires_an_unclaimed_settled_entry() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    shell.arm_worker_retention(2);
    let handle = spawn_child(&m, &mut shell, spawned("<done>"), |_, _child| {
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");
    wait_settled(&handle);

    tick(&shell, 5);
    shell.session.workers.sweep_retention();
    let stamped = shell.session.workers.snapshot();
    assert_eq!(stamped.len(), 1, "a swept settled entry lingers");
    assert_eq!(
        stamped[0].settled_epoch,
        Some(5),
        "stamped at the first sweep that observes it settled"
    );

    tick(&shell, 1);
    shell.session.workers.sweep_retention();
    assert_eq!(shell.session.workers.count(), 1, "6 − 5 < 2: retained");
    assert_eq!(
        shell.session.workers.snapshot()[0].settled_epoch,
        Some(5),
        "the stamp is first-observed-settled, never re-stamped"
    );

    tick(&shell, 1);
    shell.session.workers.sweep_retention();
    assert_eq!(shell.session.workers.count(), 0, "7 − 5 ≥ 2: expired");
    let notices = shell.take_worker_reap_notices();
    assert_eq!(notices.len(), 1, "one notice per retention expiry");
    assert_eq!(notices[0].id, stamped[0].handle.id);
    assert_eq!(notices[0].title, stamped[0].handle.title);
    assert_eq!(notices[0].cause, ReapCause::Retention);
}

/// A session's workers die with its shell: the drop cancels every registered
/// worker's scope through `SessionState`'s teardown, unaided.
#[test]
fn dropping_a_shell_cancels_its_workers() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let _handle = spawn_child(&m, &mut shell, spawned("<gated>"), move |_, _c| {
        gate_rx.recv().unwrap();
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");

    let entry = shell
        .session
        .workers
        .snapshot()
        .pop()
        .expect("the spawn registered its worker");
    assert!(!entry.handle.home.is_cancelled());

    drop(shell);
    assert!(
        entry.handle.home.is_cancelled(),
        "the dropped shell must cancel its registered workers"
    );

    // Release the gated thread so nothing stays parked.
    gate_tx.send(()).unwrap();
}

/// An unarmed sweep stamps nothing and expires nothing — the REPL's
/// "retain indefinitely", structural.
#[test]
fn unarmed_sweep_retains_settled_entries_indefinitely() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handle = spawn_child(&m, &mut shell, spawned("<kept>"), |_, _child| {
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");
    wait_settled(&handle);

    tick(&shell, 1_000);
    shell.session.workers.sweep_retention();
    let snapshot = shell.session.workers.snapshot();
    assert_eq!(snapshot.len(), 1, "an unarmed sweep expires nothing");
    assert_eq!(
        snapshot[0].settled_epoch, None,
        "an unarmed sweep does not even stamp"
    );
}

/// Claiming beats retention: a stamped entry is removed the moment `await`
/// claims it, so a later sweep finds nothing to expire.
#[test]
fn claiming_beats_retention() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handle = spawn_child(&m, &mut shell, spawned("<claimed>"), |_, _child| {
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");
    wait_settled(&handle);

    shell.arm_worker_retention(256);
    tick(&shell, 1);
    shell.session.workers.sweep_retention();
    assert_eq!(shell.session.workers.snapshot()[0].settled_epoch, Some(1));

    await_handle(&handle, "await", &mut shell).expect("await ok");
    assert_eq!(shell.session.workers.count(), 0, "await claims the entry");

    tick(&shell, 400);
    shell.session.workers.sweep_retention();
    assert!(
        shell.take_worker_reap_notices().is_empty(),
        "a claimed result leaves no retention notice"
    );
}

/// A claim made from another shell, whose registry never held the entry,
/// still keeps retention from reaping it: the sweep drops claimed entries
/// under its own lock.
#[test]
fn a_claimed_entry_is_never_reaped() {
    let mut shell = crate::test_helper::core_shell();
    let mut elsewhere = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handle = spawn_child(&m, &mut shell, spawned("<claimed>"), |_, _child| {
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");
    wait_settled(&handle);

    shell.arm_worker_retention(2);
    tick(&shell, 1);
    shell.session.workers.sweep_retention();
    await_handle(&handle, "await", &mut elsewhere).expect("await ok");

    tick(&shell, 2);
    shell.session.workers.sweep_retention();
    assert!(
        shell.take_worker_reap_notices().is_empty(),
        "a claimed result leaves no retention notice"
    );
    assert_eq!(
        shell.session.workers.count(),
        0,
        "the claimed entry is gone"
    );
}

/// A settled `poll` claims nothing, so a polled entry is retention's as any
/// unclaimed settled entry is.
#[test]
fn retention_reaps_a_polled_entry() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handle = spawn_child(&m, &mut shell, spawned("<polled>"), |_, _child| {
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");
    wait_settled(&handle);

    shell.arm_worker_retention(2);
    tick(&shell, 1);
    shell.session.workers.sweep_retention();
    builtin_poll(&[ValClos::handle(handle)], &shell).expect("poll ok");
    assert_eq!(shell.session.workers.count(), 1, "a settled poll leaves it");

    tick(&shell, 2);
    shell.session.workers.sweep_retention();
    assert_eq!(shell.session.workers.count(), 0, "retention reaps it");
    assert_eq!(shell.take_worker_reap_notices().len(), 1);
}

/// Retention bounds a settled entry, never live work: a running entry is never stamped or expired, at retention 0 or any epoch.
#[test]
fn running_entries_are_never_stamped_or_expired() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let handle = spawn_child(&m, &mut shell, spawned("<live>"), move |_, _c| {
        gate_rx.recv().unwrap();
        Ok(ValClos::UNIT)
    })
    .expect("spawn must succeed");

    shell.arm_worker_retention(0);
    tick(&shell, 5);
    shell.session.workers.sweep_retention();
    tick(&shell, 1_000_000);
    shell.session.workers.sweep_retention();
    let snapshot = shell.session.workers.snapshot();
    assert_eq!(snapshot.len(), 1, "live work is never expired");
    assert_eq!(
        snapshot[0].settled_epoch, None,
        "live work is never stamped"
    );
    assert!(
        shell.take_worker_reap_notices().is_empty(),
        "live work leaves no reap notice"
    );

    gate_tx.send(()).unwrap();
    await_handle(&handle, "await", &mut shell).expect("await after the gate opens");
}

// ── the admission cap ────────────────────────────────────────────────

/// The cap refuses the (cap+1)th birth at the entry, naming `workers` and
/// `cancel` and registering nothing; a cancelled worker still holds its seat
/// while `stopping` and frees it once execution ends.
#[test]
fn worker_cap_rejects_at_the_entry_and_frees_on_cancel() {
    let mut shell = crate::test_helper::core_shell();
    let mut m = Mooring::adrift();
    m.worker_cap = Some(2);

    let mut gates = Vec::new();
    let mut handles = Vec::new();
    for cmd in ["<one>", "<two>"] {
        let (gate, gate_rx) = GateGuard::new();
        let handle = spawn_child(&m, &mut shell, spawned(cmd), move |_, _c| {
            let _ = gate_rx.recv();
            Ok(ValClos::UNIT)
        })
        .expect("a birth under the cap must be admitted");
        gates.push(gate);
        handles.push(handle);
    }
    assert_eq!(shell.session.workers.count(), 2);

    let refused = spawn_child(&m, &mut shell, spawned("<three>"), |_, _c| {
        Ok(ValClos::UNIT)
    });
    let err = match refused {
        Err(Break::Error(e)) => e,
        other => panic!("the capped birth must be refused, got {other:?}"),
    };
    assert_eq!(
        err.reason,
        Reason::State(Box::new(StateFailure::WorkerCap(WorkerCap {
            limit: 2usize.into(),
        })))
    );
    assert!(err.describe().contains('2'));
    assert!(err.hints().is_empty(), "remedies must not be stored");
    let advice = err.reason.advice().join("\n");
    for remedy in ["`workers`", "cancel"] {
        assert!(advice.contains(remedy), "missing remedy {remedy}: {advice}");
    }
    assert_eq!(
        shell.session.workers.count(),
        2,
        "a refused birth registers nothing"
    );

    builtin_cancel(&[ValClos::handle(handles[0].clone())]).expect("cancel ok");
    assert_eq!(handles[0].sample(), Sample::Stopping);
    assert!(
        spawn_child(&m, &mut shell, spawned("<while-stopping>"), |_, _c| Ok(
            ValClos::UNIT
        ))
        .is_err(),
        "a stopping worker still holds its seat until its execution ends"
    );

    gates.remove(0).release();
    wait_ended(&handles[0]);
    assert_eq!(handles[0].sample(), Sample::Consumed);
    spawn_child(&m, &mut shell, spawned("<after>"), |_, _c| {
        Ok(ValClos::UNIT)
    })
    .expect("once the cancelled worker ends, its seat is freed");
}

/// A settled entry lingering under retention holds no seat: the cap counts
/// running workers, not registry entries.
#[test]
fn settled_entries_do_not_block_admission() {
    let mut shell = crate::test_helper::core_shell();
    let mut m = Mooring::adrift();
    m.worker_cap = Some(1);
    let first = spawn_child(&m, &mut shell, spawned("<done>"), |_, _c| Ok(ValClos::UNIT))
        .expect("the first birth is admitted");
    wait_settled(&first);
    assert_eq!(
        shell.session.workers.count(),
        1,
        "the settled entry lingers"
    );

    spawn_child(&m, &mut shell, spawned("<next>"), |_, _c| Ok(ValClos::UNIT))
        .expect("a lingering settled entry must not hold a seat");
}

fn stopped_error(b: Break) -> Error {
    match b {
        Break::Error(e) => e,
        other @ Break::Escape(_) => panic!("expected an error, got {other:?}"),
    }
}

fn expect_worker_stop(e: &Error, cause: CancelCause) {
    let reason = crate::fact::Reason::stopped(cause).expect("a worker's own stop");
    assert_eq!(e.reason, reason);
    assert_eq!(e.failure_code(), cause.failure_code());
    assert_eq!(e.describe(), cause.message());
}

/// A `cancel` from another thread while `await` is blocked claims the handle
/// from under the awaiter, which stops waiting and finds it claimed.
#[test]
fn a_cancel_during_await_claims_it_from_the_awaiter() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handle = spawn_child(&m, &mut shell, spawned("<test>"), check_loop).unwrap();
    let canceller = handle.clone();
    let join = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        canceller.claim_and_stop();
    });
    let err = await_handle(&handle, "await", &mut shell).expect_err("cancelled while awaited");
    join.join().unwrap();
    expect_claimed(err, "await");
}

/// A worker whose node is struck from elsewhere, with no claimer, ends with
/// its own `cancelled` error, and the `await` that claims it raises it.
#[test]
fn a_worker_stopped_unclaimed_is_its_awaiters_error() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handle = spawn_child(&m, &mut shell, spawned("<test>"), check_loop).unwrap();
    handle.home.cancel(CancelCause::Cancelled);
    let err = await_handle(&handle, "await", &mut shell).expect_err("stopped from elsewhere");
    expect_worker_stop(&stopped_error(err), CancelCause::Cancelled);
}

fn exiting_worker(shell: &mut Shell) -> HandleInner {
    let handle = spawn_child(&Mooring::adrift(), shell, spawned("<test>"), |_, _| {
        Err(Break::Escape(Escape::Exit(3)))
    })
    .unwrap();
    wait_settled(&handle);
    handle
}

#[test]
fn awaiting_an_exited_worker_exits() {
    let mut shell = crate::test_helper::core_shell();
    let handle = exiting_worker(&mut shell);
    let err = await_handle(&handle, "await", &mut shell).expect_err("exit passes");
    assert!(matches!(err, Break::Escape(Escape::Exit(3))), "{err:?}");
}

#[test]
fn polling_an_exited_worker_exits() {
    let mut shell = crate::test_helper::core_shell();
    let handle = exiting_worker(&mut shell);
    let err = builtin_poll(&[ValClos::handle(handle)], &shell).expect_err("exit passes");
    assert!(matches!(err, Break::Escape(Escape::Exit(3))), "{err:?}");
}

/// A stop the switch passes is located as an error is: the worker's base
/// claims the call site for its caret.
#[test]
fn a_passed_stop_carries_its_caret() {
    let mut shell = crate::test_helper::core_shell();
    let foreign = shell.session.root.id();
    let handle = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<a>"),
        move |_, _| Err(Break::stopped(CancelCause::Terminated, Some(foreign))),
    )
    .unwrap();
    wait_settled(&handle);
    match handle.snapshot(|completed| completed.end.clone()).state {
        Sample::Ready(End::Stopped(Stop {
            cause: CancelCause::Terminated,
            at: Some(_),
            ..
        })) => {}
        other => panic!("expected a located stop, got {other:?}"),
    }
}

/// A stop naming a node that is not the worker's passes the boundary, so
/// `await` and `poll` re-raise it.
#[test]
fn a_foreign_stop_is_reraised_by_await_and_poll() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let foreign = shell.session.root.id();
    let body = move |_: &Mooring, _: &mut Shell| {
        Err(Break::stopped(
            CancelCause::Terminated,
            Some(foreign.clone()),
        ))
    };
    let awaited = spawn_child(&m, &mut shell, spawned("<a>"), body.clone()).unwrap();
    let err = await_handle(&awaited, "await", &mut shell).expect_err("a foreign stop passes");
    assert!(
        matches!(
            err,
            Break::Escape(Escape::Stopped(Stop {
                cause: CancelCause::Terminated,
                ..
            }))
        ),
        "{err:?}"
    );

    let polled = spawn_child(&m, &mut shell, spawned("<p>"), body).unwrap();
    wait_settled(&polled);
    let err = builtin_poll(&[ValClos::handle(polled)], &shell).expect_err("a foreign stop passes");
    assert!(
        matches!(
            err,
            Break::Escape(Escape::Stopped(Stop {
                cause: CancelCause::Terminated,
                ..
            }))
        ),
        "{err:?}"
    );
}

/// A cancel struck anywhere inside the session, a parent worker's node
/// included, is the worker's own error; a stop the host owns passes.
#[test]
fn a_worker_converts_a_cancel_from_inside_the_session_and_passes_a_root_stop() {
    use crate::shell::concurrency::convert_own_stop;
    let root = DurableRoot::default();
    let parent = root.child();
    let at = crate::shell::runtime::Prov::Resolved(Box::new((
        "worker-op".into(),
        crate::source::CallSite {
            script: "worker.ral".into(),
            line: 3,
            col: 4,
        },
    )));
    let stop = |cause, owner| Stop {
        cause,
        owner,
        at: Some(at.clone()),
    };
    match convert_own_stop(
        End::Stopped(stop(CancelCause::Cancelled, Some(parent.id()))),
        &root,
    ) {
        End::Err(e) => {
            assert_eq!(e.reason, crate::fact::Reason::Cancelled);
            assert_eq!(e.prov, Some(at.clone()));
        }
        other => panic!("expected the worker's error, got {other:?}"),
    }
    let terminated = convert_own_stop(
        End::Stopped(stop(CancelCause::Terminated, Some(root.id()))),
        &root,
    );
    assert!(matches!(terminated, End::Stopped(_)));
    let unnamed = convert_own_stop(End::Stopped(stop(CancelCause::Cancelled, None)), &root);
    assert!(matches!(unnamed, End::Stopped(_)));
}

/// A stage's node under a worker's: the join names the outermost node
/// attaining it, the worker's, so its switch converts a stop minted below.
#[test]
fn a_stage_inside_a_worker_names_the_worker() {
    use crate::shell::concurrency::convert_own_stop;
    let root = DurableRoot::default();
    let node = root.child();
    node.cancel(CancelCause::TimedOut);
    let inner = node.child();
    let join = inner.in_force().expect("the chain carries the cause");
    assert_eq!(join.owner, node.id());
    match convert_own_stop(End::settled(Err(join.into())), &root) {
        End::Err(e) => assert_eq!(e.reason, crate::fact::Reason::TimedOut),
        other => panic!("expected the worker's error, got {other:?}"),
    }
}

/// A worker failing in the parent's own file (`own` false) or in one it
/// registers itself after the fork.
fn spawn_failing_in(shell: &mut Shell, own: bool) -> Error {
    use crate::shell::runtime::Prov;
    use crate::source::{SourceFile, SourceOrigin, Span};
    let origin = |name: &str| SourceOrigin::File(SourceFile::new(name).expect("UTF-8"));
    let parent_file = shell.install_script_context(&origin("parent.ral"), "one\ntwo\n");
    let handle = spawn_child(
        &Mooring::adrift(),
        shell,
        spawned("<test>"),
        move |_, child| {
            let file = if own {
                child.install_script_context(&origin("mod.ral"), "let x = 1\nfail\n")
            } else {
                parent_file
            };
            let mut error = Error::new(crate::fact::Reason::raised("inner boom"));
            error.prov = Some(Prov::Live {
                name: "fail".into(),
                span: Span::new(file, 10, 10),
            });
            Err(error.into())
        },
    )
    .unwrap();
    wait_settled(&handle);
    // The parent may since fill the id the worker's file took.
    shell.install_script_context(&SourceOrigin::named("later"), "unrelated text\n");
    match await_handle(&handle, "await", shell).expect_err("the body failed") {
        Break::Error(error) => error,
        other @ Break::Escape(_) => panic!("a worker's failure is an error, got {other:?}"),
    }
}

/// A worker's failure leaves its shell resolved against the worker's own
/// registry when its file is one the parent never held: the parent could not
/// read the span, or would read another file's.
#[test]
fn a_worker_publishes_a_failure_in_its_own_file_resolved() {
    let mut shell = crate::test_helper::core_shell();
    let error = spawn_failing_in(&mut shell, true);
    assert!(matches!(
        error.prov,
        Some(crate::shell::runtime::Prov::Resolved(_))
    ));
    let site = error.fact(&shell).site;
    assert_eq!((&*site.script, site.line, site.col), ("mod.ral", 2, 1));
}

/// A span into the parent's own file stays live, for its caret.
#[test]
fn a_worker_keeps_a_failure_in_the_parents_file_live() {
    let mut shell = crate::test_helper::core_shell();
    let error = spawn_failing_in(&mut shell, false);
    assert!(matches!(
        error.prov,
        Some(crate::shell::runtime::Prov::Live { .. })
    ));
    assert_eq!(&*error.fact(&shell).site.script, "parent.ral");
}

// ── ownership: the cradle and the brood ──────────────────────────────

/// Spin until `done` holds, for at most `secs` seconds.
fn within(secs: u64, done: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while !done() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    true
}

/// A worker's return awaits the children it left, so their bytes follow
/// its own and the parent settles only after them.
#[test]
fn a_birth_inside_a_worker_hangs_under_it_and_is_settled_by_it() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, stdout) = run_captured(
        &mut shell,
        "let h = spawn \"outer\" { spawn \"inner\" { echo child; return 2 }; echo parent; return 1 }\n\
         await $h",
        None,
    );
    assert_eq!(ended.expect("the outer block returned"), ValClos::int(1));
    assert_eq!(String::from_utf8_lossy(&stdout), "parent\nchild\n");
    assert_eq!(shell.session.workers.count(), 0, "both are claimed");
}

#[test]
fn a_childs_failure_is_its_parents() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, _) = run_captured(
        &mut shell,
        "let h = spawn \"outer\" { spawn \"inner\" { fail 'inner' }; return 1 }\n\
         await $h",
        None,
    );
    assert_eq!(status(ended.expect_err("the child failed")), 1);
}

/// A child's node hangs under its parent's, so `cancel` on the parent
/// reaches it, and the parent's halt claims it.
#[test]
fn cancelling_a_worker_cancels_its_children() {
    let mut shell = crate::test_helper::core_shell();
    let (inner_tx, inner_rx) = mpsc::channel();
    let outer = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<outer>"),
        move |mooring, child| {
            let inner = spawn_child(mooring, child, spawned("<inner>"), check_loop)?;
            inner_tx.send(inner).unwrap();
            check_loop(mooring, child)
        },
    )
    .unwrap();
    let inner = inner_rx.recv().unwrap();
    let entry = shell
        .session
        .workers
        .snapshot()
        .into_iter()
        .find(|e| e.handle.id == inner.id)
        .expect("registered");
    assert_eq!(entry.owner, Owner::Worker(outer.id));
    builtin_cancel(&[ValClos::handle(outer.clone())]).unwrap();
    assert!(within(2, || inner.home.cause()
        == Some(CancelCause::Cancelled)
        && outer.sample().has_ended()
        && inner.sample().has_ended()
        && shell.session.workers.count() == 0));
}

/// A worker that polled its failing child still fails with it: `poll` claims
/// nothing, so the return rule joins the child and raises its failure.
#[test]
fn a_polled_childs_failure_is_still_its_parents() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, _) = run_captured(
        &mut shell,
        &format!(
            "let h = spawn \"outer\" {{\n\
             let c = spawn \"inner\" {{ fail 'inner' }}\n\
             let settle = {{ |h| case !{{poll $h}} [\n\
                 `ready: {{ |_| return () }},\n\
                 `running: {{ |_| {SLEEP} 0.01; settle $h }},\n\
                 `stopping: {{ |_| fail \"unexpected stopping\" }},\n\
                 `consumed: {{ |_| fail \"unexpected consumed\" }}\n\
             ] }}\n\
             settle $c\n\
             return 1\n\
         }}\n\
         await $h"
        ),
        None,
    );
    assert_eq!(status(ended.expect_err("the polled child failed")), 1);
}

/// An outside `await` of a child handle and its parent's join are mutually
/// exclusive: exactly one of them claims the child, so its bytes are replayed
/// exactly once.  Which of them wins is left to the race, not forced: the test
/// asserts the invariant over whichever outcome occurs.
#[test]
fn an_outside_claim_and_the_parents_join_replay_once() {
    let mut shell = crate::test_helper::core_shell();
    let (sink, out) = new_buffer();
    shell.io.stdout = sink;
    let (inner_tx, inner_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let outer = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<outer>"),
        move |mooring, child| {
            let inner = spawn_child(mooring, child, spawned("<inner>"), move |_, inner| {
                gate_rx.recv().unwrap();
                inner.write_stdout(b"c")?;
                Ok(ValClos::UNIT)
            })?;
            inner_tx.send(inner).unwrap();
            Ok(ValClos::UNIT)
        },
    )
    .unwrap();
    let inner = inner_rx.recv().unwrap();
    let opener = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        gate_tx.send(()).unwrap();
    });
    let outside = await_handle(&inner, "await", &mut shell);
    opener.join().unwrap();
    let by_outside = out.take().bytes;
    await_handle(&outer, "await", &mut shell).expect("the parent returns");
    let by_parent = out.take().bytes;
    match outside {
        Ok(_) => assert_eq!((&by_outside[..], &by_parent[..]), (&b"c"[..], &b""[..])),
        Err(e) => {
            expect_claimed(e, "await");
            assert_eq!((&by_outside[..], &by_parent[..]), (&b""[..], &b"c"[..]));
        }
    }
}

#[test]
fn a_halting_worker_ends_its_children_within_the_grace() {
    let mut shell = crate::test_helper::core_shell();
    let started = std::time::Instant::now();
    let (ended, _) = run_captured(
        &mut shell,
        &format!(
            "let h = spawn \"outer\" {{ spawn \"nap\" {{ {SLEEP} 30 }}; fail 'halt' }}\n\
         await $h"
        ),
        None,
    );
    assert_eq!(status(ended.expect_err("the outer block failed")), 1);
    assert!(started.elapsed() < std::time::Duration::from_secs(6));
    assert_eq!(shell.session.workers.count(), 0);
    assert_eq!(Arc::strong_count(&shell.session.workers.live_ticket()), 2);
}

/// A run has no brood: its loose births hang at the session root, owned by
/// the session.
#[test]
fn a_top_level_birth_hangs_at_the_root() {
    let mut shell = crate::test_helper::core_shell();
    assert!(shell.local.cradle.brood.is_none());
    let handle = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<loose>"),
        check_loop,
    )
    .unwrap();
    assert_eq!(shell.session.workers.snapshot()[0].owner, Owner::Session);
    shell
        .session
        .root
        .cancel(crate::process::RootCause::Terminated);
    assert!(handle.home.is_cancelled(), "the root reaches it");
}

/// A worker's title is the one written, else the line that spawned it.
#[test]
fn a_spawn_is_named_by_its_title_or_its_line() {
    let mut shell = crate::test_helper::core_shell();
    let title = |shell: &mut Shell, src: &str| {
        let report = run_captured(shell, src, None)
            .0
            .expect("audit over a spawn must succeed");
        field(&only_birth(&trail_of(&report)), "title").map(VClosRef::into_owned)
    };
    assert_eq!(
        title(&mut shell, "audit { spawn \"named\" { return 1 } }"),
        Some(ValClos::string("named"))
    );
    assert_eq!(
        title(&mut shell, "audit {\n echo x\n spawn { return 1 }\n}"),
        Some(ValClos::string("block at <test>, line 3"))
    );
}

#[test]
fn an_untitled_spawn_is_refused_where_titles_are_required() {
    let mut shell = crate::test_helper::core_shell();
    let run = crate::protocol::Run {
        worker_title: TitlePolicy::Required,
        ..crate::protocol::Run::captured(
            "spawn { return 1 }",
            crate::source::SourceOrigin::named("<test>"),
        )
    };
    match run_framed(&mut shell, run.into()).0 {
        Err(Break::Error(e)) => {
            let Reason::Invalid(failure) = &e.reason else {
                panic!("title refusal")
            };
            assert_eq!(failure.operation, "spawn");
            assert_eq!(failure.cause, InvalidCause::TitleRequired);
            assert_eq!(e.hints(), []);
            assert!(e.reason.advice().join("\n").contains("spawn"));
        }
        other => panic!("an untitled spawn must be refused, got {other:?}"),
    }
    assert_eq!(shell.session.workers.count(), 0, "refused before any birth");
}

#[test]
fn a_title_must_be_legible() {
    let mut shell = crate::test_helper::core_shell();
    for (src, cause) in [
        (r#"spawn "" { return 1 }"#, InvalidCause::Empty),
        (
            "spawn \"a\nb\" { return 1 }",
            InvalidCause::Multiline(Multiline {
                lines: 2usize.into(),
            }),
        ),
    ] {
        let Break::Error(e) = run_captured(&mut shell, src, None)
            .0
            .expect_err("an illegible title must be refused")
        else {
            panic!("an error expected");
        };
        let Reason::Invalid(failure) = &e.reason else {
            panic!("title refusal")
        };
        assert_eq!(failure.operation, "spawn");
        assert_eq!(failure.cause, cause);
        assert_eq!(e.hints(), []);
        assert!(e.reason.advice().join("\n").contains("one line"));
    }
    assert_eq!(shell.session.workers.count(), 0);
}

// ── race ─────────────────────────────────────────────────────────────

/// A wait cut by a stop still ends everything `race` was given.
#[test]
fn a_cut_race_ends_what_it_was_given() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let given: Vec<HandleInner> = ["<a>", "<b>"]
        .map(|title| spawn_child(&m, &mut shell, spawned(title), check_loop).unwrap())
        .into();
    let m2 = Mooring::adrift();
    shell.scope = Scope::clone(&m2.home);
    m2.home.cancel(crate::process::CancelCause::Interrupted);
    let handles = given.iter().map(|h| ValClos::handle(h.clone())).collect();
    let err = builtin_race(&[ValClos::list(handles)], &m, &mut shell)
        .expect_err("a cancelled foreground cuts the wait");
    assert!(matches!(err, Break::Escape(Escape::Stopped(_))));
    assert!(
        given.iter().all(|h| h.sample().has_ended()),
        "drained before race returns"
    );
    assert_eq!(shell.session.workers.count(), 0);
}

// ── a gather's ownership ─────────────────────────────────────────────

/// A gather's child is registered, so the cap bounds it, but its birth is
/// the gather's business, not announced.
#[test]
fn gather_owned_children_are_registered_but_not_announced() {
    let mut shell = crate::test_helper::core_shell();
    let report = run_captured(
        &mut shell,
        "audit { gather { let h = spawn \"g\" { return 1 } } }",
        None,
    )
    .0
    .expect("audit over gather must succeed");
    assert!(
        births(&trail_of(&report)).is_empty(),
        "a gather's child is not announced"
    );

    run_captured(
        &mut shell,
        &format!("let h = spawn \"gate\" {{ gather {{ spawn \"g\" {{ {SLEEP} 30 }} }} }}"),
        None,
    )
    .0
    .expect("the spawn returns at once");
    let owners = |shell: &Shell| -> Vec<Owner> {
        shell
            .session
            .workers
            .snapshot()
            .iter()
            .map(|e| e.owner)
            .collect()
    };
    assert!(within(2, || owners(&shell).contains(&Owner::Gather)));
    let gate = shell
        .session
        .workers
        .snapshot()
        .into_iter()
        .find(|e| e.owner == Owner::Session)
        .expect("the spawn is registered")
        .handle;
    builtin_cancel(&[ValClos::handle(gate)]).unwrap();
    assert!(within(2, || shell.session.workers.count() == 0));
}

/// Bug 21: retention leaves a running worker's settled child to the parent
/// that will join it.
#[test]
fn retention_spares_a_running_workers_settled_child() {
    let mut shell = crate::test_helper::core_shell();
    shell.arm_worker_retention(1);
    let (inner_tx, inner_rx) = mpsc::channel();
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let outer = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<outer>"),
        move |mooring, child| {
            let inner = spawn_child(mooring, child, spawned("<inner>"), |_, _| {
                Ok(ValClos::int(2))
            })?;
            inner_tx.send(inner).unwrap();
            gate_rx.recv().unwrap();
            Ok(ValClos::UNIT)
        },
    )
    .unwrap();
    let inner = inner_rx.recv().unwrap();
    wait_settled(&inner);
    for _ in 0..3 {
        tick(&shell, 5);
        shell.session.workers.sweep_retention();
    }
    assert_eq!(
        shell.session.workers.count(),
        2,
        "the settled child is kept"
    );
    assert!(
        shell.take_worker_reap_notices().is_empty(),
        "nothing is reaped"
    );

    gate_tx.send(()).unwrap();
    await_handle(&outer, "await", &mut shell).expect("the parent joins its child");
    assert_eq!(shell.session.workers.count(), 0);
}

/// Retention leaves a gather's settled child to the gather that will join it.
#[test]
fn retention_spares_a_gathers_settled_child() {
    let mut shell = crate::test_helper::core_shell();
    shell.arm_worker_retention(1);
    let owner = BroodGuard::new(BroodOwner::Gather);
    shell.local.cradle = Cradle::owning(shell.scope.clone(), owner.brood());
    let child = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<gathered>"),
        |_, _| Ok(ValClos::int(2)),
    )
    .unwrap();
    wait_settled(&child);
    for _ in 0..2 {
        tick(&shell, 1);
        shell.session.workers.sweep_retention();
    }
    assert_eq!(
        shell.session.workers.count(),
        1,
        "the settled child is kept"
    );
    assert!(
        shell.take_worker_reap_notices().is_empty(),
        "nothing is reaped"
    );

    exit_brood(
        &owner,
        Ok(ValClos::UNIT),
        std::time::Duration::ZERO,
        &mut shell,
    )
    .expect("the gather joins its child");
    assert!(child.sample().is_claimed());
    assert_eq!(shell.session.workers.count(), 0);
}

/// A gather's return awaits the children it left, so their bytes
/// follow its own.  Were the child the session's, the gather would return
/// before it.
#[test]
fn a_gather_joins_its_children_on_return() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, stdout) = run_captured(
        &mut shell,
        "gather { spawn \"c\" { echo child; return 2 }; echo parent; return 1 }",
        None,
    );
    assert_eq!(ended.expect("the gather returned"), ValClos::int(1));
    assert_eq!(String::from_utf8_lossy(&stdout), "parent\nchild\n");
    assert_eq!(shell.session.workers.count(), 0, "the child is claimed");
}

/// The halt rule under a stop: a wall striking the body parked in `sleep`
/// cancels and drains the gather's child before the run ends.
#[test]
fn a_walled_gather_drains_its_children_within_the_grace() {
    let mut shell = crate::test_helper::core_shell();
    let started = std::time::Instant::now();
    let (ended, _) = run_framed(
        &mut shell,
        crate::protocol::Run {
            wall: Some(std::time::Duration::from_millis(50)),
            ..crate::protocol::Run::captured(
                format!("gather {{ spawn \"c\" {{ {SLEEP} 30 }}; {SLEEP} 30 }}"),
                crate::source::SourceOrigin::named("<test>"),
            )
        }
        .into(),
    );
    assert!(matches!(
        ended.expect_err("the wall stops the run"),
        Break::Escape(Escape::Stopped(Stop {
            cause: CancelCause::TimedOut,
            ..
        }))
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(6));
    assert_eq!(shell.session.workers.count(), 0, "the child is claimed");
}

#[test]
fn a_gather_childs_failure_is_the_gathers() {
    let mut shell = crate::test_helper::core_shell();
    let (ended, _) = run_captured(
        &mut shell,
        "gather { spawn \"c\" { fail 'c' }; return 1 }",
        None,
    );
    assert_eq!(status(ended.expect_err("the child failed")), 1);
}

#[test]
fn a_halting_gather_drains_its_children_within_the_grace() {
    let mut shell = crate::test_helper::core_shell();
    let started = std::time::Instant::now();
    let (ended, _) = run_captured(
        &mut shell,
        &format!("gather {{ spawn \"nap\" {{ {SLEEP} 30 }}; fail 'halt' }}"),
        None,
    );
    assert_eq!(status(ended.expect_err("the gather failed")), 1);
    assert!(started.elapsed() < std::time::Duration::from_secs(6));
    assert_eq!(shell.session.workers.count(), 0);
    assert_eq!(Arc::strong_count(&shell.session.workers.live_ticket()), 2);
}

/// A gather's child hangs under the run's scope, so a stop striking
/// the run while the body is parked on the child reaches the child itself.
#[test]
fn a_gather_cancels_its_children_on_an_interrupt() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    shell.scope = Scope::clone(&m.home);
    let owner = BroodGuard::new(BroodOwner::Gather);
    shell.local.cradle = Cradle::owning(shell.scope.clone(), owner.brood());
    let child = spawn_child(&m, &mut shell, spawned("<parked>"), check_loop).unwrap();
    let run = m.home.clone();
    let striker = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        run.cancel(CancelCause::Interrupted);
    });
    let err = await_handle(&child, "await", &mut shell).expect_err("the stop cuts the wait");
    striker.join().unwrap();
    assert!(matches!(err, Break::Escape(Escape::Stopped(_))));
    assert!(
        child.home.is_cancelled(),
        "the run's stop reaches the child"
    );
    assert!(within(6, || child.sample().has_ended()));
    owner.end(std::time::Duration::ZERO);
    assert_eq!(shell.session.workers.count(), 0);
}

/// A gather's exit waits for a child the body cancelled, though the
/// `cancel` claimed it.  The child outlives its cancel by a beat, as an
/// external's teardown does, so a gather that did not wait returns first.
#[test]
fn a_cancelled_child_is_drained_at_the_gathers_exit() {
    let mut shell = crate::test_helper::core_shell();
    let owner = BroodGuard::new(BroodOwner::Gather);
    shell.local.cradle = Cradle::owning(shell.scope.clone(), owner.brood());
    let child = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<slow>"),
        |_, child| loop {
            if let Err(stop) = child.poll() {
                std::thread::sleep(std::time::Duration::from_millis(100));
                return Err(stop);
            }
            std::thread::yield_now();
        },
    )
    .unwrap();
    builtin_cancel(&[ValClos::handle(child.clone())]).unwrap();
    let started = std::time::Instant::now();
    exit_brood(
        &owner,
        Ok(ValClos::UNIT),
        std::time::Duration::from_secs(5),
        &mut shell,
    )
    .expect("the gather returns");
    assert!(
        child.sample().has_ended(),
        "the exit waited for the cancelled child"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(6));
}

/// D-3: a worker's own child is its owner's to deliver, so one unit makes one
/// birth in the trail and one `` `done `` on the deferred sink.
#[test]
fn a_spawn_inside_a_worker_is_not_announced() {
    let mut shell = crate::test_helper::core_shell();
    let batches = Arc::new(Mutex::new(Vec::new()));
    let report = run_framed(
        &mut shell,
        crate::shell::run::RunRequest {
            deferred: Some(Arc::new(RecDeferred(batches.clone()))),
            ..crate::protocol::Run::captured(
                "audit { let h = spawn \"outer\" { spawn \"inner\" { return 1 } }; await $h }",
                crate::source::SourceOrigin::named("<test>"),
            )
            .into()
        },
    )
    .0
    .expect("audit over the spawn must succeed");
    assert_eq!(
        field(&only_birth(&trail_of(&report)), "title").map(VClosRef::into_owned),
        Some(ValClos::string("outer"))
    );
    let dones = batches
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .filter(|ev| crate::shell::runtime::DoneEvent::from_surface(ev).is_some())
        .count();
    assert_eq!(dones, 1, "only the outer worker reports its completion");
}

/// A claimed, running (`stopping`) child stays enrolled so the exit waits for it; a claimed,
/// ended (`consumed`) one is pruned when the owner closes (or compacts).
#[test]
fn a_brood_prunes_only_a_claimed_and_ended_child() {
    let owner = BroodGuard::new(BroodOwner::Gather);
    let brood = owner.brood();
    let (running, _settler) = HandleInner::new(
        WorkerId::mint(),
        "<running>",
        DurableRoot::default().child(),
        Streams::default(),
    );
    let ended = handle_with_panicked_worker(b"", b"");
    for child in [&running, &ended] {
        child.claim_and_stop();
        brood.enrol(child.clone()).unwrap();
    }
    let next = handle_with_panicked_worker(b"", b"");
    brood.enrol(next.clone()).unwrap();
    owner.close();
    assert_eq!(owner.children(), [running, next]);
}

// ── prelude combinators over gather ──────────────────────────────────

/// The liveness half; `tests/run/builtins/combinators.ral` pins the value.
#[test]
fn first_of_takes_the_winner_and_drains_losers() {
    let mut shell = crate::Shell::root(
        crate::shell::boot::boot_runtime(
            crate::io::terminal::TerminalState::default(),
            crate::shell::boot::BakedPrelude::runtime(),
            &crate::HostSurface::default(),
        )
        .expect("a test host resolves its baseline")
        .into(),
        crate::test_helper::process_cwd(),
    );
    let started = std::time::Instant::now();
    let (ended, _) = run_captured(
        &mut shell,
        &format!("first-of [{{ {SLEEP} 30; return 2 }}, {{ return 1 }}]"),
        None,
    );
    assert_eq!(ended.expect("the winner returned"), ValClos::int(1));
    assert!(started.elapsed() < std::time::Duration::from_secs(6));
    assert_eq!(shell.session.workers.count(), 0);
    assert_eq!(Arc::strong_count(&shell.session.workers.live_ticket()), 2);
}

// ── lifecycle & ownership regressions (§11.1–11.4) ───────────────────

/// When `exit_brood` panics while joining a panicked child, `BroodGuard::drop`
/// still stops every remaining sibling — both in a top-level `gather` and in a
/// nested `gather` inside a worker.
#[test]
fn gather_exit_join_panic_cancels_remaining_siblings_top_level_and_nested() {
    // 1. Top-level gather join panic with a gated sibling.
    {
        let mut shell = crate::test_helper::core_shell();
        let owner = BroodGuard::new(BroodOwner::Gather);
        shell.local.cradle = Cradle::owning(shell.scope.clone(), owner.brood());
        let m = Mooring::adrift();

        let panicked = spawn_child(&m, &mut shell, spawned("<panicked>"), |_, _| {
            panic!("child boom")
        })
        .unwrap();
        wait_settled(&panicked);

        let (mut gate, gate_rx) = GateGuard::new();
        let sibling = spawn_child(&m, &mut shell, spawned("<sibling>"), move |_, _| {
            let _ = gate_rx.recv();
            Ok(ValClos::UNIT)
        })
        .unwrap();
        assert_eq!(sibling.sample(), Sample::Running(()));

        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let owner = owner;
            exit_brood(
                &owner,
                Ok(ValClos::UNIT),
                std::time::Duration::from_secs(1),
                &mut shell,
            )
        }));
        assert!(unwind.is_err(), "joining the panicked child must unwind");
        assert_eq!(
            sibling.sample(),
            Sample::Stopping,
            "BroodGuard::drop must claim and stop the remaining sibling on unwind"
        );
        assert!(sibling.home.is_cancelled());

        gate.release();
        wait_ended(&sibling);
        assert_eq!(sibling.sample(), Sample::Consumed);
    }

    // 2. Nested gather inside a worker: child panics at gather exit while its
    //    sibling is gated.
    {
        let mut shell = crate::test_helper::core_shell();
        let m = Mooring::adrift();
        let (sib_tx, sib_rx) = mpsc::channel::<HandleInner>();
        let (mut gate, gate_rx) = GateGuard::new();

        let outer = spawn_child(&m, &mut shell, spawned("<outer>"), move |mooring, child| {
            let gather_owner = BroodGuard::new(BroodOwner::Gather);
            let prev = std::mem::replace(
                &mut child.local.cradle,
                Cradle::owning(child.scope.clone(), gather_owner.brood()),
            );
            let p = spawn_child(mooring, child, spawned("<nested-panic>"), |_, _| {
                panic!("nested child boom")
            })?;
            wait_settled(&p);
            let s = spawn_child(mooring, child, spawned("<nested-sibling>"), move |_, _| {
                let _ = gate_rx.recv();
                Ok(ValClos::UNIT)
            })?;
            sib_tx.send(s).unwrap();
            child.local.cradle = prev;
            exit_brood(
                &gather_owner,
                Ok(ValClos::UNIT),
                mooring.cleanup_grace,
                child,
            )
        })
        .unwrap();

        let sibling = sib_rx.recv().unwrap();
        wait_settled(&outer);
        assert_eq!(
            sibling.sample(),
            Sample::Stopping,
            "nested gather's BroodGuard::drop must stop its gated sibling when join unwinds"
        );
        assert!(sibling.home.is_cancelled());

        gate.release();
        wait_ended(&sibling);
        assert_eq!(sibling.sample(), Sample::Consumed);
        match outer.snapshot(|c| c.end.clone()).state {
            Sample::Ready(End::Panic(msg)) => {
                assert!(msg.contains("nested child boom"), "{msg}");
            }
            other => panic!("expected outer to settle as panicked, got {other:?}"),
        }
    }
}

/// If the `gather` body itself panics before reaching `exit_brood`, dropping
/// `BroodGuard` closes membership and stops every enrolled child.
#[test]
fn gather_body_panic_cancels_enrolled_children_via_scope_owner_drop() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let (mut gate, gate_rx) = GateGuard::new();
    let mut child_slot: Option<HandleInner> = None;

    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let owner = BroodGuard::new(BroodOwner::Gather);
        shell.local.cradle = Cradle::owning(shell.scope.clone(), owner.brood());
        let child = spawn_child(&m, &mut shell, spawned("<gated>"), move |_, _| {
            let _ = gate_rx.recv();
            Ok(ValClos::UNIT)
        })
        .unwrap();
        child_slot = Some(child);
        panic!("gather body exploded");
    }));
    assert!(unwind.is_err());

    let child = child_slot.expect("child was spawned before body panic");
    assert_eq!(child.sample(), Sample::Stopping);
    assert!(child.home.is_cancelled());

    gate.release();
    wait_ended(&child);
    assert_eq!(child.sample(), Sample::Consumed);
}

/// Handle completion (`CompletionPermit::finish`) happens before deferred sink
/// delivery and outside `HandleInner`'s mutex: a panicking `DeferredSink`
/// cannot poison the handle, and a blocked `DeferredSink` cannot delay `Ready`
/// or `await`.
#[test]
fn deferred_sink_panic_or_blocking_does_not_affect_handle_completion() {
    struct PanickingDeferred;
    impl DeferredSink for PanickingDeferred {
        fn deliver(&self, _batch: Vec<FOValue>) {
            panic!("deferred sink exploded");
        }
    }

    let mut shell = crate::test_helper::core_shell();
    let mut m = Mooring::adrift();
    m.deferred = Some(Arc::new(PanickingDeferred));
    let handle = spawn_child(&m, &mut shell, spawned("<ok>"), |_, _| Ok(ValClos::int(99))).unwrap();
    assert_eq!(
        await_handle(&handle, "await", &mut shell).expect("handle settles despite sink panic"),
        ValClos::int(99)
    );
    assert_eq!(handle.sample(), Sample::Consumed);

    struct BlockingDeferred {
        entered_tx: Mutex<Option<mpsc::Sender<()>>>,
        release_rx: Mutex<mpsc::Receiver<()>>,
    }
    impl DeferredSink for BlockingDeferred {
        fn deliver(&self, _batch: Vec<FOValue>) {
            let tx = self.entered_tx.lock().unwrap().take();
            if let Some(tx) = tx {
                let _ = tx.send(());
            }
            let _ = self.release_rx.lock().unwrap().recv();
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (mut release_guard, release_rx) = GateGuard::new();
    let mut m_block = Mooring::adrift();
    m_block.deferred = Some(Arc::new(BlockingDeferred {
        entered_tx: Mutex::new(Some(entered_tx)),
        release_rx: Mutex::new(release_rx),
    }));

    let gated_sink_handle = spawn_child(&m_block, &mut shell, spawned("<fast>"), |_, _| {
        Ok(ValClos::int(77))
    })
    .unwrap();
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("worker enters DeferredSink::deliver");

    // Even while `deliver` is blocked, the handle is already `Ready` and can be
    // awaited to `Consumed`.
    assert_eq!(gated_sink_handle.sample(), Sample::Ready(()));
    assert_eq!(
        await_handle(&gated_sink_handle, "await", &mut shell)
            .expect("await succeeds while sink blocked"),
        ValClos::int(77)
    );
    assert_eq!(gated_sink_handle.sample(), Sample::Consumed);

    release_guard.release();
}

/// Unterminated `watch` lines on both stdout and stderr are flushed even when
/// the watched body panics or when joining a child at worker exit panics.
#[test]
fn watch_flushes_partial_lines_on_body_panic_and_child_join_panic() {
    // 1. Body panics after writing unterminated stdout and stderr bytes.
    {
        let mut shell = crate::test_helper::core_shell();
        let batches = Arc::new(Mutex::new(Vec::new()));
        let mut m = Mooring::adrift();
        m.deferred = Some(Arc::new(RecDeferred(batches.clone())));
        let birth = Birth::Watch {
            label: "job".into(),
        };
        let _handle = spawn_child(&m, &mut shell, birth, |_, child| {
            child.write_stdout(b"partial-out").unwrap();
            child.write_stderr(b"partial-err").unwrap();
            panic!("body exploded");
        })
        .unwrap();

        assert!(within(5, || {
            batches
                .lock()
                .unwrap()
                .iter()
                .flatten()
                .any(|ev| crate::shell::runtime::DoneEvent::from_surface(ev).is_some())
        }));

        let got = batches.lock().unwrap().clone();
        let watch_lines: Vec<(String, String)> = got
            .iter()
            .flatten()
            .filter_map(WatchEvent::from_surface)
            .map(|w| (w.label, w.line))
            .collect();
        assert_eq!(
            watch_lines,
            vec![
                ("job".to_string(), "partial-out".to_string()),
                ("job:err".to_string(), "partial-err".to_string()),
            ]
        );
        let done = got
            .iter()
            .flatten()
            .find_map(crate::shell::runtime::DoneEvent::from_surface)
            .expect("trailing DoneEvent");
        assert_eq!(
            done.outcome,
            crate::shell::runtime::Done::Panic("body exploded".into())
        );
    }

    // 2. Child join panics during `exit_brood` after the parent wrote a partial line.
    {
        let mut shell = crate::test_helper::core_shell();
        let batches = Arc::new(Mutex::new(Vec::new()));
        let mut m = Mooring::adrift();
        m.deferred = Some(Arc::new(RecDeferred(batches.clone())));
        let birth = Birth::Watch {
            label: "parent".into(),
        };
        let _handle = spawn_child(&m, &mut shell, birth, |mooring, child| {
            child.write_stdout(b"parent-partial").unwrap();
            let c = spawn_child(mooring, child, spawned("<boom-child>"), |_, _| {
                panic!("child exploded")
            })?;
            wait_settled(&c);
            Ok(ValClos::UNIT)
        })
        .unwrap();

        assert!(within(5, || {
            batches
                .lock()
                .unwrap()
                .iter()
                .flatten()
                .any(|ev| crate::shell::runtime::DoneEvent::from_surface(ev).is_some())
        }));

        let got = batches.lock().unwrap().clone();
        let watch_lines: Vec<(String, String)> = got
            .iter()
            .flatten()
            .filter_map(WatchEvent::from_surface)
            .map(|w| (w.label, w.line))
            .collect();
        assert_eq!(
            watch_lines,
            vec![("parent".to_string(), "parent-partial".to_string())]
        );
        let done = got
            .iter()
            .flatten()
            .find_map(crate::shell::runtime::DoneEvent::from_surface)
            .expect("trailing DoneEvent");
        assert!(
            matches!(&done.outcome, crate::shell::runtime::Done::Panic(msg) if msg.contains("child exploded")),
            "unexpected done outcome: {:?}",
            done.outcome
        );
    }
}

/// Watch flush isolation, deterministic panic precedence
/// (`computation > stdout flush > stderr flush`), and no duplicate or trailing
/// flush when a whole-line callback panics mid-write.
#[test]
fn watch_flush_panic_isolation_and_precedence_and_no_duplicate_flush() {
    struct SelectivePanicSink {
        seen_watch: Mutex<Vec<(String, String)>>,
        dones: Mutex<Vec<crate::shell::runtime::DoneEvent>>,
        panic_on_stdout: Option<&'static str>,
        panic_on_stderr: Option<&'static str>,
    }

    impl DeferredSink for SelectivePanicSink {
        fn deliver(&self, batch: Vec<FOValue>) {
            for ev in &batch {
                if let Some(w) = WatchEvent::from_surface(ev) {
                    self.seen_watch
                        .lock()
                        .unwrap()
                        .push((w.label.clone(), w.line.clone()));
                    if w.label == "job"
                        && let Some(msg) = self.panic_on_stdout
                    {
                        panic!("{msg}");
                    }
                    if w.label == "job:err"
                        && let Some(msg) = self.panic_on_stderr
                    {
                        panic!("{msg}");
                    }
                }
                if let Some(d) = crate::shell::runtime::DoneEvent::from_surface(ev) {
                    self.dones.lock().unwrap().push(d);
                }
            }
        }
    }

    let run_case = |body_panic: Option<&'static str>,
                    panic_on_stdout: Option<&'static str>,
                    panic_on_stderr: Option<&'static str>| {
        let mut shell = crate::test_helper::core_shell();
        let sink = Arc::new(SelectivePanicSink {
            seen_watch: Mutex::new(Vec::new()),
            dones: Mutex::new(Vec::new()),
            panic_on_stdout,
            panic_on_stderr,
        });
        let mut m = Mooring::adrift();
        m.deferred = Some(sink.clone());
        let birth = Birth::Watch {
            label: "job".into(),
        };
        let handle = spawn_child(&m, &mut shell, birth, move |_, child| {
            child.write_stdout(b"out-part").unwrap();
            child.write_stderr(b"err-part").unwrap();
            if let Some(msg) = body_panic {
                panic!("{msg}");
            }
            Ok(ValClos::UNIT)
        })
        .unwrap();

        assert!(within(5, || !sink.dones.lock().unwrap().is_empty()));
        wait_settled(&handle);
        let end = match handle.snapshot(|c| c.end.clone()).state {
            Sample::Ready(end) => end,
            other => panic!("expected Ready handle, got {other:?}"),
        };
        let seen = sink.seen_watch.lock().unwrap().clone();
        let done = sink.dones.lock().unwrap().pop().unwrap();
        (end, seen, done)
    };

    // Case 1: computation panic beats both stdout and stderr flush panics, and
    // stdout flush panic does not skip stderr flush.
    let (end1, seen1, done1) = run_case(
        Some("comp-panic"),
        Some("stdout-flush-panic"),
        Some("stderr-flush-panic"),
    );
    assert_eq!(
        seen1,
        vec![
            ("job".to_string(), "out-part".to_string()),
            ("job:err".to_string(), "err-part".to_string()),
        ],
        "panicking stdout flush must not skip stderr partial-line flush"
    );
    assert!(matches!(end1, End::Panic(ref s) if s == "comp-panic"));
    assert_eq!(
        done1.outcome,
        crate::shell::runtime::Done::Panic("comp-panic".into())
    );

    // Case 2: when the computation succeeds, stdout flush panic beats stderr flush panic.
    let (end2, seen2, done2) =
        run_case(None, Some("stdout-flush-panic"), Some("stderr-flush-panic"));
    assert_eq!(seen2.len(), 2);
    assert!(matches!(end2, End::Panic(ref s) if s == "stdout-flush-panic"));
    assert_eq!(
        done2.outcome,
        crate::shell::runtime::Done::Panic("stdout-flush-panic".into())
    );

    // Case 3: when computation and stdout flush succeed, stderr flush panic surfaces.
    let (end3, seen3, done3) = run_case(None, None, Some("stderr-flush-panic"));
    assert_eq!(seen3.len(), 2);
    assert!(matches!(end3, End::Panic(ref s) if s == "stderr-flush-panic"));
    assert_eq!(
        done3.outcome,
        crate::shell::runtime::Done::Panic("stderr-flush-panic".into())
    );

    // Case 4: a panicking whole-line callback during `write_stdout(b"a\nb\nc")`
    // drains the buffer before invoking the callback, so `"a"` is not retried
    // and `"b\nc"` is not flushed during post-body finalization.
    let mut shell = crate::test_helper::core_shell();
    let sink = Arc::new(SelectivePanicSink {
        seen_watch: Mutex::new(Vec::new()),
        dones: Mutex::new(Vec::new()),
        panic_on_stdout: Some("line-callback-panic"),
        panic_on_stderr: None,
    });
    let mut m = Mooring::adrift();
    m.deferred = Some(sink.clone());
    let birth = Birth::Watch {
        label: "job".into(),
    };
    let handle = spawn_child(&m, &mut shell, birth, |_, child| {
        child.write_stdout(b"a\nb\nc").unwrap();
        Ok(ValClos::UNIT)
    })
    .unwrap();
    assert!(within(5, || !sink.dones.lock().unwrap().is_empty()));
    wait_settled(&handle);
    assert_eq!(
        *sink.seen_watch.lock().unwrap(),
        vec![("job".to_string(), "a".to_string())],
        "whole-line panic on `a` must not retry `a` or flush `b`/`c`"
    );
}

/// `spawn_child` on a closed brood refuses the birth before any thread exists:
/// the body never runs, no row is filed, no birth or `done` is announced, and
/// the error is `<form>: the gather scope is closed`.
#[test]
fn a_birth_into_a_closed_brood_runs_nothing() {
    for (birth, title) in [
        (spawned("<late-spawn>"), "<late-spawn>"),
        (
            Birth::Watch {
                label: "late-watch".into(),
            },
            "late-watch",
        ),
    ] {
        let mut shell = crate::test_helper::core_shell();
        let owner = BroodGuard::new(BroodOwner::Gather);
        owner.close();
        shell.local.cradle = Cradle::owning(shell.scope.clone(), owner.brood());

        let batches = Arc::new(Mutex::new(Vec::new()));
        let mut m = Mooring::adrift();
        m.deferred = Some(Arc::new(RecDeferred(batches.clone())));
        let trail_scope = shell
            .local
            .audit
            .open(crate::shell::runtime::CapturePolicy::default());

        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        let res = spawn_child(&m, &mut shell, birth, move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Ok(ValClos::UNIT)
        });
        let Break::Error(err) = res.expect_err("closed brood must refuse birth") else {
            panic!("expected Break::Error");
        };
        assert_eq!(
            err.reason,
            Reason::State(Box::new(StateFailure::GatherClosed))
        );
        assert_eq!(err.hints(), []);
        assert!(
            err.reason
                .advice()
                .join("\n")
                .contains("no worker was started")
        );

        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!ran.load(Ordering::SeqCst), "a refused birth ran its body");
        assert!(
            shell
                .workers()
                .iter()
                .all(|entry| entry.handle.title != title),
            "a refused birth left a registry row"
        );

        let observations = shell.local.audit.close(trail_scope);
        let has_birth = observations
            .iter()
            .any(|o| matches!(o.what, crate::fact::Observed::Worker { .. }));
        assert!(!has_birth, "closed-brood birth is not session-owned");
        assert!(
            batches.lock().unwrap().is_empty(),
            "closed-brood birth emits no deferred DoneEvent"
        );
    }
}

/// A worker's row is filed before its thread starts, so each body finds its
/// own title in the registry.
#[test]
fn a_worker_finds_its_own_row() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let handles: Vec<_> = (0..200)
        .map(|i| {
            let title = format!("worker-{i}");
            let own = title.clone();
            spawn_child(&m, &mut shell, spawned(&title), move |_, child| {
                let found = child
                    .workers()
                    .iter()
                    .any(|entry| entry.handle.title == own);
                Ok(ValClos::bool(found))
            })
            .unwrap()
        })
        .collect();
    for handle in &handles {
        let found = await_handle(handle, "await", &mut shell).unwrap();
        assert_eq!(
            found,
            ValClos::bool(true),
            "{} missed its row",
            handle.title
        );
    }
}

/// Both `exit_brood` on a halting body and `builtin_race` wait for children
/// that were already `Stopping` before the halt or race drain began.
#[test]
fn exit_brood_and_race_wait_for_already_stopping_children() {
    let slow_body = |_: &Mooring, child: &mut Shell| loop {
        if let Err(stop) = child.poll() {
            std::thread::sleep(std::time::Duration::from_millis(80));
            return Err(stop);
        }
        std::thread::yield_now();
    };

    // 1. `exit_brood` on a halting gather body waits for a pre-cancelled child.
    {
        let mut shell = crate::test_helper::core_shell();
        let owner = BroodGuard::new(BroodOwner::Gather);
        shell.local.cradle = Cradle::owning(shell.scope.clone(), owner.brood());
        let child =
            spawn_child(&Mooring::adrift(), &mut shell, spawned("<slow>"), slow_body).unwrap();
        builtin_cancel(&[ValClos::handle(child.clone())]).unwrap();
        assert_eq!(child.sample(), Sample::Stopping);

        let err = exit_brood(
            &owner,
            Err(Error::new(crate::fact::Reason::raised("gather halted")).into()),
            std::time::Duration::from_secs(5),
            &mut shell,
        )
        .expect_err("halt propagates");
        assert_eq!(status(err), 1);
        assert!(
            child.sample().has_ended(),
            "exit_brood on halt must drain an already-stopping child"
        );
    }

    // 2. `builtin_race` waits for an already-stopping handle in its input list.
    {
        let mut shell = crate::test_helper::core_shell();
        let mut m = Mooring::adrift();
        m.cleanup_grace = std::time::Duration::from_secs(5);
        let slow = spawn_child(&m, &mut shell, spawned("<slow-race>"), slow_body).unwrap();
        builtin_cancel(&[ValClos::handle(slow.clone())]).unwrap();
        assert_eq!(slow.sample(), Sample::Stopping);

        let winner =
            spawn_child(&m, &mut shell, spawned("<win>"), |_, _| Ok(ValClos::int(5))).unwrap();
        let args = [ValClos::list(vec![
            ValClos::handle(slow.clone()),
            ValClos::handle(winner),
        ])];
        assert_eq!(
            builtin_race(&args, &m, &mut shell).expect("winner wins"),
            ValClos::int(5)
        );
        assert!(
            slow.sample().has_ended(),
            "race must drain an already-stopping handle before returning"
        );
    }
}

/// A non-cooperative gated worker that outlives a short cleanup grace remains
/// visible in `workers` as `stopping` and continues to hold its admission seat
/// until its gate is released and it reaches `Consumed`.
#[test]
fn non_cooperative_worker_outliving_grace_stays_stopping_and_consumes_cap() {
    let mut shell = crate::test_helper::core_shell();
    let mut m = Mooring::adrift();
    m.worker_cap = Some(2);
    m.cleanup_grace = std::time::Duration::from_millis(20);

    let winner = spawn_child(&m, &mut shell, spawned("<winner>"), |_, _| {
        Ok(ValClos::int(1))
    })
    .unwrap();
    let (mut gate, gate_rx) = GateGuard::new();
    let stubborn = spawn_child(&m, &mut shell, spawned("<stubborn>"), move |_, _| {
        let _ = gate_rx.recv();
        Ok(ValClos::UNIT)
    })
    .unwrap();

    let args = [ValClos::list(vec![
        ValClos::handle(winner),
        ValClos::handle(stubborn.clone()),
    ])];
    assert_eq!(
        builtin_race(&args, &m, &mut shell).expect("winner finishes"),
        ValClos::int(1)
    );

    // `stubborn` ignored cancellation past the 20ms grace, so it is still
    // `Stopping`, listed in `workers`, and holding a seat in the registry.
    assert_eq!(stubborn.sample(), Sample::Stopping);
    assert_eq!(shell.session.workers.count(), 1);
    let workers = builtin_workers(&shell);
    let View::List(listed) = workers.view() else {
        panic!("expected list from builtin_workers");
    };
    assert_eq!(listed.len(), 1);
    let row = listed.iter().next().unwrap();
    assert_eq!(
        expect_map(row).get("state").map(VClosRef::into_owned),
        Some(ValClos::variant("stopping", None))
    );

    m.worker_cap = Some(1);
    assert!(
        spawn_child(&m, &mut shell, spawned("<blocked-by-stopping>"), |_, _| Ok(
            ValClos::UNIT
        ))
        .is_err(),
        "a stubborn stopping worker must still count against worker_cap"
    );

    gate.release();
    wait_ended(&stubborn);
    assert_eq!(stubborn.sample(), Sample::Consumed);
    assert_eq!(shell.session.workers.count(), 0);
    spawn_child(&m, &mut shell, spawned("<admitted-after-end>"), |_, _| {
        Ok(ValClos::UNIT)
    })
    .expect("seat is freed once the stopping worker finishes");
}

/// A pending cancel on the foreground shell's scope takes precedence over an
/// already-`Ready` handle in `await`, `first-settled`, and `race`.
#[test]
fn pending_foreground_cancel_beats_already_ready_result() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();
    let h_await = spawn_child(&m, &mut shell, spawned("<a>"), |_, _| Ok(ValClos::int(1))).unwrap();
    let h_first = spawn_child(&m, &mut shell, spawned("<f>"), |_, _| Ok(ValClos::int(2))).unwrap();
    let h_race = spawn_child(&m, &mut shell, spawned("<r>"), |_, _| Ok(ValClos::int(3))).unwrap();
    wait_settled(&h_await);
    wait_settled(&h_first);
    wait_settled(&h_race);

    let foreground = Mooring::adrift();
    shell.scope = Scope::clone(&foreground.home);
    foreground.home.cancel(CancelCause::Interrupted);

    let err_await = await_handle(&h_await, "await", &mut shell)
        .expect_err("cancelled foreground must beat ready await");
    assert!(matches!(
        err_await,
        Break::Escape(Escape::Stopped(Stop {
            cause: CancelCause::Interrupted,
            ..
        }))
    ));
    assert_eq!(
        h_await.sample(),
        Sample::Ready(()),
        "interrupted await must not claim the ready handle"
    );

    let err_first = builtin_first_settled(
        &[ValClos::list(vec![ValClos::handle(h_first.clone())])],
        &shell,
    )
    .expect_err("cancelled foreground must beat ready first-settled");
    assert!(matches!(
        err_first,
        Break::Escape(Escape::Stopped(Stop {
            cause: CancelCause::Interrupted,
            ..
        }))
    ));
    assert_eq!(
        h_first.sample(),
        Sample::Ready(()),
        "interrupted first-settled must not claim the ready handle"
    );

    let err_race = builtin_race(
        &[ValClos::list(vec![ValClos::handle(h_race.clone())])],
        &m,
        &mut shell,
    )
    .expect_err("cancelled foreground must beat ready race");
    assert!(matches!(
        err_race,
        Break::Escape(Escape::Stopped(Stop {
            cause: CancelCause::Interrupted,
            ..
        }))
    ));
    assert_eq!(
        h_race.sample(),
        Sample::Consumed,
        "interrupted race still claims and drains its handles"
    );
}

/// `is-done` returns `false` on `running` and `stopping`, `true` on `ready` and
/// `consumed`, and never claims the handle or re-raises a `ready` worker's
/// panic or `exit`.
#[test]
fn is_done_reports_terminal_states_without_claiming_or_reraising() {
    let mut shell = crate::test_helper::core_shell();
    let m = Mooring::adrift();

    // `running` -> false, `ready` -> true, `consumed` -> true.
    let (mut gate, gate_rx) = GateGuard::new();
    let h = spawn_child(&m, &mut shell, spawned("<run>"), move |_, _| {
        let _ = gate_rx.recv();
        Ok(ValClos::int(10))
    })
    .unwrap();
    let arg = [ValClos::handle(h.clone())];
    assert_eq!(builtin_is_done(&arg).unwrap(), ValClos::bool(false));

    gate.release();
    wait_settled(&h);
    assert_eq!(builtin_is_done(&arg).unwrap(), ValClos::bool(true));
    assert_eq!(h.sample(), Sample::Ready(()), "is-done must not claim");

    assert_eq!(
        await_handle(&h, "await", &mut shell).unwrap(),
        ValClos::int(10)
    );
    assert_eq!(h.sample(), Sample::Consumed);
    assert_eq!(builtin_is_done(&arg).unwrap(), ValClos::bool(true));

    // `stopping` -> false, then `consumed` -> true once ended.
    let (mut stop_gate, stop_rx) = GateGuard::new();
    let stopping = spawn_child(&m, &mut shell, spawned("<stopping>"), move |_, _| {
        let _ = stop_rx.recv();
        Ok(ValClos::UNIT)
    })
    .unwrap();
    let stopping_arg = [ValClos::handle(stopping.clone())];
    builtin_cancel(&stopping_arg).unwrap();
    assert_eq!(stopping.sample(), Sample::Stopping);
    assert_eq!(
        builtin_is_done(&stopping_arg).unwrap(),
        ValClos::bool(false)
    );

    stop_gate.release();
    wait_ended(&stopping);
    assert_eq!(stopping.sample(), Sample::Consumed);
    assert_eq!(builtin_is_done(&stopping_arg).unwrap(), ValClos::bool(true));

    // A panicked `ready` handle and an exited `ready` handle both report `true`
    // without re-raising or claiming.
    let panicked = handle_with_panicked_worker(b"out", b"err");
    assert_eq!(
        builtin_is_done(&[ValClos::handle(panicked.clone())]).unwrap(),
        ValClos::bool(true)
    );
    assert_eq!(panicked.sample(), Sample::Ready(()));

    let exited = exiting_worker(&mut shell);
    assert_eq!(
        builtin_is_done(&[ValClos::handle(exited.clone())]).unwrap(),
        ValClos::bool(true)
    );
    assert_eq!(exited.sample(), Sample::Ready(()));
}

/// If a handle inside prelude `par` is claimed before `_raise-if-failed`
/// inspects it, `par` fails with `par: this worker's result was already claimed`.
#[test]
fn par_surfaces_outside_claim_with_par_prefix() {
    fn claim_and_pick_zero(
        args: &[ValClos],
        _mooring: &Mooring,
        _shell: &mut Shell,
    ) -> Settled<ValClos> {
        let list = args[0].as_list("first-settled")?;
        let first = list.iter().next().expect("non-empty handle list");
        let h = first.expect_handle("first-settled")?;
        h.claim_and_stop();
        Ok(ValClos::int(0))
    }

    let mut shell = crate::Shell::root(
        crate::shell::boot::boot_runtime(
            crate::io::terminal::TerminalState::default(),
            crate::shell::boot::BakedPrelude::runtime(),
            &crate::HostSurface::default(),
        )
        .expect("a test host resolves its baseline")
        .into(),
        crate::test_helper::process_cwd(),
    );
    let override_entry = BuiltinEntry::new(
        "first-settled".into(),
        crate::typecheck::builtins::scheme::first_settled,
        "test override",
        BuiltinBody::Static(claim_and_pick_zero),
    );
    Arc::make_mut(&mut Arc::make_mut(&mut shell.session.runtime).sig).install_natives([(
        "first-settled".to_string(),
        ValClos::builtin(Arc::new(override_entry)),
    )]);

    let (ended, _) = run_captured(&mut shell, "par { |x| return $x } [1] 1", None);
    let Break::Error(err) = ended.expect_err("claimed child must fail par") else {
        panic!("expected Break::Error");
    };
    assert_eq!(
        err.reason,
        Reason::raised("par: this worker's result was already claimed")
    );
}

/// A `Stopping` worker is never stamped or reaped by retention, and its `Ready`
/// child is likewise exempt while the parent remains `Stopping`.
#[test]
fn stopping_worker_is_exempt_from_retention_and_spares_its_ready_child() {
    let mut shell = crate::test_helper::core_shell();
    shell.arm_worker_retention(1);
    let (inner_tx, inner_rx) = mpsc::channel();
    let (mut gate, gate_rx) = GateGuard::new();

    let outer = spawn_child(
        &Mooring::adrift(),
        &mut shell,
        spawned("<outer>"),
        move |mooring, child| {
            let inner = spawn_child(mooring, child, spawned("<inner>"), |_, _| {
                Ok(ValClos::int(2))
            })?;
            inner_tx.send(inner).unwrap();
            let _ = gate_rx.recv();
            Ok(ValClos::UNIT)
        },
    )
    .unwrap();
    let inner = inner_rx.recv().unwrap();
    wait_settled(&inner);

    // Cancel `outer` while it is still gated so its state is `Stopping`.
    builtin_cancel(&[ValClos::handle(outer.clone())]).unwrap();
    assert_eq!(outer.sample(), Sample::Stopping);
    assert_eq!(inner.sample(), Sample::Ready(()));

    for _ in 0..3 {
        tick(&shell, 5);
        shell.session.workers.sweep_retention();
    }
    let snapshot = shell.session.workers.snapshot();
    assert_eq!(
        snapshot.len(),
        2,
        "neither the stopping parent nor its ready child may be reaped"
    );
    assert!(snapshot.iter().all(|e| e.settled_epoch.is_none()));
    assert_eq!(shell.take_worker_reap_notices().len(), 0);

    gate.release();
    wait_ended(&outer);
    wait_ended(&inner);
    assert_eq!(shell.session.workers.count(), 0);
    assert_eq!(shell.take_worker_reap_notices().len(), 0);
}

#[test]
fn legible_title_shape_uses_the_canonical_found_preview() {
    let value = ValClos::int(7);
    let Err(Break::Error(error)) = legible_title(&value, "detach") else {
        panic!("title shape")
    };
    let Reason::Invalid(failure) = &error.reason else {
        panic!("invalid title")
    };
    assert_eq!(failure.operation, "detach");
    assert_eq!(
        failure.cause,
        InvalidCause::Shape(crate::fact::ShapeFailure {
            expected: crate::fact::Expected::Shape(crate::fact::ValueShape::String),
            found: value.found(),
        })
    );
    assert_eq!(error.hints(), []);
    assert_eq!(
        legible_title(&ValClos::string("  build the docs  "), "spawn").unwrap(),
        "build the docs"
    );
}

#[test]
fn typed_worker_io_reason_survives_done_poll_and_await_with_report_fields_separate() {
    use crate::fact::{Done, IoLeaf, IoOperation, IoSubject, StandardStream};
    let mut shell = crate::test_helper::core_shell();
    let batches = Arc::new(Mutex::new(Vec::new()));
    let mut mooring = Mooring::adrift();
    mooring.deferred = Some(Arc::new(RecDeferred(batches.clone())));
    let error = Error::io(
        IoOperation::Write,
        IoSubject::Stream(StandardStream::Stdout),
        &std::io::Error::from(crate::sync::Torn),
    )
    .with_context("worker output")
    .with_hint("check this session's output destination");
    let reason = error.reason.clone();
    let handle = spawn_child(&mooring, &mut shell, spawned("torn output"), move |_, _| {
        Err(error.into())
    })
    .unwrap();
    wait_settled(&handle);
    let polled = builtin_poll(&[ValClos::handle(handle.clone())], &shell).unwrap();
    let ready = expect_variant(&polled, "ready");
    let outcome = expect_map(ready).get("outcome").unwrap();
    let record = <crate::fact::ErrorRecord as crate::data::datum::Datum>::decode(
        &FOValue::try_from(expect_variant(outcome, "err")).expect("data"),
    )
    .expect("a polled failure is an error record");
    assert_eq!(record.message, reason.describe());
    assert_eq!(record.status, reason.failure_code());
    let done = wait_for_batch(&batches)
        .into_iter()
        .flatten()
        .find_map(|event| crate::shell::runtime::DoneEvent::from_surface(&event))
        .expect("done");
    let Done::Err(done_record) = done.outcome else {
        panic!("typed worker failure")
    };
    assert_eq!(done_record, record);
    let Break::Error(awaited) = await_handle(&handle, "await", &mut shell).unwrap_err() else {
        panic!("worker I/O failure")
    };
    assert_eq!(awaited.reason, reason);
    assert_eq!(awaited.context(), Some("worker output"));
    assert_eq!(
        awaited.hints(),
        &[Box::<str>::from("check this session's output destination")]
    );
    assert!(matches!(awaited.reason, Reason::Io(ref io) if *io.cause.leaf == IoLeaf::Torn));
    assert_eq!(awaited.fact(&shell).record(), record);
}
