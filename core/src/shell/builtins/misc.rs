//! Small builtins with no cluster of their own: `clear`, `reset`, `fail`,
//! `exit`, `surface`, `warn`, and `ask`.

use crate::data::{
    FOValue,
    datum::{self, Datum},
};
use crate::error::{Error, Provenance};
use crate::fact::{
    CountRule, Expected, InvalidCause, InvalidFailure, IoOperation, IoSubject, Number, Reason,
    StateFailure, ValueShape,
};
use crate::fact::{ErrorFact, ErrorRecord};
use crate::io::SourceReader;
use crate::process::Scope;
use crate::shell::runtime::{Break, Escape, Mooring, Settled, Shell, Value, View};
use crate::site::{Silent, site};
use std::fs::File;
use std::io::{self, BufRead as _, BufReader};

const CLEAR_SEQ: &[u8] = b"\x1b[H\x1b[2J\x1b[3J";
/// `ESC c` (RIS): a terminal reset that leaves stty modes untouched.
const RESET_SEQ: &[u8] = b"\x1bc";

pub(super) fn builtin_clear(_args: &[Value], shell: &mut Shell) -> Settled<Value> {
    shell.write_stdout(CLEAR_SEQ)?;
    Ok(Value::UNIT)
}

pub(super) fn builtin_reset(_args: &[Value], shell: &mut Shell) -> Settled<Value> {
    shell.write_stdout(RESET_SEQ)?;
    Ok(Value::UNIT)
}

fn exit_status(n: i64) -> Result<u8, Error> {
    u8::try_from(n).map_err(|_| {
        Error::invalid(
            "exit",
            InvalidCause::Range {
                value: Number::Int(n),
                minimum: Number::Int(0),
                maximum: Number::Int(255),
            },
        )
    })
}

fn raise(args: &[Value]) -> Result<Break, Error> {
    let value = args.first().ok_or_else(|| {
        Error::invalid(
            "raise",
            InvalidCause::Arity {
                expected: CountRule::Exactly(1usize.into()),
                got: args.len().into(),
            },
        )
    })?;
    let ErrorFact {
        frame,
        reason,
        site,
        witness: _,
    } = claimed_fact(value)?;
    Ok(Break::from(Error::new(reason)).claimed_by(|| Provenance::resolved(frame, site)))
}

/// A record is plain data: whatever its origin, raising it is the program's
/// own claim.
fn claimed_fact(value: &Value) -> Result<ErrorFact, Error> {
    let data = FOValue::try_from(value)
        .map_err(|error| Error::invalid("raise", InvalidCause::NonData(error)))?;
    if matches!(datum::field::<i64>(&data, "status"), Ok(0)) {
        return Err(Error::invalid("raise", InvalidCause::ZeroStatus));
    }
    ErrorRecord::decode(&data)
        .map(ErrorRecord::claim)
        .map_err(|why| {
            Error::new(Reason::Invalid(Box::new(InvalidFailure::decoding(
                "raise".into(),
                why,
            ))))
        })
}

pub(super) fn builtin_fail(args: &[Value]) -> Break {
    match args.first() {
        Some(value) => match value.view() {
            View::String(message) => Error::new(Reason::raised(message.to_string())).into(),
            _ => value
                .expected("fail", Expected::Shape(ValueShape::String))
                .into(),
        },
        None => Error::invalid(
            "fail",
            InvalidCause::Arity {
                expected: CountRule::Exactly(1usize.into()),
                got: 0usize.into(),
            },
        )
        .into(),
    }
}

pub(super) fn builtin_raise(args: &[Value]) -> Break {
    raise(args).unwrap_or_else(Break::from)
}

pub(super) fn builtin_exit(args: &[Value], _env: &mut Shell) -> Settled<Value> {
    let View::Int(n) = args[0].view() else {
        return Err(args[0]
            .expected("exit", Expected::Shape(ValueShape::Int))
            .into());
    };
    Err(Break::Escape(Escape::Exit(exit_status(n)?)))
}

/// Hand the event to the host's structured-event sink, or to nothing when none
/// is installed.  [`Mooring::surface`] drops values that are not first-order.
///
/// `pub`: a host declares its own [`BuiltinEntry`](crate::builtin::BuiltinEntry)
/// over this body under its own name; see [`crate::shell::builtins::SURFACE_BUILTIN`].
///
/// # Errors
/// Never returns `Err`; `Settled` only because the registry's fn-pointer
/// table fixes the return type.
#[allow(
    clippy::unnecessary_wraps,
    reason = "builtin dispatched through the fn-pointer table in builtins.rs; the uniform `Settled<Value>` return is fixed by the registry, not by this body."
)]
pub fn builtin_surface(args: &[Value], mooring: &Mooring, _shell: &mut Shell) -> Settled<Value> {
    if let Some(event) = args.first() {
        mooring.surface(event);
    }
    Ok(Value::UNIT)
}

/// `surface`'s plain-text sibling: one diagnostic line to the stderr sink,
/// which `2> f` rebinds and a capture keeps apart from the byte channel.
///
/// A builtin rather than fd plumbing — ral has no `1>&2` for a diagnostic to
/// borrow the byte channel through, and a diagnostic never was a payload.
pub(super) fn builtin_warn(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let mut line = args[0].as_str("warn")?.to_owned();
    line.push('\n');
    shell.write_stderr(line.as_bytes())?;
    Ok(Value::UNIT)
}

// Opens the controlling terminal rather than using the shell's stdio, so the
// prompt still reaches the user under redirection.
pub(super) fn builtin_ask(args: &[Value], shell: &Shell) -> Settled<Value> {
    let prompt = args.first().ok_or_else(|| {
        Error::invalid(
            "ask",
            InvalidCause::Arity {
                expected: CountRule::Exactly(1usize.into()),
                got: args.len().into(),
            },
        )
    })?;
    #[cfg(unix)]
    const CON_OUT: &str = "/dev/tty";
    #[cfg(unix)]
    const CON_IN: &str = "/dev/tty";
    #[cfg(not(unix))]
    const CON_OUT: &str = "CONOUT$";
    #[cfg(not(unix))]
    const CON_IN: &str = "CONIN$";

    use std::io::Write;
    let mut out = site!(
        Silent::AskTty,
        std::fs::OpenOptions::new().write(true) => open(CON_OUT)
    )
    .map_err(|e| Error::io(IoOperation::Open, IoSubject::Terminal, &e).with_context("ask"))?;
    write!(out, "{prompt}").ok();
    out.flush().ok();
    drop(out);
    let inp = site!(Silent::AskTty, std::fs::File::open(CON_IN))
        .map_err(|e| Error::io(IoOperation::Open, IoSubject::Terminal, &e).with_context("ask"))?;
    let mut line = read_answer(inp, &shell.scope)
        .map_err(|e| Error::io(IoOperation::Read, IoSubject::Terminal, &e).with_context("ask"))?;
    // A cause on the scope ends the read as EOF, perhaps mid-line: it is that stop.
    shell.poll()?;
    if line.is_empty() {
        return Err(Error::new(Reason::State(Box::new(StateFailure::TerminalEof))).into());
    }
    line.truncate(crate::io::without_terminator(line.as_bytes()).len());
    Ok(Value::string(line))
}

/// One line with its terminator; empty at EOF or once `scope` carries a cause.
fn read_answer(tty: File, scope: &Scope) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(SourceReader::file(tty).interruptible(scope.clone())).read_line(&mut line)?;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::NotData;
    use crate::fact::DecodeCause;
    use crate::fact::{Claim, Failure, FailureCode as _, NotRunnable, Reason, Unrunnable};
    use crate::source::CallSite;
    use std::num::NonZeroU8;

    fn site() -> CallSite {
        CallSite {
            script: "a.ral".into(),
            line: 3,
            col: 4,
        }
    }

    fn tool(failure: Failure) -> Reason {
        Reason::process("tool", failure)
    }

    fn caught(reason: Reason, frame: &str) -> ErrorFact {
        ErrorFact::new(reason, frame.into(), site())
    }

    fn hand_built(message: &str, status: u8, frame: &str) -> ErrorRecord {
        ErrorRecord {
            frame: frame.into(),
            message: message.into(),
            status: NonZeroU8::new(status).unwrap(),
            site: site(),
        }
    }

    fn claim(message: &str, status: u8) -> Reason {
        Reason::Raised(Box::new(Claim {
            message: message.into(),
            status: NonZeroU8::new(status).unwrap(),
        }))
    }

    fn with_status(record: &Value, status: i64) -> Value {
        let View::Map(map) = record.view() else {
            panic!("a record is a map")
        };
        Value::map(map.iter().map(|(key, value)| {
            let value = if key == "status" {
                Value::int(status)
            } else {
                value.clone()
            };
            (key.to_string(), value)
        }))
    }

    fn raise_record(record: Value) -> Error {
        match builtin_raise(&[record]) {
            Break::Error(e) => e,
            other @ Break::Escape(_) => panic!("expected an error, got {other:?}"),
        }
    }

    fn refusal(args: &[Value]) -> InvalidCause {
        match builtin_raise(args) {
            Break::Error(Error {
                reason: Reason::Invalid(failure),
                ..
            }) => failure.located.cause,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn exit_takes_an_int_not_numeric_text() {
        let mut shell = crate::test_helper::core_shell();
        match builtin_exit(&[Value::string("3")], &mut shell) {
            Err(Break::Error(e)) => assert!(
                matches!(e.reason, Reason::Invalid(failure) if matches!(failure.located.cause, InvalidCause::Decode(DecodeCause::Shape { .. })))
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn exit_refuses_a_status_outside_one_byte() {
        let mut shell = crate::test_helper::core_shell();
        for status in [-1, 256] {
            let Err(Break::Error(error)) = builtin_exit(&[Value::int(status)], &mut shell) else {
                panic!("exit {status} must refuse");
            };
            assert!(
                matches!(error.reason, Reason::Invalid(failure) if failure.located.cause == InvalidCause::Range {
                    value: Number::Int(status), minimum: Number::Int(0), maximum: Number::Int(255),
                })
            );
        }
        for status in [0, 255] {
            assert!(matches!(
                builtin_exit(&[Value::int(i64::from(status))], &mut shell),
                Err(Break::Escape(Escape::Exit(code))) if code == status
            ));
        }
    }

    #[test]
    fn fail_takes_text_and_refuses_records() {
        let Break::Error(error) = builtin_fail(&[Value::string("boom")]) else {
            panic!()
        };
        assert_eq!(error.reason, Reason::raised("boom"));
        let Break::Error(error) = builtin_fail(&[Value::from_datum(
            caught(tool(Failure::Exited(3)), "tool").record(),
        )]) else {
            panic!()
        };
        assert!(
            matches!(error.reason, Reason::Invalid(failure) if matches!(failure.located.cause, InvalidCause::Decode(DecodeCause::Shape { .. })))
        );
    }

    #[test]
    fn raise_of_any_failure_record_keeps_its_frame_message_status_and_site() {
        use crate::fact::{
            Denial, LaunchFailure, ProtocolFailure, SingleOrNested, TestCause, Withholding,
        };
        let shell = crate::test_helper::core_shell();
        for reason in [
            Reason::raised("boom"),
            tool(Failure::Exited(3)),
            tool(Failure::Signaled(9)),
            tool(Failure::NotFound),
            tool(Failure::NotRunnable(NotRunnable {
                found: "tool".into(),
                why: Unrunnable::PermissionDenied,
            })),
            Reason::Invalid(Box::new(crate::fact::InvalidFailure::new(
                "int".into(),
                InvalidCause::Number {
                    text: "x".into(),
                    target: crate::fact::IntOrFloat::Int,
                    why: crate::fact::NumberFault::Syntax,
                },
            ))),
            Reason::Evaluation(Box::new(crate::fact::EvalFailure::MissingBinding(
                "x".into(),
            ))),
            Reason::State(Box::new(StateFailure::NoEnquiryHandler)),
            Reason::Denied(Box::new(Denial::exec_run(
                "tool".into(),
                Withholding::MissingAllowance(SingleOrNested::Nested),
            ))),
            Error::io(
                IoOperation::Read,
                IoSubject::Path(crate::text::quote_native(std::ffi::OsStr::new("input"))),
                &std::io::ErrorKind::PermissionDenied.into(),
            )
            .reason,
            Reason::Launch(Box::new(LaunchFailure::BatchImage("build.cmd".into()))),
            Reason::Protocol(Box::new(ProtocolFailure::UnknownDefinition(
                "example".into(),
            ))),
            Reason::host(&TestCause::Plain("host failure".into())),
            Reason::Invariant(Box::new(
                crate::fact::InvariantFailure::AppliedUnforcedValue(ValueShape::Int),
            )),
            Reason::Invariant(Box::new(crate::fact::InvariantFailure::UnappliedFunction)),
            Reason::Cancelled,
            Reason::TimedOut,
        ] {
            let record = caught(reason, "tool").record();
            let error = raise_record(Value::from_datum(record.clone()));
            assert_eq!(error.fact(&shell), record.claim());
        }
    }

    #[test]
    fn raise_of_a_hand_built_record_is_its_claim() {
        let shell = crate::test_helper::core_shell();
        let record = hand_built("nope", 3, "claimed");
        let error = raise_record(Value::from_datum(record.clone()));
        assert_eq!(error.reason, claim("nope", 3));
        assert_eq!(error.failure_code().get(), 3);
        assert_eq!(error.fact(&shell), record.claim());
    }

    #[test]
    fn a_caught_record_is_raised_as_a_claim_of_its_message() {
        let shell = crate::test_helper::core_shell();
        let fact = caught(tool(Failure::Exited(3)), "wrapper");
        let error = raise_record(Value::from_datum(fact.record()));
        assert_eq!(error.reason, claim(&fact.describe(), 3));
        assert_eq!(error.fact(&shell).frame(), "wrapper");
    }

    #[test]
    fn a_modified_record_is_raised_with_its_new_status() {
        let fact = caught(tool(Failure::Exited(3)), "wrapper");
        let error = raise_record(with_status(&Value::from_datum(fact.record()), 5));
        assert_eq!(error.reason, claim(&fact.describe(), 5));
    }

    #[test]
    fn raise_refuses_status_zero_with_advice_to_return() {
        let record = Value::from_datum(hand_built("nope", 1, "tool"));
        assert_eq!(
            refusal(&[with_status(&record, 0)]),
            InvalidCause::ZeroStatus
        );
    }

    #[test]
    fn raise_refuses_a_status_above_one_byte() {
        let record = Value::from_datum(hand_built("nope", 1, "tool"));
        assert!(matches!(
            refusal(&[with_status(&record, 256)]),
            InvalidCause::Decode(_)
        ));
    }

    #[test]
    fn raise_of_a_negative_external_exit_keeps_the_status_its_record_reports() {
        for raw in [-1, i32::MIN, -1_073_741_790] {
            let record = caught(tool(Failure::Exited(raw)), "tool").record();
            let error = raise_record(Value::from_datum(record.clone()));
            assert_eq!(error.failure_code(), record.status);
        }
    }

    #[test]
    fn raise_decode_and_nondata_failures_do_not_become_raised_text() {
        assert!(matches!(refusal(&[]), InvalidCause::Arity { .. }));
        let block = crate::shell::runtime::block_over(&crate::shell::runtime::Env::EMPTY);
        assert!(matches!(
            refusal(&[Value::list(vec![block])]),
            InvalidCause::NonData(NotData { nested: true, .. })
        ));
        assert!(matches!(refusal(&[Value::UNIT]), InvalidCause::Decode(_)));
        assert!(matches!(
            builtin_fail(&[]),
            Break::Error(Error {
                reason: Reason::Invalid(_),
                ..
            })
        ));
        assert!(matches!(
            builtin_ask(&[], &crate::test_helper::core_shell()),
            Err(Break::Error(Error {
                reason: Reason::Invalid(_),
                ..
            }))
        ));
    }
    #[test]
    fn raised_admission_record_carries_no_report_only_witness() {
        use crate::fact::{
            AdmissionCause, AdmissionFailure, DecodeCause, Expected, Found, InvalidFailure,
            ValueShape, WitnessSite,
        };
        use crate::source::{CallSite, Source, SourceFile, SourceOrigin, Span};
        let mut shell = crate::test_helper::core_shell();
        let file = shell.session.sources.register(Source::from_text(
            SourceOrigin::File(SourceFile::new("admission.ral").unwrap()),
            "bind\nuse\n",
        ));
        let reason = Reason::Invalid(Box::new(InvalidFailure::new(
            "ask".into(),
            InvalidCause::Admission(AdmissionFailure {
                pointer: String::new(),
                cause: AdmissionCause::Decode(DecodeCause::Shape {
                    found: Found::Map,
                    expected: Expected::Shape(ValueShape::Variant),
                }),
            }),
        )));
        let error = Error::new(reason).with_witness(Some(Span::new(file, 5, 8)));
        assert!(
            error
                .render(shell.sources(), Some(file), shell.exit_hints())
                .contains(", use at \"admission.ral\":2:1")
        );
        let fact = error.fact(&shell);
        assert_eq!(
            fact.witness(),
            Some(&WitnessSite::At(CallSite {
                script: "admission.ral".into(),
                line: 2,
                col: 1,
            }))
        );
        let record = fact.record();
        assert_eq!(
            record
                .message
                .matches(", use at \"admission.ral\":2:1")
                .count(),
            1,
            "{}",
            record.message
        );
        let raised = raise_record(Value::from_datum(record.clone()));
        assert_eq!(raised.fact(&shell), record.claim());
        assert!(raised.witness().is_none());
        assert_eq!(raised.hints(), []);
        let rendered = raised.render(shell.sources(), Some(file), shell.exit_hints());
        assert_eq!(
            rendered.matches(", use at \"admission.ral\":2:1").count(),
            1,
            "{rendered}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_wait_ends_with_the_scope() {
        use crate::process::{CancelCause, SessionScope};
        use std::os::fd::OwnedFd;
        use std::time::{Duration, Instant};

        // The write end stays open: only the scope can end the wait.
        let (r, _w) = crate::process::cloexec_pipe().expect("pipe");
        let scope = SessionScope::default().child();
        let canceller = {
            let scope = scope.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                scope.cancel(CancelCause::Interrupted);
            })
        };
        let start = Instant::now();
        let answer = read_answer(File::from(OwnedFd::from(r)), &scope).expect("read");
        assert_eq!(answer, "");
        assert!(start.elapsed() < Duration::from_secs(1));
        canceller.join().expect("cancel thread");
    }
}
