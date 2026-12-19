//! Choose how to launch each stage before opening the pipes.

use super::super::command::{Command, Request};
use super::super::resolve::Resolution;
use crate::ir::{Comp, CompKind};
use crate::shell::runtime::{Break, Env, Settled, Shell, Value};
use std::sync::Arc;

/// `Direct` evaluates argv here; `Thread` evaluates it on the stage thread.
/// Both leave argument validation to `Command::prepare`.
#[derive(Debug)]
pub(super) enum StageLaunch {
    Direct {
        command: Command<Request>,
        args: Vec<Value>,
    },
    Thread,
}

/// Redirects and byte audit require a shell's streams, so they run on a
/// stage thread. Grant admission is deferred until launch.
fn resolve_launch(stage: &Comp, env: &Env, shell: &Shell) -> Settled<StageLaunch> {
    let CompKind::Exec(exec) = &stage.item else {
        return Ok(StageLaunch::Thread);
    };
    let Resolution::External(command) = Resolution::of(&exec.head, env, shell) else {
        return Ok(StageLaunch::Thread);
    };
    if !exec.redirects.is_empty() || shell.local.audit.captures_bytes() {
        return Ok(StageLaunch::Thread);
    }
    Ok(StageLaunch::Direct {
        command,
        args: Value::close_argv(&exec.argv, env, shell.sig()).map_err(|error| {
            Break::from(error).locate(&exec.head.name().written(), stage.span, shell)
        })?,
    })
}

pub(super) fn resolve_pipeline(
    stages: &[Arc<Comp>],
    env: &Env,
    shell: &Shell,
) -> Settled<Vec<StageLaunch>> {
    stages
        .iter()
        .map(|stage| resolve_launch(stage, env, shell))
        .collect()
}
