//! Begin command audit after admission. Refusals produce grant checks only.
//! Pipeline stages retain the record after the launch frame closes and end
//! it at settlement; standalone commands and `detach` end it in their frame.

use super::capture::with_audit_capture;
use super::command::Command;
use crate::authority::policy::Admitted;
use crate::error::Error;
use crate::fact::{self, AuditIo, ExitCode, Observation, Observed};
use crate::shell::runtime::{Break, CommandOrigin, Mooring, Settled, Shell, Value, epoch_us};
use crate::source::{CallSite, Span};

/// A command observation enabled by the audit policy at launch.
pub(super) struct CommandRecord(Option<Begun>);

struct Begun {
    site: CallSite,
    time: i64,
    dir: String,
    shown: String,
    args: Vec<String>,
    origin: CommandOrigin,
}

impl CommandRecord {
    /// Capture the launch site and time. Render argv only when audit is enabled.
    pub(super) fn begin(
        command: &Command<Result<Admitted, Error>>,
        args: &[Value],
        origin: CommandOrigin,
        mooring: &Mooring,
        shell: &Shell,
    ) -> Self {
        Self(shell.listening(Some(mooring)).then(|| Begun {
            site: shell.call_site(),
            time: epoch_us(),
            dir: crate::path::shown(shell.cwd()),
            shown: command.shown.clone(),
            args: Value::render_argv(args),
            origin,
        }))
    }

    /// Build the observation for later publication, with status zero on success.
    pub(super) fn end(
        self,
        broke: Option<&Break>,
        io: AuditIo,
        shell: &Shell,
    ) -> Option<Observation> {
        let Begun {
            site,
            time,
            dir,
            shown,
            args,
            origin,
        } = self.0?;
        let error = broke.map(|b| match b {
            Break::Error(e) => e.describe().into_owned(),
            Break::Escape(e) => e.to_string(),
        });
        let status = broke.map_or(0, ExitCode::code);
        let command = fact::Command::new(&shown, args, status, origin, io, error);
        Some(Observation::spanning(
            site,
            time,
            epoch_us(),
            dir,
            shell.dynamic_env.principal(),
            Observed::Command(command),
        ))
    }

    /// Finish and publish the observation.
    pub(super) fn close(
        self,
        broke: Option<&Break>,
        io: AuditIo,
        mooring: &Mooring,
        shell: &mut Shell,
    ) {
        if let Some(observation) = self.end(broke, io, shell) {
            shell.observe_stamped(Some(mooring), observation);
        }
    }

    #[cfg(test)]
    pub(super) fn silent() -> Self {
        Self(None)
    }

    /// The record of `shown args…` begun at `time`, at the current site.
    #[cfg(test)]
    pub(super) fn begun_at(time: i64, shown: &str, args: &[&str], shell: &Shell) -> Self {
        Self(Some(Begun {
            site: shell.call_site(),
            time,
            dir: crate::path::shown(shell.cwd()),
            shown: shown.into(),
            args: args.iter().map(|&arg| arg.into()).collect(),
            origin: CommandOrigin::External,
        }))
    }
}

impl Command<Result<Admitted, Error>> {
    /// Start and end audit in the command's frame, which also claims failures
    /// and stops.
    pub(super) fn with_record(
        self,
        args: &[Value],
        origin: CommandOrigin,
        span: Option<Span>,
        mooring: &Mooring,
        shell: &mut Shell,
        launch: impl FnOnce(Self, &mut Shell) -> Settled<Value>,
    ) -> Settled<Value> {
        let shown = self.shown.clone();
        shell.at_site(shown.clone(), span, |shell| {
            let record = CommandRecord::begin(&self, args, origin, mooring, shell);
            let (result, io) = with_audit_capture(shell, |shell| launch(self, shell));
            let result = result.map_err(|b| b.locate(&shown, span, shell));
            record.close(result.as_ref().err(), io, mooring, shell);
            result
        })
    }
}
