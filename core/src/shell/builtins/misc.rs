//! Small builtins with no cluster of their own: `clear`, `reset`, `fail`,
//! `exit`, `surface`, `warn`, and `ask`.

use super::util::read_failure;
use crate::data::datum::Datum;
use crate::error::{Error, Provenance};
use crate::fact::{
    ErrorFact, ErrorRecord, IoOperation, IoSubject, Projection, Reason, StateFailure, StatedFailure,
};
use crate::io::{Sink, SourceReader};
use crate::process::{Cancellation, Scope, TerminalPermit};
use crate::shell::evaluator::expr::field;
use crate::shell::runtime::{Break, Escape, Mooring, Settled, Shell, Value};
use std::fs::File;
use std::io::{self, BufRead as _, BufReader};
use std::sync::Arc;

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

/// The failure that `record` writes, its status read by [`Value::status`].
fn written<T: Datum>(record: &Value, operation: &str) -> Result<T, Error> {
    let status = field(record, "status")?
        .status(operation)
        .map_err(|error| error.at(Projection::Field("status".into())))?;
    let fields = record.as_map(operation)?;
    fields
        .insert_many([("status".into(), status)])
        .read(operation)
}

fn raise(args: &[Value]) -> Result<Break, Error> {
    let ErrorFact {
        frame,
        reason,
        site,
        witness: _,
    } = written::<ErrorRecord>(&args[0], "raise")?.raised();
    Ok(Break::from(Error::new(reason)).claimed_by(|| Provenance::resolved(frame, site)))
}

fn fail(args: &[Value]) -> Result<Break, Error> {
    let StatedFailure { message, status } = written(&args[0], "fail")?;
    Ok(Error::new(Reason::raised(status, message)).into())
}

pub(super) fn builtin_fail(args: &[Value]) -> Break {
    fail(args).unwrap_or_else(Break::from)
}

pub(super) fn builtin_raise(args: &[Value]) -> Break {
    raise(args).unwrap_or_else(Break::from)
}

pub(super) fn builtin_exit(args: &[Value], _env: &mut Shell) -> Settled<Value> {
    let status = args[0].status("exit")?.expect_in("exit", 0, 255)?;
    Err(Break::Escape(Escape::Exit(status)))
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
    mooring.surface(&args[0]);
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
/// seen too late. An answer follows its question, so what already waits there is
/// discarded first, and not after: a quick reply must survive.
pub(super) fn builtin_ask(args: &[Value], mooring: &Mooring, shell: &Shell) -> Settled<Value> {
    let prompt = &args[0];
    let terminal = mooring
        .terminal_access
        .reach(shell.session.terminal_lease.as_ref(), &mooring.home)
        .and_then(TerminalPermit::foreground)
        .ok_or_else(|| Error::new(StateFailure::TerminalDenied))?;
    terminal
        .discard_input()
        .map_err(|e| Error::io(IoOperation::Read, IoSubject::Terminal, &e).with_context("ask"))?;
    let question = prompt.to_string();
    terminal
        .output
        .try_clone()
        .and_then(|tty| {
            let tty = Sink::File(Arc::new(tty));
            Ok(tty.write_under(&shell.dynamic.control.scope, question.as_bytes())?)
        })
        .map_err(|e| match e.downcast::<Cancellation>() {
            Ok(stop) => Break::from(stop),
            Err(e) => Error::io(IoOperation::Write, IoSubject::Terminal, &e)
                .with_context("ask")
                .into(),
        })?;
    let mut line = terminal
        .input
        .try_clone()
        .and_then(|input| read_answer(input, &shell.dynamic.control.scope))
        .map_err(|e| read_failure(e, IoSubject::Terminal, "ask"))?;
    if line.is_empty() {
        return Err(Error::new(StateFailure::TerminalEof).into());
    }
    line.truncate(crate::io::without_terminator(line.as_bytes()).len());
    Ok(Value::string(line))
}

/// One line with its terminator; empty at EOF.
/// A canonical terminal read returns at most one line, so none is read past.
fn read_answer(tty: File, scope: &Scope) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(SourceReader::file(tty).interruptible(scope.clone())).read_line(&mut line)?;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::{Failure, InvalidCause};
    use std::num::NonZeroU8;

    fn status(n: u8) -> NonZeroU8 {
        NonZeroU8::new(n).unwrap()
    }

    fn with_status(record: ErrorRecord, status: impl Datum) -> Value {
        let status = status.encode();
        Value::from(crate::test_helper::with_field(
            record.encode(),
            "status",
            status,
        ))
    }

    /// Written by hand, or caught, a raised record stands as it is.
    #[test]
    fn a_raised_record_stands() {
        let shell = crate::test_helper::core_shell();
        let site = crate::test_helper::site;
        let caught = |code| {
            let reason = Reason::process("tool", Failure::Exited(code));
            ErrorFact::new(reason, "wrapper".into(), site()).record()
        };
        let by_hand = ErrorRecord {
            frame: "stated".into(),
            message: "nope".into(),
            status: status(255),
            site: site(),
        };
        for record in [by_hand, caught(3), caught(-1), caught(i32::MIN)] {
            let Break::Error(raised) = builtin_raise(&[Value::from_datum(record.clone())]) else {
                panic!("a raised record is an error")
            };
            let reason = Reason::raised(record.status, record.message.clone());
            assert_eq!(raised.reason, reason);
            assert_eq!(raised.fact(&shell), record.raised());
        }
    }

    /// No failure exits zero, and a status is one byte.
    #[test]
    fn raise_refuses_what_is_no_failure() {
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
        for status in [0, 256] {
            for value in [
                with_status(record(), status),
                with_status(record(), status.to_string()),
            ] {
                assert!(matches!(refusal(value), InvalidCause::Decode(_)));
            }
        }
        let unread = refusal(with_status(record(), "nope".to_owned()));
        assert!(matches!(unread, InvalidCause::Number { .. }));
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
        let error = answer.expect_err("stopped");
        assert!(error.downcast::<crate::process::Cancellation>().is_ok());
    }

    #[cfg(all(test, unix))]
    #[allow(clippy::disallowed_methods, reason = "test code")]
    mod at_the_terminal {
        use crate::fact::{IoOperation, Reason, StateFailure};
        use crate::process::{CancelCause, Launch, SessionScope, TerminalLease};
        use crate::protocol::Run;
        use crate::shell::runtime::{End, Shell};
        use crate::test_helper::terminal::{self, Mode, PrivatePty};
        use crate::{TerminalAccess, source::SourceOrigin};
        use std::fs::File;

        /// A session leasing `terminal`.
        fn leasing(terminal: File) -> Shell {
            let mut shell = crate::test_helper::fresh_shell();
            shell.session.terminal_lease = Some(TerminalLease::new(terminal));
            shell
        }

        fn run(source: &str, terminal: TerminalAccess) -> Run {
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
            use TerminalAccess::{Denied, Leased};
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

        /// Neither a whole line nor an unfinished one typed before the question
        /// is part of the answer.
        #[test]
        fn ask_discards_what_was_typed_before_its_question() {
            terminal::isolated(
                "shell::builtins::misc::tests::at_the_terminal::ask_discards_what_was_typed_before_its_question",
                Mode::Controlling,
                |pty: &PrivatePty| {
                    let mut shell = leasing(pty.slave().try_clone().unwrap());
                    // The echo says the line discipline holds the keys.
                    pty.type_keys("early\n2");
                    assert_eq!(pty.shown_until("2"), "early\r\n");
                    let ending = std::thread::scope(|threads| {
                        threads.spawn(|| {
                            pty.shown_until("name? ");
                            pty.type_keys("2\n");
                        });
                        let run = run(r#"ask "name? ""#, TerminalAccess::Leased);
                        shell.run(run).expect_ran()
                    });
                    match ending {
                        End::Ok(answer) => assert_eq!(answer.as_str("ask").unwrap(), "2"),
                        other => panic!("expected an answer, got {other:?}"),
                    }
                },
            );
        }

        /// The prompt is shown before the answer is awaited; the wait ends
        /// with a line, the end of input or a stop. A prompt that cannot be
        /// written fails the `ask`, with what waited already discarded.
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
                            let run = run(r#"ask "name? ""#, TerminalAccess::Leased);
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
                    let run = run(r#"ask "name? ""#, TerminalAccess::Leased);
                    let reason = refusal(leasing(read_only).run(run).expect_ran());
                    assert!(
                        matches!(&reason, Reason::Io(failure) if failure.operation == IoOperation::Write),
                        "{reason:?}"
                    );
                    assert_eq!(pty.unread(), "");
                },
            );
        }
    }
}
