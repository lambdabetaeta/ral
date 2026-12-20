use super::super::*;
use crate::agent::enquiry::Dispatch;
use crate::agent::{Agent, Factory as _};
use crate::bus::{Admission, AgentIdentity, AgentMailbox, Input, Unit};
use crate::test_helper::{FakeFactory, Guest};
use ral_core::carrier::Host;
use ral_core::error::Error;
use ral_core::process::{CancelCause, SessionScope};
use ral_core::protocol::{Ran, Report};
use std::time::{Duration, Instant};

fn wire_engine() -> Engine {
    let (spec, session) = crate::boot::test_attach();
    crate::agent::location::attach(
        FakeFactory::new(Guest::Spawns).engine().unwrap(),
        ral_core::protocol::Attach::fresh(spec, session),
    )
    .unwrap_or_else(|unbooted| panic!("a freshly spawned engine attaches: {unbooted:?}"))
}

struct SurfaceHost<F>(F);

impl<F: FnMut(&FOValue)> Host for SurfaceHost<F> {
    fn surface(&mut self, val: &FOValue) {
        (self.0)(val);
    }
    fn enquire(&mut self, _req: FOValue) -> Result<FOValue, Error> {
        unreachable!("this run raises no enquiry")
    }
}

#[test]
fn wire_engine_run_round_trips_and_surfaces_a_value() {
    let engine = wire_engine();

    let mut surfaced = Vec::new();
    let mut host = SurfaceHost(|value: &FOValue| surfaced.push(value.clone()));
    let report = ral_core::carrier::dispatch_to_report(
        engine.transport(),
        ral_core::protocol::Run::captured(
            "exarch-surface `ping",
            ral_core::source::SourceOrigin::named("<test>"),
        ),
        &mut host,
        None,
    )
    .expect("the engine must answer the dispatch with a Report");

    assert!(
        matches!(
            report,
            Report::Ran(Ran {
                ending: ral_core::protocol::Ending::Ok(_),
                ..
            })
        ),
        "`surface \\`ping` must settle to Report::Ran {{ Ok }}, got {report:?}"
    );
    assert!(
        surfaced.contains(&ral_core::data::FOValue::Variant {
            label: "ping".into(),
            payload: None
        }),
        "the live surfaced value must reach on_surface before the Report, got {surfaced:?}"
    );

    engine.end().expect("the reaper certifies retirement");
}

/// The binding is production's exactly: `Agent::ral` hands its
/// enquiries straight to `shell_eval::run_shell`'s closure, not to the engine.
#[test]
fn wire_engine_enquiry_is_answered_through_the_drain_loop() {
    let engine = wire_engine();
    let mut parent = Agent::for_test("system").unwrap();
    let mut dispatch = Dispatch::new(&mut parent.body, parent.mailbox.address(), &parent.fleet);
    let report = crate::shell_eval::run_shell(
        engine.transport(),
        "<test>",
        "exarch-agents `list",
        10,
        &mut dispatch,
        None,
    )
    .expect("the engine must answer the dispatch with a Report");

    match report {
        Report::Ran(Ran {
            ending: ral_core::protocol::Ending::Ok(_),
            ..
        }) => {}
        other => {
            panic!(
                "`exarch-agents `list` must settle through the installed enquiries, got {other:?}"
            )
        }
    }

    engine.end().expect("the reaper certifies retirement");
}

/// A deferred worker batch crosses the wire with no dispatch in flight.
#[test]
fn wire_engine_install_deferred_installs_the_sink_for_a_settled_spawn_worker() {
    let engine = wire_engine();
    let id = crate::record::AgentId::new(0);
    let (log, control) = crate::record::AgentLog::for_test(id, "test-model").unwrap();
    let mut mailbox = AgentMailbox::new(
        AgentIdentity {
            id,
            name: "wire".into(),
            log_dir: log.dir().clone(),
            started: Instant::now(),
            parent: None,
            fuel: 0,
            home: SessionScope::default().child(),
            admission: Admission::Free,
            journal: log.seam().clone(),
            barrier: std::sync::Arc::default(),
        },
        control,
    );
    engine.install(mailbox.address(), 0);
    let report = ral_core::carrier::dispatch_to_report(
        engine.transport(),
        ral_core::protocol::Run::captured(
            "let h = spawn { /bin/sleep 1 }",
            ral_core::source::SourceOrigin::named("<test>"),
        ),
        &mut (),
        None,
    )
    .expect("the engine must answer the dispatch with a Report");
    assert!(
        matches!(
            report,
            Report::Ran(Ran {
                ending: ral_core::protocol::Ending::Ok(_),
                ..
            })
        ),
        "the spawning statement itself must settle to Report::Ran {{ Ok }}, got {report:?}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let hand = mailbox.drain();
        if let Some(unit) = hand.front() {
            assert!(
                matches!(
                    unit,
                    Unit::Input(posts) if matches!(&posts.first.1, Input::Surface { done: Some(_) })
                ),
                "the batch carries the worker's completion marker"
            );
            break;
        }
        drop(hand);
        assert!(
            Instant::now() < deadline,
            "the settled worker's batch never reached the mailbox"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    engine.end().expect("the reaper certifies retirement");
}

#[test]
fn cancelled_within_settles_an_in_flight_wire_run_promptly() {
    const WAIT: Duration = Duration::from_secs(20);
    let engine = wire_engine();
    let within = SessionScope::default().child();
    let settled = std::thread::scope(|s| {
        let (surface, values) = std::sync::mpsc::channel();
        let dispatch = s.spawn(|| {
            ral_core::carrier::dispatch_to_report(
                engine.transport(),
                ral_core::protocol::Run::captured(
                    "exarch-surface `running\n/bin/sleep 30",
                    ral_core::source::SourceOrigin::named("<test>"),
                ),
                &mut SurfaceHost(move |value: &FOValue| {
                    let _ = surface.send(value.clone());
                }),
                Some(&within),
            )
        });
        let deadline = Instant::now() + WAIT;
        let running = ral_core::data::FOValue::Variant {
            label: "running".into(),
            payload: None,
        };
        loop {
            let value = values
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("the wire dispatch never sent its start marker");
            if value == running {
                break;
            }
        }
        assert!(!dispatch.is_finished(), "the run must still be in flight");
        let started = Instant::now();
        within.cancel(CancelCause::Cancelled);
        let report = dispatch.join().expect("dispatch thread");
        (report, started.elapsed())
    });
    let (report, elapsed) = settled;

    assert!(report.is_ok(), "the engine must still answer with a Report");
    assert!(
        matches!(
            report,
            Ok(Report::Ran(Ran {
                ending: ral_core::protocol::Ending::Stopped(CancelCause::Cancelled),
                ..
            }))
        ),
        "the in-flight dispatch must report cancellation: {report:?}"
    );
    assert!(
        elapsed < WAIT,
        "cancel must settle the run well inside {WAIT:?} rather than run `/bin/sleep 30` to \
         term, took {elapsed:?}"
    );

    engine.end().expect("the reaper certifies retirement");
}
