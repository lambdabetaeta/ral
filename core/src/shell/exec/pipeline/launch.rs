//! Connect a stage's streams and start its thread or child process.

use super::super::command::{Command, StartFailure};
use super::super::record::CommandRecord;
use super::collect::StageSender;
use super::group::PipelineGroup;
use super::resolve::StageLaunch;
use super::route::{ByteIn, ByteOut, HeldEdge};
use super::stage::{LiveExternal, StageFrame, StageHandle, StageKind};
use super::thread::launch_thread_stage;
use crate::authority::policy::Admitted;
use crate::fact::AuditIo;
use crate::io::child::Connection;
use crate::io::{Source, SourceReader};
use crate::process::{Membership, Ownership, Placement, Scope, StageTerminal, TerminalInput};
use crate::shell::runtime::{CommandOrigin, Env, Error, Mooring, Settled, Shell, Value};
use crate::source::Span;
use std::sync::Arc;

/// The stage's own source: its upstream pipe, else what the parent offers.
pub(super) fn stage_stdin(route: ByteIn, shell: &Shell, input: TerminalInput) -> Settled<Source> {
    let reader = match route {
        ByteIn::Upstream(r) => SourceReader::pipe(r),
        ByteIn::Parent => match shell.io.stdin.offered(input) {
            Source::Empty => return Ok(Source::Empty),
            Source::Terminal => return Ok(Source::Terminal),
            Source::Reader(r) => r.try_clone().map_err(|e| {
                Error::io(
                    crate::fact::IoOperation::Duplicate,
                    crate::fact::IoSubject::Stream(crate::fact::StandardStream::Stdin),
                    &e,
                )
            })?,
        },
    };
    Ok(Source::Reader(reader))
}

pub(super) struct PipelineLaunch<'a> {
    pub(super) mooring: &'a Mooring<'a>,
    pub(super) shell: &'a mut Shell,
    /// The lexical environment captured by thread stages.
    pub(super) env: &'a Env,
    pub(super) eval: super::StageEval,
    pub(super) group: &'a PipelineGroup,
    /// Terminal input policy fixed before launching stages.
    pub(super) input: TerminalInput,
    /// What the stages do with the terminal; a loan is the last one's alone.
    pub(super) terminal: StageTerminal,
}

impl PipelineLaunch<'_> {
    /// The membership of the stage writing to `stdout`, under its `scope`.
    pub(super) fn membership(&self, scope: &Scope, stdout: &ByteOut) -> Membership {
        let terminal = match (&self.terminal, stdout) {
            (StageTerminal::Loan(_), ByteOut::Downstream { .. }) => StageTerminal::Shared,
            (terminal, _) => terminal.clone(),
        };
        self.group.membership(scope).with_terminal(terminal)
    }
}

/// Transfer the writer to the stage and the duplicate read end to the collector.
pub(super) fn spawn_stage(
    stage: &Arc<crate::ir::Comp>,
    launch: StageLaunch,
    (stdin, stdout): (ByteIn, ByteOut),
    pipeline: &mut PipelineLaunch<'_>,
    sender: StageSender,
) -> Result<StageHandle, StartFailure> {
    let name = match (&launch, &stage.item) {
        (StageLaunch::Direct { command, .. }, _) => command.shown.clone(),
        (StageLaunch::Thread, crate::ir::CompKind::Exec(exec)) => exec.head.written().to_string(),
        (StageLaunch::Thread, _) => "pipeline".into(),
    };
    let span = stage.span;
    let (kind, held) = match launch {
        StageLaunch::Direct { command, args } => {
            launch_external_stage(command, &args, span, stdin, stdout, pipeline, &sender)
                .map(|(stage, held)| (StageKind::External(stage), held))
        }
        StageLaunch::Thread => launch_thread_stage(stage, stdin, stdout, pipeline, sender.clone())
            .map(|(stage, held)| (StageKind::Thread(stage), held))
            .map_err(StartFailure::from),
    }
    .map_err(|mut failure| {
        failure.reason = Box::new(failure.reason.locate(&name, span, pipeline.shell));
        failure
    })?;
    Ok(StageHandle::new(kind, held, sender))
}

fn launch_external_stage(
    command: Command<Result<Admitted, Error>>,
    args: &[Value],
    span: Option<Span>,
    stdin: ByteIn,
    stdout: ByteOut,
    pipeline: &mut PipelineLaunch<'_>,
    sender: &StageSender,
) -> Result<(LiveExternal, Option<HeldEdge>), StartFailure> {
    let mooring = pipeline.mooring;
    let membership = pipeline.membership(&pipeline.shell.scope, &stdout);
    let input = pipeline.input;
    let shell = &mut *pipeline.shell;
    shell.at_site(command.shown.clone(), span, |shell| {
        let record = CommandRecord::begin(&command, args, CommandOrigin::External, mooring, shell);
        let launched = (|| -> Result<_, StartFailure> {
            let command = command.called_with(args)?.prepare(Ownership::Kept, shell)?;
            let upstream;
            let stdin = match stdin {
                ByteIn::Upstream(r) => {
                    upstream = Source::Reader(SourceReader::pipe(r));
                    &upstream
                }
                ByteIn::Parent => shell.io.stdin.offered(input),
            };
            let (io, held) = match stdout {
                ByteOut::Parent => (
                    Connection::new(stdin, &shell.io.stdout, &shell.io.stderr),
                    None,
                ),
                ByteOut::Downstream { writer, held } => (
                    Connection::to_pipe(stdin, writer, &shell.io.stderr),
                    Some(held),
                ),
            };
            let placement = Placement::Join(membership);
            let io =
                io.map_err(|e| crate::shell::runtime::Break::from(command.connection_error(&e)))?;
            let started = command.start(io, placement, &shell.scope)?;
            Ok((started, held))
        })();
        match launched {
            Ok((started, held)) => {
                let frame = StageFrame {
                    provenance: shell.frame(),
                    record,
                };
                let run_output =
                    shell.io.stderr.is_stdout() || held.is_none() && shell.io.stdout.is_stdout();
                let stage = started.register(sender, Some(Box::new(frame)), run_output);
                Ok((stage, held))
            }
            Err(broke) => {
                record.close(Some(&broke.reason), AuditIo::default(), mooring, shell);
                Err(broke)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lone child and a nested pipeline both preserve the stage owner's
    /// source, including EOF selected where no terminal is lent.
    #[test]
    fn a_stages_external_reads_the_stages_stdin_however_it_runs() {
        for input in [TerminalInput::Readable, TerminalInput::Withheld] {
            let mut shell = crate::test_helper::core_shell();
            shell.io.stdin = Source::Terminal;
            let given = stage_stdin(ByteIn::Parent, &shell, input).expect("stage_stdin");
            let readable = matches!(input, TerminalInput::Readable);
            assert_eq!(matches!(given, Source::Terminal), readable);
            shell.io.stdin = given;
            // Unix can represent membership with a synthetic group ID.
            #[cfg(unix)]
            {
                let node = shell.scope.child();
                let group = crate::process::Pgid::from_raw(1).expect("positive group");
                shell.local.stage = Some(crate::process::Membership::new(
                    group,
                    crate::process::Scope::clone(&node),
                ));
                let placed = Placement::command(shell.target_group(&Mooring::adrift()));
                assert!(matches!(placed, Placement::Join(_)));
                assert_eq!(
                    matches!(shell.io.stdin.offered(placed.input()), Source::Terminal),
                    readable
                );
            }
            let nested =
                stage_stdin(ByteIn::Parent, &shell, TerminalInput::Readable).expect("stage_stdin");
            assert_eq!(matches!(nested, Source::Terminal), readable);
        }
    }
}
