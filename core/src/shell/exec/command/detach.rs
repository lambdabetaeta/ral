//! `detach`: start a program the session will not own.

use super::{Command, Prepared};
use crate::authority::policy::{Flag, ShellVerb};
use crate::error::Error;
use crate::fact::{DetachedPidFailure, LaunchFailure, Reason, Receipt};
use crate::ir::{CommandName, ValClos};
use crate::process::{Ownership, Scope, StdioSpec, group::Survivor};
use crate::shell::runtime::{CommandOrigin, Mooring, Settled, Shell};

/// `detach <desc> <program> <args>`: resolve `program` as `^program` would,
/// and return the receipt `[pid: Int, desc: String]`. The session never waits for,
/// signals or reaps it.
pub(in crate::shell) fn detach(
    desc: &str,
    program: &str,
    argv: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    shell.check(Flag::Shell(ShellVerb::Detach), "detach")?;
    // The kernel would contain it anyway; refusing keeps the message honest.
    #[cfg(target_os = "linux")]
    if let Some(domain) = crate::process::domain::enclosing() {
        let refusal = Reason::Launch(Box::new(LaunchFailure::DetachInDomain(domain)));
        return Err(Error::new(refusal).with_context("detach").into());
    }
    let command = Command::from_name(&CommandName::of(program), &shell.context)
        .lookup(&shell.context.grants, shell.baseline())
        .admit(mooring, shell)?;
    let origin = CommandOrigin::Detached;
    command.with_record(argv, origin, None, mooring, shell, |command, shell| {
        let pid = command
            .prepare(argv, Ownership::Surrendered, shell)?
            .detach(&shell.scope)?;
        Ok(ValClos::from_datum(Receipt {
            pid,
            desc: desc.into(),
        }))
    })
}

impl Prepared {
    /// Spawn detached, with null streams, and return the pid. Private to
    /// this file, so only the builtin above, after its permission check,
    /// can detach anything.
    fn detach(self, scope: &Scope) -> Settled<u32> {
        let Self {
            mut launch,
            confinement,
            program,
        } = self;
        launch
            .launch_mut()
            .stdin(StdioSpec::Null)
            .stdout(StdioSpec::Null)
            .stderr(StdioSpec::Null);
        let survivor = launch
            .spawn_detached(scope)
            .map_err(|why| program.unstarted(why, &confinement))?;
        match survivor {
            Survivor::Named(pid) => Ok(pid),
            Survivor::Unnamed(cause) => Err(Error::new(Reason::Launch(Box::new(
                LaunchFailure::DetachedPid(DetachedPidFailure {
                    program: program.shown,
                    cause,
                }),
            )))
            .into()),
        }
    }
}
