use super::Ending;
use super::*;
use crate::carrier::testkit::{assert_normalized, host_error};
use crate::data::json;
use crate::fact::*;
use crate::io::terminal::{InteractiveMode, TerminalState};
use crate::io::{Captured, Retained};
use crate::path::EnginePath;
use crate::process::RootCause;
use crate::test_helper::{decode_error, steps};
use std::time::Duration;

fn ran(ending: Ending) -> RunResult {
    RunResult {
        ending,
        rendered: "report text".into(),
        single_command: false,
        captured: Some(Box::default()),
        trail: vec![FOValue::Bytes {
            value: vec![0, 255],
        }],
    }
}

fn error(reason: Reason) -> ErrorFact {
    ErrorFact::new(reason, "frame".into(), crate::test_helper::site())
}

/// A host path no UTF-8 spells, where the host has one.
fn odd_path() -> EnginePath {
    #[cfg(unix)]
    let path: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(b"/\xff".to_vec());
    #[cfg(not(unix))]
    let path: std::ffi::OsString = r"C:\work".into();
    EnginePath::Host(path.into())
}

fn frames() -> Vec<Frame> {
    let refusal = Fault::from(host_error(Reason::Cancelled));
    let mut attach = Attach::new("test", odd_path());
    attach.engine.terminal = TerminalState {
        startup_foreground: true,
        supports_ansi: true,
        truecolor: true,
        mode: InteractiveMode::Full,
        ..TerminalState::default()
    };
    let child = Attach {
        engine: attach.engine.clone(),
        origin: Origin::Child(Marshalled(b"not read here".to_vec().into())),
    };
    let hook = Program::Hook {
        name: HookName::plugin("plugin", "hook", 0),
        args: vec![FOValue::Int { value: 1 }],
    };
    let run = Run {
        trail: Some(CapturePolicy::Bytes),
        worker_title: TitlePolicy::Required,
        worker_cap: Some(3),
        wall: Some(Duration::new(2, 5)),
        last: true,
        aside: true,
        ..Run::captured(hook, crate::source::SourceOrigin::named("<socket>"))
    };
    let mut frames = vec![
        Frame::Attach(attach),
        Frame::Attach(child),
        Frame::Detach,
        Frame::Dispatch {
            id: DispatchId(u64::MAX),
            run: Box::new(run),
        },
        Frame::Session(SessionEvent::Attached),
        Frame::Session(SessionEvent::Ended),
        Frame::Session(SessionEvent::Refused(refusal.clone())),
        Frame::Session(SessionEvent::DeferredSurface(vec![Surfaced::Overflow])),
        Frame::Control(Control::Strike {
            dispatch: DispatchId(1),
            cause: CancelCause::TimedOut,
        }),
        Frame::Control(Control::End(RootCause::Cancelled)),
        Frame::Answer {
            id: EnquiryId(1),
            answer: Ok(FOValue::Unit),
        },
        Frame::Answer {
            id: EnquiryId(1),
            answer: Err(refusal),
        },
        Frame::Ping(u64::MAX),
        Frame::Pong(u64::MAX),
    ];
    let probes = [Probe::PathEntries("a/b".into()), Probe::RecordedGrants];
    frames.extend(probes.map(|probe| Frame::Probe {
        id: DispatchId(1),
        probe,
    }));
    let trail = || vec![FOValue::Int { value: 3 }];
    let events = [
        Event::Surface(Surfaced::Script(FOValue::Unit)),
        Event::Enquiry {
            id: EnquiryId(u64::MAX),
            request: FOValue::Unit,
        },
        Event::Reading(Ok(FOValue::Unit)),
        Event::Reading(Err(ProbeFailure::Busy)),
        Event::Report(Report::Ran(ran(Ending::Ok(FOValue::Unit)))),
        Event::Report(Report::Ran(ran(Ending::Err(error(Reason::Cancelled))))),
        Event::Report(Report::Checked { trail: trail() }),
        Event::Report(Report::Static {
            rendered: "Error: boom\n".into(),
            trail: trail(),
        }),
        Event::Report(Report::Faulted {
            rendered: "Error: boom\n".into(),
        }),
    ];
    frames.extend(events.map(|event| Frame::Event {
        id: DispatchId(1),
        event,
    }));
    frames
}

#[test]
fn every_frame_crosses_whole() {
    for frame in frames() {
        let bytes = json::to_datum_vec(frame.clone());
        assert_eq!(json::from_datum_slice::<Frame>(&bytes).as_ref(), Ok(&frame));
    }
}

#[test]
fn a_protocol_fault_loses_only_what_is_the_hosts() {
    let original = host_error(Reason::raised(std::num::NonZeroU8::MIN, "authored failure"));
    let back = Fault::from(original.clone()).into_error();
    assert_normalized(&original, &back);
    assert_eq!(Fault::from(back.clone()).message(), back.to_string());
}

/// A kept prefix longer than its stream's total would read as whole.
#[test]
fn a_capture_keeping_more_than_its_total_is_refused() {
    let captured = |total| {
        let stdout = Retained {
            bytes: b"hi".to_vec(),
            total,
            file: Some("output-1".into()),
        };
        let mut ran = ran(Ending::Ok(FOValue::Unit));
        ran.captured = Some(Box::new(Captured {
            stdout,
            ..Captured::default()
        }));
        Report::Ran(ran)
    };
    let cause = DecodeCause::CaptureOverrun {
        kept: 2u64.into(),
        total: 1u64.into(),
    };
    assert_eq!(
        decode_error::<Report>(&captured(1).encode()),
        DecodeFailure {
            path: steps("`ran.captured.`some.stdout"),
            cause: Box::new(cause),
        }
    );
    for total in [2, 3] {
        assert_eq!(
            Report::decode(&captured(total).encode()),
            Ok(captured(total))
        );
    }
}

#[test]
fn recorded_grants_open_as_sealed_and_an_empty_stack_is_none() {
    let stack = GrantStack::root();
    let recorded = RecordedGrants::seal(stack.clone());
    assert_eq!(recorded.open().unwrap(), stack);
    assert!(!recorded.is_empty());
    assert!(RecordedGrants::seal(GrantStack::default()).is_empty());
}
