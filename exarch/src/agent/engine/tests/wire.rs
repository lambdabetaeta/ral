use super::super::*;
use crate::agent::enquiry::Dispatch;
use crate::agent::{Agent, Factory as _};
use crate::record::{Control, PostId, Record, Sender};
use crate::test_helper::{FakeFactory, Guest};
use ral_core::carrier::Host;
use ral_core::error::Error;
use ral_core::process::{CancelCause, SessionScope};
use ral_core::protocol::{Ending, Ran, Report};
use std::time::Duration;

fn wire_engine() -> Engine {
    let (spec, session) = crate::boot::test_attach();
    crate::agent::location::attach(
        FakeFactory::new(Guest::Spawns).engine(None).unwrap(),
        ral_core::protocol::Attach::fresh(spec, session),
        None,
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

const WAIT: Duration = Duration::from_secs(10);

fn report(
    engine: &Engine,
    source: &str,
    host: &mut dyn Host,
    within: Option<&ral_core::process::Scope>,
) -> Report {
    let origin = ral_core::source::SourceOrigin::named("<test>");
    let run = ral_core::protocol::Run::captured(source, origin);
    ral_core::carrier::dispatch_to_report(engine.transport(), run, host, within)
        .expect("the engine answers the dispatch")
}

/// A run which must end well.
fn dispatched(engine: &Engine, source: &str, host: &mut dyn Host) {
    let report = report(engine, source, host, None);
    assert!(
        matches!(
            report,
            Report::Ran(Ran {
                ending: Ending::Ok(_),
                ..
            })
        ),
        "{source}: {report:?}"
    );
}

#[test]
fn wire_engine_run_round_trips_and_surfaces_a_value() {
    let engine = wire_engine();
    let mut surfaced = Vec::new();
    let mut host = SurfaceHost(|value: &FOValue| surfaced.push(value.clone()));
    dispatched(&engine, "exarch-surface `ping", &mut host);
    let ping = ral_core::data::datum::tag("ping", None);
    assert!(surfaced.contains(&ping), "{surfaced:?}");
    engine
        .end(&SessionScope::default())
        .expect("the reaper certifies retirement");
}

#[test]
fn wire_engine_enquiry_is_answered_through_the_drain_loop() {
    let engine = wire_engine();
    let mut parent = Agent::for_test("system").unwrap();
    let exchange = SessionScope::default();
    let mut host = Dispatch::new(&mut parent.body, &parent.mailbox, &parent.fleet, &exchange);
    dispatched(&engine, "exarch-agents `list", &mut host);
    engine
        .end(&SessionScope::default())
        .expect("the reaper certifies retirement");
}

/// A deferred worker batch crosses the wire with no dispatch in flight: the
/// worker waits for a file made only once its run has returned.
#[test]
fn wire_engine_install_deferred_installs_the_sink_for_a_settled_spawn_worker() {
    let engine = wire_engine();
    let owner = Agent::for_test("system").unwrap();
    engine.install(owner.address(), owner.generation());
    let dir = crate::agent::testkit::tmp("wire-deferred");
    let gate = dir.path().join("gate");
    let wait = format!(
        "let h = spawn {{ /bin/sh -c 'n=0; while [ ! -e \"$0\" ] && [ $n -lt 500 ]; do n=$((n+1)); sleep 0.02; done' {} }}",
        ral_core::syntax::quote_word(&ral_core::path::shown(&gate))
    );
    dispatched(&engine, &wait, &mut ());
    assert_eq!(owner.address().queued_posts(), []);
    std::fs::write(&gate, "").unwrap();
    let posted = || owner.address().queued_posts().first().copied();
    let posted = ral_core::test_helper::eventually(WAIT, posted).expect("the batch arrives");
    let done = |slice: &crate::record::Commit| {
        PostId::of(slice) == posted
            && matches!(slice.records().first.value(),
                Record::Control(Control::Posted(post)) if post.sender == Sender::Surface)
    };
    assert!(crate::bus::commits(owner.seam()).iter().any(done));
    engine
        .end(&SessionScope::default())
        .expect("the reaper certifies retirement");
}

#[test]
fn cancelled_within_settles_an_in_flight_wire_run_promptly() {
    let engine = wire_engine();
    let within = SessionScope::default().child();
    let started = std::time::Instant::now();
    let mut host = SurfaceHost(|value: &FOValue| {
        if *value == ral_core::data::datum::tag("running", None) {
            within.cancel(CancelCause::Cancelled);
        }
    });
    let source = "exarch-surface `running\n/bin/sleep 30";
    let report = report(&engine, source, &mut host, Some(&within));
    assert!(
        matches!(
            report,
            Report::Ran(Ran {
                ending: Ending::Stopped(CancelCause::Cancelled),
                ..
            })
        ),
        "{report:?}"
    );
    assert!(started.elapsed() < WAIT, "well before the sleep would end");
    engine
        .end(&SessionScope::default())
        .expect("the reaper certifies retirement");
}
