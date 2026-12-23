//! Shell code runs on a stage thread; its children join the pipeline's process group.

use super::collect::{SettleOnDrop, Slot, StageObservation};
use super::launch::PipelineLaunch;
use super::route::{ByteIn, ByteOut, HeldEdge};
use crate::io::{Io, Sink};
use crate::ir::Comp;
use crate::process::{CancelCause, POLL_SLICE, ScopeId, ScopeNode};
#[cfg(test)]
use crate::process::{Scope, SessionScope};
#[cfg(test)]
use crate::shell::runtime::Mooring;
use crate::shell::runtime::Settled;
use std::sync::Arc;

/// The parent's handle onto a running stage thread.
pub(super) struct ThreadStage {
    join: Option<std::thread::JoinHandle<()>>,
    home: ScopeNode,
}

impl ThreadStage {
    /// Cancel the stage scope and interrupt pending synchronous I/O on Windows.
    pub(super) fn cancel(&self, cause: CancelCause) {
        self.home.cancel(cause);
        #[cfg(windows)]
        self.interrupt();
    }

    pub(super) fn id(&self) -> ScopeId {
        self.home.id()
    }

    #[cfg(windows)]
    pub(super) fn is_cancelled(&self) -> bool {
        self.home.is_cancelled()
    }

    /// `CancelSynchronousIo` affects pending I/O; new or retried requests
    /// require another interrupt.
    #[cfg(windows)]
    pub(super) fn interrupt(&self) {
        if let Some(join) = &self.join {
            crate::io::interrupt(join);
        }
    }

    /// Reclaims a thread already returning: its `Returned` has arrived.
    pub(super) fn join_after_settled(mut self) {
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    #[cfg(test)]
    pub(super) fn fake() -> (Self, Scope) {
        let node = SessionScope::default().child();
        let view = Scope::clone(&node);
        (
            Self {
                join: None,
                home: node,
            },
            view,
        )
    }
}

impl Drop for ThreadStage {
    /// Join unobserved stages under the cancellation already sent by the collector.
    fn drop(&mut self) {
        if self.join.is_none() {
            return;
        }
        self.cancel(CancelCause::Terminated);
        while self.join.as_ref().is_some_and(|j| !j.is_finished()) {
            #[cfg(windows)]
            self.interrupt();
            std::thread::sleep(POLL_SLICE);
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Give the pipe sink the stage node so it can stop its writer.
pub(super) fn launch_thread_stage(
    stage: &Arc<Comp>,
    stdin: ByteIn,
    stdout: ByteOut,
    pipeline: &PipelineLaunch<'_>,
    slot: Slot,
) -> Settled<(ThreadStage, Option<HeldEdge>)> {
    let node = pipeline.shell.scope.child();
    let stdin = super::launch::stage_stdin(stdin, pipeline.shell, &node, pipeline.input)?;
    let mooring = pipeline
        .mooring
        .for_thread(node.clone(), pipeline.mooring.surface.clone());

    let (stdout, held) = match stdout {
        ByteOut::Parent => (pipeline.shell.io.stdout.clone(), None),
        ByteOut::Downstream { writer, held } => (
            Sink::Pipe {
                writer: Arc::new(writer),
                edge: Arc::clone(&held.edge),
                stage: node.clone(),
            },
            Some(held),
        ),
    };

    let io = Io {
        stdin,
        stdout,
        stderr: pipeline.shell.io.stderr.clone(),
    };
    let membership = pipeline.group.membership(&node);

    let policy = pipeline.shell.local.audit.active_policy();
    let env = pipeline.env.clone();
    let eval = pipeline.eval;
    let comp = Arc::clone(stage);

    let join = pipeline
        .shell
        .spawn_stage(mooring, io, membership, move |mooring, child| {
            // Arm after spawn so a failed launch cannot report an unregistered stage.
            let settle = SettleOnDrop::new(slot);
            child.local.audit.install_active_policy(policy);
            let end = child
                .base(&mooring.home, |child| eval(comp, env, mooring, child))
                .flush_streams(&mut child.io)
                .leaving(&child.session.sources);
            settle.send(StageObservation {
                end,
                audit: child.local.audit.take_trail(),
            });
        })?;

    Ok((
        ThreadStage {
            join: Some(join),
            home: node,
        },
        held,
    ))
}

#[cfg(all(test, windows))]
#[test]
fn a_locally_struck_stage_is_interrupted_without_a_sentinel() {
    use super::collect::CollectState;
    use super::stage::{StageHandle, StageKind};
    use crate::shell::runtime::{End, Value};
    use std::io::Read as _;
    use std::sync::mpsc::RecvTimeoutError;

    crate::isolated!(
        a_locally_struck_stage_is_interrupted_without_a_sentinel,
        || {
            // What each wait below is for, in order: the helper's own deadline
            // then shows the one that did not end.
            const STEPS: [&str; 5] = [
                "the stage thread to reach its first read",
                "an interrupt to abort the first read",
                "another interrupt to abort the second read",
                "the collector to join the stage",
                "the collector to fold",
            ];
            let (step, steps) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let patience = std::time::Duration::from_secs(5);
                let late = (STEPS.iter())
                    .find(|_| steps.recv_timeout(patience) == Err(RecvTimeoutError::Timeout));
                if let Some(late) = late {
                    eprintln!("still waiting after {patience:?} for {late}");
                }
            });

            let home = SessionScope::default().child();
            let (mut idle, _keep_open) = crate::process::cloexec_pipe().unwrap();
            let (mut collect, tx) = CollectState::for_step_test();
            let slot = Slot { ix: 0, tx };
            let returned = SettleOnDrop::new(slot.clone());
            let scope = Scope::clone(&home);
            let read = step.clone();
            let join = std::thread::spawn(move || {
                read.send(()).unwrap();
                // A retried synchronous request requires another interrupt.
                for _ in 0..2 {
                    let err = idle
                        .read(&mut [0])
                        .expect_err("the idle read must be interrupted");
                    assert!(crate::io::aborted(&err), "unexpected read failure: {err}");
                    read.send(()).unwrap();
                }
                returned.send(StageObservation {
                    end: End::settled(scope.poll().map(|()| Value::UNIT).map_err(Into::into)),
                    audit: Vec::new(),
                });
            });
            collect.push(StageHandle::new(
                StageKind::Thread(ThreadStage {
                    join: Some(join),
                    home: home.clone(),
                }),
                None,
                slot,
            ));

            let (_held, writer) = crate::process::cloexec_pipe().unwrap();
            let edge = crate::io::Edge::new();
            edge.mark_dead();
            let mut sink = Sink::Pipe {
                writer: Arc::new(writer),
                edge,
                stage: home.clone(),
            };
            sink.write_under(&home, b"x").expect_err("dead edge");
            assert_eq!(home.cause(), Some(CancelCause::ReaderGone));
            collect.drive();
            step.send(()).unwrap();
            collect
                .fold(&Mooring::adrift(), &mut crate::test_helper::core_shell())
                .expect("the collector forgives the stage's own stop");
            step.send(()).unwrap();
        }
    );
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::group::PipelineGroup;
    use super::*;
    use crate::io::Edge;
    use crate::process::TerminalAccess;
    use crate::shell::runtime::{End, Stop};

    fn compile_one(source: &str) -> Arc<Comp> {
        let ast = crate::syntax::parser::parse(source).expect("parse");
        let top = crate::elaborator::elaborate(&ast, [], None, &mut crate::compile::no_modules)
            .expect("elaborate");
        let [phrase] = top.as_slice() else {
            panic!("expected one phrase, got {top:?}");
        };
        let crate::ir::Phrase::Run(comp) = &phrase.item else {
            panic!("expected a Run phrase, got {:?}", phrase.item);
        };
        comp.clone()
    }

    fn prepared_group() -> PipelineGroup {
        PipelineGroup::prepare(std::sync::mpsc::channel().0, None)
            .expect("anchor spawns")
            .0
    }

    /// A writer end for a stage's stdout on `edge`, and the read end to keep open.
    fn downstream(edge: Arc<Edge>) -> (ByteOut, os_pipe::PipeReader) {
        let (reader, writer) = crate::process::cloexec_pipe().expect("route pipe");
        let held = HeldEdge {
            edge,
            reader: Arc::new(reader.try_clone().expect("hold")),
            listening: std::cell::Cell::default(),
        };
        (ByteOut::Downstream { writer, held }, reader)
    }

    /// Launch `source` on a stage thread under `eval`, strike it, and join it:
    /// its id and what it returned.
    fn returned(
        shell: &mut crate::shell::runtime::Shell,
        source: &str,
        stdout: ByteOut,
        eval: super::super::StageEval,
        strike: impl FnOnce(&ThreadStage),
    ) -> (ScopeId, End) {
        let env = shell.env.clone();
        let pipeline = PipelineLaunch {
            mooring: &Mooring::adrift(),
            shell,
            env: &env,
            eval,
            group: &prepared_group(),
            input: crate::process::TerminalInput::Withheld,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let slot = Slot { ix: 0, tx };
        let stage = compile_one(source);
        let (stage, _held) =
            launch_thread_stage(&stage, ByteIn::Parent, stdout, &pipeline, slot).expect("launch");
        strike(&stage);
        let event = rx.recv_timeout(crate::test_helper::NEVER_RETURNS);
        let Ok(super::super::collect::Event::Returned(_, obs)) = event else {
            panic!("a thread stage must report its return");
        };
        let id = stage.id();
        stage.join_after_settled();
        (id, obs.end)
    }

    #[test]
    fn a_stage_flushes_both_streams_before_returned_and_preserves_the_first_panic() {
        use crate::sync::LockExt;

        for (body_panic, stdout_panic, stderr_panic, expected_panic) in [
            (false, false, false, None),
            (true, false, false, Some("body-panic")),
            (true, true, true, Some("body-panic")),
            (false, true, true, Some("stdout-flush-panic")),
            (false, false, true, Some("stderr-flush-panic")),
        ] {
            let mut shell = crate::test_helper::core_shell();
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            let watch = |name: &'static str, panics: bool| {
                let seen = seen.clone();
                Sink::Watch {
                    line: Arc::new(move |line| {
                        seen.lock_ignore_poison().push((name, line.to_vec()));
                        assert!(!panics, "{name}-flush-panic");
                    }),
                    pending: Vec::new(),
                }
            };
            shell.io.stdout = watch("stdout", stdout_panic);
            shell.io.stderr = watch("stderr", stderr_panic);
            let eval: super::super::StageEval = if body_panic {
                |_, _, _, child| {
                    child.write_stdout(b"out-tail").unwrap();
                    child.write_stderr(b"err-tail").unwrap();
                    panic!("body-panic");
                }
            } else {
                |_, _, _, child| {
                    child.write_stdout(b"out-tail").unwrap();
                    child.write_stderr(b"err-tail").unwrap();
                    Ok(crate::shell::runtime::Value::UNIT)
                }
            };
            let (_, end) = returned(&mut shell, "echo unused", ByteOut::Parent, eval, |_| ());
            assert_eq!(
                *seen.lock_ignore_poison(),
                [
                    ("stdout", b"out-tail".to_vec()),
                    ("stderr", b"err-tail".to_vec())
                ],
                "each tail is attempted once"
            );
            match (end, expected_panic) {
                (End::Ok(_), None) => {}
                (End::Panic(text), Some(expected)) => assert_eq!(text, expected),
                (end, _) => panic!("expected {expected_panic:?}, got {end:?}"),
            }
        }
    }

    #[test]
    fn a_cancelled_spinning_stage_ends() {
        let (stdout, _reader) = downstream(Edge::new());
        let (_, end) = returned(
            &mut crate::test_helper::core_shell(),
            "!{ let go = { |n| go $[$n + 1] }; go 0 }",
            stdout,
            crate::shell::evaluator::machine::evaluate,
            |stage| stage.cancel(CancelCause::ReaderGone),
        );
        assert!(
            matches!(&end, End::Stopped(stop) if stop.cause == CancelCause::ReaderGone),
            "{end:?}"
        );
    }

    #[test]
    fn a_stage_that_discards_a_dead_write_still_returns_its_own_stop() {
        let edge = Edge::new();
        edge.mark_dead();
        let (stdout, _reader) = downstream(edge);
        let (stage, end) = returned(
            &mut crate::test_helper::core_shell(),
            "echo unused",
            stdout,
            |_, _, _, child| {
                let _ = child.write_stdout(b"x");
                Ok(crate::shell::runtime::Value::UNIT)
            },
            |_| (),
        );
        assert!(
            matches!(&end, End::Stopped(Stop {
                cause: CancelCause::ReaderGone,
                owner: Some(owner),
                ..
            }) if *owner == stage),
            "{end:?}"
        );
    }

    /// Nested stage moorings preserve the owner's stdin even when they deny
    /// terminal access.
    #[test]
    fn a_nested_pipeline_retains_its_owners_input_decision() {
        crate::isolated!(a_nested_pipeline_retains_its_owners_input_decision, || {
            use crate::io::Source;
            use crate::process::{GroupOwner, TerminalInput};
            use crate::shell::runtime::Value;

            let nested: super::super::StageEval = |_, env, mooring, shell| {
                assert_eq!(mooring.terminal_access, TerminalAccess::Denied);
                assert!(matches!(shell.group_owner(mooring), GroupOwner::Stage(_)));
                let innermost: super::super::StageEval = |_, _, _, shell| {
                    assert!(!matches!(shell.io.stdin, Source::Reader(_)));
                    Ok(Value::bool(matches!(shell.io.stdin, Source::Terminal)))
                };
                let stages = [compile_one("echo unused")];
                super::super::run(&stages, &env, innermost, mooring, shell)
            };
            let owner = prepared_group();
            for (input, readable) in [
                (TerminalInput::Readable, true),
                (TerminalInput::Withheld, false),
            ] {
                let mut shell = crate::test_helper::core_shell();
                shell.io.stdin = Source::Terminal;
                let stage = shell.scope.child();
                shell.io.stdin =
                    super::super::launch::stage_stdin(ByteIn::Parent, &shell, &stage, input)
                        .expect("owner-selected input");
                shell.local.stage = Some(owner.membership(&stage));
                let env = shell.env.clone();
                let stages = [compile_one("echo unused")];
                let seen = super::super::run(&stages, &env, nested, &Mooring::adrift(), &mut shell);
                assert_eq!(seen.expect("the pipelines run"), Value::bool(readable));
            }
        });
    }
}
