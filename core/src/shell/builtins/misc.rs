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
use crate::process::{Scope, TerminalPermit};
use crate::shell::runtime::{Break, Escape, Mooring, Settled, Shell, Value, View};
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Write as _};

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

/// Write a diagnostic line to the shell's stderr sink.
pub(super) fn builtin_warn(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let mut line = args[0].as_str("warn")?.to_owned();
    line.push('\n');
    shell.write_stderr(line.as_bytes())?;
    Ok(Value::UNIT)
}

/// Prompts and reads at the leased terminal: stdin is data, and stderr may be
/// seen too late.
pub(super) fn builtin_ask(args: &[Value], mooring: &Mooring, shell: &Shell) -> Settled<Value> {
    let prompt = args.first().ok_or_else(|| {
        Error::invalid(
            "ask",
            InvalidCause::Arity {
                expected: CountRule::Exactly(1usize.into()),
                got: args.len().into(),
            },
        )
    })?;
    let terminal = mooring
        .terminal_access
        .reach(shell.session.terminal_lease.as_ref(), &mooring.home, true)
        .and_then(TerminalPermit::foreground)
        .ok_or_else(|| Error::new(Reason::State(Box::new(StateFailure::TerminalDenied))))?;
    let failed = |op, e| Error::io(op, IoSubject::Terminal, &e).with_context("ask");
    write!(&terminal.output, "{prompt}").map_err(|e| failed(IoOperation::Write, e))?;
    let mut line = terminal
        .input
        .try_clone()
        .and_then(|input| read_answer(input, &shell.scope))
        .map_err(|e| failed(IoOperation::Read, e))?;
    // A cause on the scope ends the read as EOF, perhaps mid-line: it is that stop.
    shell.poll()?;
    if line.is_empty() {
        return Err(Error::new(Reason::State(Box::new(StateFailure::TerminalEof))).into());
    }
    line.truncate(crate::io::without_terminator(line.as_bytes()).len());
    Ok(Value::string(line))
}

/// One line with its terminator; empty at EOF or once `scope` carries a cause.
/// A canonical terminal read returns at most one line, so none is read past.
fn read_answer(tty: File, scope: &Scope) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(SourceReader::file(tty).interruptible(scope.clone())).read_line(&mut line)?;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::{Claim, Failure};
    use std::num::NonZeroU8;

    fn status(n: u8) -> NonZeroU8 {
        NonZeroU8::new(n).unwrap()
    }

    fn with_status(record: ErrorRecord, status: i64) -> Value {
        let record = record.encode();
        Value::from(crate::test_helper::with_field(
            record,
            "status",
            status.encode(),
        ))
    }

    /// Written by hand, or caught, a raised record is the program's claim of
    /// its frame, message, status and site; of its reason nothing is left.
    #[test]
    fn a_raised_record_is_its_claim() {
        let shell = crate::test_helper::core_shell();
        let site = crate::test_helper::site;
        let caught = |code| {
            let reason = Reason::process("tool", Failure::Exited(code));
            ErrorFact::new(reason, "wrapper".into(), site()).record()
        };
        let by_hand = ErrorRecord {
            frame: "claimed".into(),
            message: "nope".into(),
            status: status(255),
            site: site(),
        };
        for record in [by_hand, caught(3), caught(-1), caught(i32::MIN)] {
            let Break::Error(raised) = builtin_raise(&[Value::from_datum(record.clone())]) else {
                panic!("a raised record is an error")
            };
            let claim = Claim {
                message: record.message.clone(),
                status: record.status,
            };
            assert_eq!(raised.reason, Reason::Raised(Box::new(claim)));
            assert_eq!(raised.fact(&shell), record.claim());
        }
    }

    /// No failure exits zero, and a status is one byte.
    #[test]
    fn raise_refuses_what_is_no_failure() {
        use crate::shell::runtime::{Env, block_over};
        let refusal = |value| match builtin_raise(&[value]) {
            Break::Error(Error {
                reason: Reason::Invalid(failure),
                ..
            }) => failure.detail.cause,
            other => panic!("expected a refusal, got {other:?}"),
        };
        let record = || ErrorRecord {
            frame: "tool".into(),
            message: "nope".into(),
            status: status(1),
            site: crate::test_helper::site(),
        };
        assert_eq!(refusal(with_status(record(), 0)), InvalidCause::ZeroStatus);
        for value in [with_status(record(), 256), Value::UNIT] {
            assert!(matches!(refusal(value), InvalidCause::Decode(_)));
        }
        assert!(matches!(
            refusal(block_over(&Env::EMPTY)),
            InvalidCause::NonData(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_wait_ends_with_the_scope() {
        use crate::process::{CancelCause, SessionScope};
        use std::os::fd::OwnedFd;

        // The write end stays open: only the scope can end the wait.
        let (read, _write) = crate::process::cloexec_pipe().expect("pipe");
        let scope = SessionScope::default().child();
        let answer = std::thread::scope(|threads| {
            threads.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                scope.cancel(CancelCause::Interrupted);
            });
            read_answer(File::from(OwnedFd::from(read)), &scope)
        });
        assert_eq!(answer.expect("read"), "");
    }

    #[cfg(all(test, unix))]
    #[allow(clippy::disallowed_methods, reason = "test code")]
    mod at_the_terminal {
        use crate::fact::{IoOperation, Reason, StateFailure};
        use crate::process::{CancelCause, Launch, SessionScope, TerminalLease};
        use crate::protocol::Run;
        use crate::shell::runtime::{End, Shell};
        use crate::test_helper::terminal::{self, Mode, PrivatePty};
        use crate::{RequestedTerminalAccess, source::SourceOrigin};
        use std::fs::File;

        /// A session leasing `terminal`.
        fn leasing(terminal: File) -> Shell {
            let mut shell = crate::test_helper::fresh_shell();
            shell.session.terminal_lease = Some(TerminalLease::over(terminal));
            shell
        }

        fn run(source: &str, terminal: RequestedTerminalAccess) -> Run {
            Run {
                terminal,
                ..Run::captured(source, SourceOrigin::named("<test>"))
            }
        }

        fn refusal(ending: End) -> Reason {
            match ending {
                End::Err(error) => error.reason,
                other => panic!("expected a refusal, got {other:?}"),
            }
        }

        fn state(failure: StateFailure) -> Reason {
            Reason::State(Box::new(failure))
        }

        /// A run without the terminal, or whose ral has left the foreground,
        /// writes nothing on it and reads nothing from it.
        #[test]
        fn ask_is_refused_without_the_terminal() {
            use RequestedTerminalAccess::{Denied, Leased};
            terminal::isolated(
                "shell::builtins::misc::tests::at_the_terminal::ask_is_refused_without_the_terminal",
                Mode::Controlling,
                |pty: &PrivatePty| {
                    pty.mute();
                    let mut shell = leasing(pty.slave().try_clone().unwrap());
                    let ours = rustix::process::getpgrp();
                    for (source, access, background) in [
                        (r#"ask "name? ""#, Denied, false),
                        (r#"echo x | ask "name? ""#, Leased, false),
                        (r#"await !{spawn { ask "name? " }}"#, Leased, false),
                        (r#"ask "name? ""#, Leased, true),
                    ] {
                        pty.type_keys("typed\n");
                        let mut other = background.then(|| {
                            let mut sleep = Launch::new("/bin/sleep");
                            sleep.args(["30"]);
                            let other = sleep
                                .spawn_leader(&SessionScope::default().child())
                                .expect("another group")
                                .child;
                            let group = other.leader_group().label().as_pid();
                            rustix::termios::tcsetpgrp(pty.slave(), group).unwrap();
                            other
                        });
                        let ending = shell.run(run(source, access)).expect_ran();
                        if let Some(other) = &mut other {
                            rustix::termios::tcsetpgrp(pty.slave(), ours).unwrap();
                            other.leader_group().kill();
                            other.reap().expect("reap the other group");
                        }
                        let case = (source, access, background);
                        assert_eq!(
                            refusal(ending),
                            state(StateFailure::TerminalDenied),
                            "{case:?}"
                        );
                        assert_eq!(pty.shown(), "", "{case:?}");
                        assert_eq!(pty.unread(), "typed\n", "{case:?}");
                    }
                },
            );
        }

        /// The prompt is shown before the answer is awaited; the wait ends
        /// with a line, the end of input or a stop; no prompt, no read.
        #[test]
        fn ask_prompts_and_reads_at_the_leased_terminal() {
            terminal::isolated(
                "shell::builtins::misc::tests::at_the_terminal::ask_prompts_and_reads_at_the_leased_terminal",
                Mode::Controlling,
                |pty: &PrivatePty| {
                    use std::os::unix::ffi::OsStrExt as _;

                    pty.mute();
                    let mut shell = leasing(pty.slave().try_clone().unwrap());
                    let mut answered = |strike: &(dyn Fn(&crate::process::ScopeNode) + Sync)| {
                        let scope = shell.run_cancel_handle();
                        std::thread::scope(|threads| {
                            threads.spawn(|| {
                                assert_eq!(pty.shown_until("name? "), "");
                                strike(&scope);
                            });
                            let run = run(r#"ask "name? ""#, RequestedTerminalAccess::Leased);
                            shell.run_under(&scope, run.into()).expect_ran()
                        })
                    };

                    match answered(&|_| pty.type_keys("ada \n")) {
                        End::Ok(answer) => assert_eq!(answer.as_str("ask").unwrap(), "ada "),
                        other => panic!("expected an answer, got {other:?}"),
                    }
                    let ending = answered(&|_| pty.type_keys("\x04"));
                    assert_eq!(refusal(ending), state(StateFailure::TerminalEof));
                    let ending = answered(&|scope| scope.cancel(CancelCause::Interrupted));
                    assert!(
                        matches!(&ending, End::Stopped(stop) if stop.cause == CancelCause::Interrupted),
                        "{ending:?}"
                    );

                    let name = rustix::termios::ttyname(pty.slave(), Vec::new()).unwrap();
                    let read_only =
                        File::open(std::ffi::OsStr::from_bytes(name.to_bytes())).unwrap();
                    pty.type_keys("typed\n");
                    let run = run(r#"ask "name? ""#, RequestedTerminalAccess::Leased);
                    let reason = refusal(leasing(read_only).run(run).expect_ran());
                    assert!(
                        matches!(&reason, Reason::Io(failure) if failure.operation == IoOperation::Write),
                        "{reason:?}"
                    );
                    assert_eq!(pty.unread(), "typed\n");
                },
            );
        }
    }
}
