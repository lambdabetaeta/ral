use super::*;
use crate::carrier::{Host, IdentityTransport, Transport, WireTransport, dispatch_to_report};
use crate::data::datum::untag;
use crate::host::test_support::env_guard;
use crate::path::EnginePath;
use crate::process::cancel::REQUEST_SERIAL;
use crate::process::{CancelCause, SessionScope};
use crate::protocol::channel::Liveness;
use crate::protocol::{Control, Ending, Ran};
use crate::source::SourceOrigin;
use crate::test_helper::eventually;

const WAIT: Duration = Duration::from_secs(5);

// The relay records actual host frames before the engine can answer them.
fn with_engine<R>(run: impl FnOnce(&WireTransport) -> R) -> (R, Vec<Frame>) {
    // Startup can restore HOME; exclude env mutations through engine join.
    let _env = env_guard();
    let (front, relay_front) = crate::process::cloexec_socketpair().unwrap();
    let (relay_back, back) = crate::process::cloexec_socketpair().unwrap();
    let end = relay_back.try_clone().unwrap();
    let mut from_front = WireChannel::from_stream(relay_front);
    let mut to_front = from_front.try_clone().unwrap();
    let mut from_back = WireChannel::from_stream(relay_back);
    let mut to_back = from_back.try_clone().unwrap();
    let uplink = std::thread::spawn(move || {
        let mut frames = Vec::new();
        while let Ok(Some(frame)) = from_front.read_frame() {
            frames.push(frame.clone());
            if to_back.write_frame(frame).is_err() {
                break;
            }
        }
        end.shutdown(std::net::Shutdown::Write).unwrap();
        frames
    });
    let downlink = std::thread::spawn(move || {
        while let Ok(Some(frame)) = from_back.read_frame() {
            // Hold reports across polls to expose duplicate strikes.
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
    let engine = std::thread::spawn(move || {
        engine_session(
            WireChannel::from_stream(back),
            &crate::carrier::testkit::BARE,
            HOST_SILENCE_DEADLINE,
            HOST_SILENCE_DEADLINE,
        )
    });
    let transport = WireTransport::adopt(front, Liveness::default()).unwrap();
    transport.attach(attach("bare"));
    transport.await_attached().unwrap();
    let result = run(&transport);
    drop(transport);
    let frames = uplink.join().unwrap();
    downlink.join().unwrap();
    assert_eq!(engine.join().unwrap(), 0);
    (result, frames)
}

fn attach(tag: &str) -> Attach {
    // Match the test process's cwd and HOME to keep its settings unchanged.
    Attach::new(
        tag,
        EnginePath::Host(std::env::current_dir().unwrap()),
        EnginePath::Host(
            std::env::var_os("HOME").map_or_else(|| "/".into(), std::path::PathBuf::from),
        ),
    )
}

fn dispatch(transport: &WireTransport, src: &str, within: Option<&Scope>) -> Report {
    dispatch_to_report(
        transport,
        Run::captured(src, SourceOrigin::named("<test>")),
        &mut (),
        within,
    )
    .expect("the wire engine answers the dispatch")
}

#[test]
fn both_carriers_deliver_a_surface_before_the_next_enquiry() {
    use crate::carrier::testkit::{definition, enquiring_runtime};
    use crate::shell::builtins::SURFACE_BUILTIN;

    static DEFINITIONS: [EngineDefinition; 1] = [definition(
        "surface-then-ask",
        |spec| {
            let mut runtime = enquiring_runtime(spec)?;
            runtime.install_builtins(SURFACE_BUILTIN);
            Ok(runtime)
        },
        |_, _| Ok(None),
    )];

    #[derive(Default)]
    struct SurfaceFirst {
        surfaced: bool,
        enquiries: usize,
    }

    impl Host for SurfaceFirst {
        fn surface(&mut self, value: &FOValue) {
            self.surfaced |= untag(value) == Some(("surface-first", None));
        }

        fn enquire(&mut self, _: FOValue) -> Result<FOValue, Error> {
            assert!(self.surfaced, "surface must reach the host before ask-host");
            self.enquiries += 1;
            Ok(FOValue::Unit)
        }
    }

    let exercise = |transport: &dyn Transport, carrier: &str| {
        let mut host = SurfaceFirst::default();
        let within = SessionScope::default().child();
        let report = dispatch_to_report(
            transport,
            Run {
                wall: Some(WAIT),
                ..Run::captured(
                    "surface `surface-first; ask-host",
                    SourceOrigin::named("<test>"),
                )
            },
            &mut host,
            Some(&within),
        )
        .unwrap_or_else(|loss| panic!("{carrier} dispatch failed: {loss:?}"));
        assert!(
            matches!(
                report,
                Report::Ran(Ran {
                    ending: Ending::Ok(FOValue::Unit),
                    ..
                })
            ),
            "{carrier} must finish both calls: {report:?}"
        );
        assert_eq!(host.enquiries, 1, "{carrier} must ask the host once");
    };

    let _serial = REQUEST_SERIAL.lock();
    let _env = env_guard();
    let request = attach(DEFINITIONS[0].tag);
    let identity = IdentityTransport::boot(&DEFINITIONS, request.clone()).unwrap();
    exercise(&identity, "identity");

    let (front, back) = crate::process::cloexec_socketpair().unwrap();
    let engine = std::thread::spawn(move || {
        engine_session(
            WireChannel::from_stream(back),
            &DEFINITIONS,
            HOST_SILENCE_DEADLINE,
            HOST_SILENCE_DEADLINE,
        )
    });
    let wire = WireTransport::adopt(front, Liveness::default()).unwrap();
    wire.attach(request);
    wire.await_attached().unwrap();
    exercise(&wire, "wire");
    wire.end().unwrap();
    assert_eq!(engine.join().unwrap(), 0);
}

#[test]
fn cancelling_within_strikes_its_wire_dispatch_once_and_not_the_next() {
    let _serial = REQUEST_SERIAL.lock();
    let dir = tempfile::tempdir().unwrap();
    let within = SessionScope::default().child();
    let ((first, next), frames) = with_engine(|transport| {
        let first = std::thread::scope(|threads| {
            let running = threads.spawn(|| {
                dispatch(
                    transport,
                    &format!(
                        "sh -c 'touch {}; exec sleep 30'",
                        dir.path().join("running").display()
                    ),
                    Some(&within),
                )
            });
            assert!(
                eventually(WAIT, || dir.path().join("running").exists().then_some(())).is_some(),
                "the child must start before cancellation"
            );
            within.cancel(CancelCause::Cancelled);
            assert!(
                eventually(WAIT, || running.is_finished().then_some(())).is_some(),
                "cancelling within must settle the wire dispatch promptly"
            );
            running.join().unwrap()
        });
        (first, dispatch(transport, "$[1 + 1]", None))
    });
    assert!(
        matches!(
            first,
            Report::Ran(Ran {
                ending: Ending::Stopped(CancelCause::Cancelled),
                ..
            })
        ),
        "the first dispatch must report Cancelled: {first:?}"
    );
    assert!(
        matches!(
            next,
            Report::Ran(Ran {
                ending: Ending::Ok(FOValue::Int { value: 2 }),
                ..
            })
        ),
        "the following dispatch must be untouched: {next:?}"
    );
    let dispatches: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Dispatch { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    let controls: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Control(control) => Some(*control),
            _ => None,
        })
        .collect();
    assert_eq!(dispatches.len(), 2);
    assert_eq!(
        controls,
        [Control::Strike {
            dispatch: dispatches[0],
            cause: CancelCause::Cancelled
        }]
    );
}

#[test]
fn dispatch_local_causes_preserve_the_wire_engine_and_their_cause() {
    let _serial = REQUEST_SERIAL.lock();
    for cause in [
        CancelCause::ReaderGone,
        CancelCause::Interrupted,
        CancelCause::Cancelled,
        CancelCause::TimedOut,
        CancelCause::Terminated,
        CancelCause::Aborted,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let within = SessionScope::default().child();
        within.cancel(cause);
        let ((), frames) = with_engine(|transport| {
            let report = dispatch(
                transport,
                &format!("touch {}", dir.path().join("effect").display()),
                Some(&within),
            );
            assert!(
                matches!(report, Report::Ran(Ran {
                ending: Ending::Stopped(actual), ..
            }) if actual == cause),
                "the dispatch must preserve {cause:?}: {report:?}"
            );
            assert!(!dir.path().join("effect").exists());
            assert_eq!(transport.session_ended().unwrap(), None);
            assert!(matches!(
                dispatch(transport, "$[1 + 1]", None),
                Report::Ran(Ran {
                    ending: Ending::Ok(FOValue::Int { value: 2 }),
                    ..
                })
            ));
        });
        assert!(frames.iter().any(|frame| matches!(frame,
            Frame::Control(Control::Strike { cause: actual, .. }) if *actual == cause
        )));
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, Frame::Control(Control::End(_))))
        );
    }
}

#[test]
fn a_wire_dispatch_under_cancelled_within_runs_no_effect() {
    let _serial = REQUEST_SERIAL.lock();
    let dir = tempfile::tempdir().unwrap();
    let within = SessionScope::default().child();
    within.cancel(CancelCause::Cancelled);

    let (report, frames) = with_engine(|transport| {
        dispatch(
            transport,
            &format!("touch {}", dir.path().join("effect").display()),
            Some(&within),
        )
    });

    assert!(
        matches!(
            report,
            Report::Ran(Ran {
                ending: Ending::Stopped(CancelCause::Cancelled),
                ..
            })
        ),
        "the dispatch must be born Cancelled: {report:?}"
    );
    assert!(!dir.path().join("effect").exists());
    let frames: Vec<_> = frames
        .into_iter()
        .filter(|frame| matches!(frame, Frame::Dispatch { .. } | Frame::Control(_)))
        .collect();
    assert!(
        matches!(frames.as_slice(), [Frame::Control(Control::Strike { dispatch: struck, cause: CancelCause::Cancelled }), Frame::Dispatch { id: opened, .. }] if struck == opened),
        "the strike must precede its own dispatch: {frames:?}"
    );
}

#[test]
fn an_idle_probe_returns_the_engines_reading_over_the_wire() {
    let _serial = REQUEST_SERIAL.lock();
    let (cwd, _) = with_engine(WireTransport::cwd);
    assert_eq!(cwd.unwrap(), Some(std::env::current_dir().unwrap()));
}
