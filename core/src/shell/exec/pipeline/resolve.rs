//! Choose how to launch each stage before opening the pipes.

use super::super::command::Command;
use super::super::resolve::Resolution;
use crate::authority::policy::Admitted;
use crate::error::Error;
use crate::ir::{CommandWord, Comp, CompKind, Exec, Val, is_synthetic};
use crate::shell::runtime::{Break, Env, Mooring, Settled, Shell, Value};
use crate::source::Span;
use crate::syntax::{Pattern, Redirects};
use std::sync::Arc;

/// `Direct` evaluates argv here and leaves its validation to
/// `Command::prepare`; `Thread` evaluates the whole stage on its own thread.
#[derive(Debug)]
pub(super) enum StageLaunch {
    Direct {
        command: Command<Result<Admitted, Error>>,
        args: Vec<Value>,
    },
    Thread,
}

/// The command a stage is, past the binds its computed arguments were hoisted
/// into. `None` too if they make its head: then only the stage can name the
/// program.
fn command_of(mut stage: &Comp) -> Option<(&Exec, Option<Span>)> {
    let mut hoisted = Vec::new();
    while let CompKind::Bind { pattern, rest, .. } = &stage.item
        && let Pattern::Name(name) = &**pattern
        && is_synthetic(name)
    {
        hoisted.push(name);
        stage = rest;
    }
    let CompKind::Exec(exec) = &stage.item else {
        return None;
    };
    if let CommandWord::Program { text, .. } = &exec.head
        && let Val::Variable(name) = &text.item
        && hoisted.contains(&name)
    {
        return None;
    }
    Some((exec, stage.span))
}

/// The program of a stage that is a command is looked up and judged here, so
/// a missing or refused one starts no stage. Redirects, computed arguments,
/// byte audit and a watched output need a shell's streams, hence a thread, whose
/// own lookup is the one that runs.
fn resolve_launch(
    stage: &Comp,
    env: &Env,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<StageLaunch> {
    let Some((exec, span)) = command_of(stage) else {
        return Ok(StageLaunch::Thread);
    };
    let resolution = Resolution::of(&exec.head, env, shell)
        .map_err(|error| Break::from(error).locate(exec.head.written(), span, shell))?;
    let Resolution::Program(name) = resolution else {
        return Ok(StageLaunch::Thread);
    };
    let command = shell
        .at_site(name.clone(), span, |shell| {
            Command::judge(&name, exec, mooring, shell)
        })
        .map_err(|broke| broke.locate(&name, span, shell))?;
    // Computed arguments are still unknown.
    let args = matches!(stage.item, CompKind::Exec(_))
        .then(|| Value::close_argv(&exec.argv, env, shell.sig()))
        .transpose()
        .map_err(|error| Break::from(error).locate(&name, span, shell))?;
    if command.state().is_err() {
        // To run a missing program is to record its failure.
        return command
            .run(
                &args.unwrap_or_default(),
                &Redirects::default(),
                span,
                None,
                mooring,
                shell,
            )
            .map(|_| StageLaunch::Thread);
    }
    Ok(match args {
        Some(args)
            if exec.redirects.is_empty()
                && !shell.local.audit.captures_bytes()
                && !matches!(
                    shell.dynamic.control.io.stdout,
                    crate::io::Sink::Watch { .. }
                ) =>
        {
            StageLaunch::Direct { command, args }
        }
        _ => StageLaunch::Thread,
    })
}

pub(super) fn resolve_pipeline(
    stages: &[Arc<Comp>],
    env: &Env,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Vec<StageLaunch>> {
    stages
        .iter()
        .map(|stage| resolve_launch(stage, env, mooring, shell))
        .collect()
}
