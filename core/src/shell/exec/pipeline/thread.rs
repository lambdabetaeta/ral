//! Shell code runs on a stage thread; its children join the pipeline's process group.

use super::collect::{SettleOnDrop, StageObservation, StageSender};
use super::launch::PipelineLaunch;
use super::route::{ByteIn, ByteOut, HeldEdge};
use crate::io::{Io, Sink};
use crate::ir::Comp;
use crate::process::{CancelCause, ScopeId, ScopeNode};
#[cfg(test)]
use crate::process::{Scope, SessionScope};
use crate::shell::runtime::Settled;
use std::sync::Arc;

/// The parent's handle onto a running stage thread.
pub(super) struct ThreadStage {
    join: Option<std::thread::JoinHandle<()>>,
    home: ScopeNode,
}

impl ThreadStage {
    pub(super) fn cancel(&self, cause: CancelCause) {
        self.home.cancel(cause);
    }

    pub(super) fn id(&self) -> ScopeId {
        self.home.id()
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
        if let Some(join) = self.join.take() {
            self.cancel(CancelCause::Terminated);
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
    sender: StageSender,
) -> Settled<(ThreadStage, Option<HeldEdge>)> {
    let node = pipeline.shell.dynamic.control.scope.child();
    let membership = pipeline.membership(&node, &stdout);
    let stdin = super::launch::stage_stdin(stdin, pipeline.shell, pipeline.input);
    let mooring = pipeline
        .mooring
        .for_thread(node.clone(), pipeline.mooring.surface.clone());

    let (stdout, held) = match stdout {
        ByteOut::Parent => (pipeline.shell.dynamic.control.io.stdout.clone(), None),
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
        stderr: pipeline.shell.dynamic.control.io.stderr.clone(),
    };

    let policy = pipeline.shell.local.audit.active_policy();
    let env = pipeline.env.clone();
    let eval = pipeline.eval;
    let comp = Arc::clone(stage);
    let join = pipeline
        .shell
        .spawn_stage(mooring, io, membership, move |mooring, child| {
            // Arm after spawn so a failed launch cannot report an unregistered stage.
            let settle = SettleOnDrop::new(sender);
            child.local.audit.install_active_policy(policy);
            let mut staged = Vec::new();
            let end = child.base(&mooring.home, |child| {
                eval(comp, env, Some(&mut staged), mooring, child)
            });
            settle.send(StageObservation {
                end,
                audit: child.local.audit.take_trail(),
                staged,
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

#[cfg(all(test, unix))]
mod tests {
    use super::super::group::PipelineGroup;
    use super::*;
    use crate::io::Edge;
    use crate::process::TerminalAccess;
    use crate::shell::runtime::{End, Mooring, Stop};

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
            terminal: crate::process::StageTerminal::Shared,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let sender = StageSender { ix: 0, tx };
        let stage = compile_one(source);
        let (stage, _held) =
            launch_thread_stage(&stage, ByteIn::Parent, stdout, &pipeline, sender).expect("launch");
        strike(&stage);
        let event = rx.recv_timeout(crate::test_helper::NEVER_RETURNS);
        let Ok(super::super::collect::Event::Returned(_, obs)) = event else {
            panic!("a thread stage must report its return");
        };
        let id = stage.id();
        stage.join_after_settled();
        (id, obs.end)
    }

    /// A stage's watched sinks are its worker's, so its end completes no line.
    #[test]
    fn a_stage_leaves_a_watched_line_unfinished() {
        use crate::sync::LockExt;

        let mut shell = crate::test_helper::core_shell();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        shell.control_mut().io_mut().stdout =
            Sink::heard_by(move |line| log.lock_ignore_poison().push(line.to_vec()));
        let eval: super::super::StageEval = |_, _, _, _, child| {
            child.write_stdout(b"one\ntail").unwrap();
            Ok(crate::shell::runtime::Value::UNIT)
        };
        returned(&mut shell, "echo unused", ByteOut::Parent, eval, |_| ());
        assert_eq!(*seen.lock_ignore_poison(), [b"one".to_vec()]);
    }

    #[test]
    fn a_cancelled_spinning_stage_ends() {
        let (stdout, _reader) = downstream(Edge::new());
        let (_, end) = returned(
            &mut crate::test_helper::core_shell(),
            "!{ let go = { |n| go $[$n + 1] }; go $[0] }",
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
            |_, _, _, _, child| {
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
            use crate::process::{TargetGroup, TerminalInput};
            use crate::shell::runtime::Value;

            let nested: super::super::StageEval = |_, env, _, mooring, shell| {
                assert_eq!(mooring.terminal_access, TerminalAccess::Denied);
                assert!(matches!(shell.target_group(mooring), TargetGroup::Stage(_)));
                let innermost: super::super::StageEval = |_, _, _, _, shell| {
                    assert!(!matches!(shell.dynamic.control.io.stdin, Source::Reader(_)));
                    Ok(Value::bool(matches!(
                        shell.dynamic.control.io.stdin,
                        Source::Terminal
                    )))
                };
                let stages = [compile_one("echo unused")];
                super::super::run(&stages, &env, innermost, None, mooring, shell)
            };
            let owner = prepared_group();
            for (input, readable) in [
                (TerminalInput::Readable, true),
                (TerminalInput::Withheld, false),
            ] {
                let mut shell = crate::test_helper::core_shell();
                shell.control_mut().io_mut().stdin = Source::Terminal;
                let stage = shell.dynamic.control.scope.child();
                shell.control_mut().io_mut().stdin =
                    super::super::launch::stage_stdin(ByteIn::Parent, &shell, input);
                shell.local.stage = Some(owner.membership(&stage));
                let env = shell.env.clone();
                let stages = [compile_one("echo unused")];
                let seen =
                    super::super::run(&stages, &env, nested, None, &Mooring::adrift(), &mut shell);
                assert_eq!(seen.expect("the pipelines run"), Value::bool(readable));
            }
        });
    }
}
