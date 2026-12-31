use super::super::*;
use crate::agent::{Agent, Factory as _};
use crate::record::{Control, PostId, Record, Sender};
use crate::test_helper::{FakeFactory, Guest};
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::error::Error;
use ral_core::process::{CancelCause, Scope, SessionScope};
use ral_core::protocol::{Ending, Origin, Report, RunResult};
use ral_core::shell::runtime::{EventSink, SurfaceSink, Surfaced};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn socket_engine() -> Engine {
    FakeFactory::new([Guest::Spawns])
        .make(
            Origin::Fresh(crate::boot::test_session()),
            &SessionScope::default(),
        )
        .expect("a freshly spawned engine attaches")
}

/// Hears a run with `F`.
struct SurfaceHost(SurfaceSink);

struct Hears<F>(F);

impl<F: Fn(Surfaced) + Send + Sync> EventSink for Hears<F> {
    fn emit(&self, val: Surfaced, _scope: &Scope) {
        (self.0)(val);
    }
}

fn surface_host(hears: impl Fn(Surfaced) + Send + Sync + 'static) -> SurfaceHost {
    SurfaceHost(Arc::new(Hears(hears)))
}

impl Host for SurfaceHost {
    fn listener(&self) -> SurfaceSink {
        self.0.clone()
    }
    fn enquire(&mut self, _req: FOValue, _scope: &Scope) -> Result<FOValue, Error> {
        unreachable!("this run raises no enquiry")
    }
}

const WAIT: Duration = Duration::from_secs(10);

fn report(engine: &Engine, source: &str, host: &mut dyn Host, within: &Scope) -> Report {
    let origin = ral_core::source::SourceOrigin::named("<test>");
    let run = ral_core::protocol::Run::captured(source, origin);
    ral_core::carrier::dispatch_to_report(engine.transport(), run, host, within)
        .expect("the engine answers the dispatch")
}

/// A run which must end well.
fn dispatched(engine: &Engine, source: &str, host: &mut dyn Host) {
    let report = report(engine, source, host, &SessionScope::default());
    assert!(
        matches!(
            report,
            Report::Ran(RunResult {
                ending: Ending::Ok(_),
                ..
            })
        ),
        "{source}: {report:?}"
    );
}

#[test]
fn socket_engine_run_round_trips_and_surfaces_a_value() {
    let engine = socket_engine();
    let surfaced = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&surfaced);
    let mut host = surface_host(move |value| heard.lock().unwrap().push(value));
    dispatched(&engine, "exarch-surface `ping", &mut host);
    let ping = Surfaced::Script(ral_core::data::datum::tag("ping", None));
    let surfaced = surfaced.lock().unwrap().clone();
    assert!(surfaced.contains(&ping), "{surfaced:?}");
    engine
        .end(&SessionScope::default())
        .expect("the reaper certifies retirement");
}

/// A loose worker's end is sent with no dispatch in flight: the
/// worker waits for a file made only once its run has returned.
#[test]
fn a_settled_worker_delivers_to_the_installed_session_host() {
    let engine = socket_engine();
    let owner = Agent::for_test("system").unwrap();
    engine.install(owner.address(), owner.generation(), &owner.fleet);
    let dir = crate::agent::testkit::tmp("socket-deferred");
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
    assert!(crate::exarchate::commits(owner.emitter()).iter().any(done));
    engine
        .end(&SessionScope::default())
        .expect("the reaper certifies retirement");
}

#[test]
fn cancelled_within_settles_an_in_flight_socket_run_promptly() {
    let engine = socket_engine();
    let within = SessionScope::default().child();
    let started = std::time::Instant::now();
    let stop = within.clone();
    let mut host = surface_host(move |value| {
        if value == Surfaced::Script(ral_core::data::datum::tag("running", None)) {
            stop.cancel(CancelCause::Cancelled);
        }
    });
    let source = "exarch-surface `running\n/bin/sleep 30";
    let report = report(&engine, source, &mut host, &within);
    assert!(
        matches!(
            report,
            Report::Ran(RunResult {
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
