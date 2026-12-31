//! The REPL's [`Host`]: it answers the engine's history, plugin-state and
//! clipboard enquiries, renders what the engine surfaces, and is the one place
//! every plugin hook's dispatch goes through.

use clipboard::{Clipboard, CopyExtent};
use ral_core::TerminalAccess;
use ral_core::carrier::{Disconnect, DispatchLoss, Host, Transport, dispatch_to_report};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::errln;
use ral_core::error::Error;
use ral_core::fact::{ProtocolData, ProtocolFailure, Reason};
use ral_core::io::ansi::{self, DIM, RESET};
use ral_core::io::terminal::ui_color;
use ral_core::io::{Sink, say, write_stdout};
use ral_core::process::{CancelCause, Scope, until_a_signal};
use ral_core::protocol::probe::{WorkerRow, WorkerState};
use ral_core::protocol::{Ending, Program, Report, Run, RunResult};
use ral_core::shell::runtime::{
    DoneEvent, EventSink, HookName, HookPayload, SessionHost, SurfaceSink, Surfaced,
};
use ral_core::source::SourceOrigin;
use ral_core::sync::LockExt as _;
use ral_core::text::plural;
use std::io;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::above_prompt::AbovePromptPrinter;
use super::history::History;
use super::plugin::{Hook, Plugins};
use crate::protocol::enquiry::{ClipboardReq, Enquiry};
use crate::protocol::failure::{EditorFailure, RalFailure};
use crate::protocol::plugin::PluginHook;

pub(crate) struct ReplHost {
    /// Told once, in the boot answer.
    plugins: OnceLock<Plugins>,
    pub(super) above: AbovePromptPrinter,
    pub(super) history: Mutex<History>,
    /// The session prompt's latest fault, so a broken prompt says so once.
    prompt_fault: Mutex<Option<String>>,
    clipboard: Mutex<Clipboard>,
    settled: Mutex<Vec<DoneEvent>>,
}

/// A run of a registered hook: its registered policy decides capture,
/// terminal authority, and whether it runs aside.
pub(super) fn hook_run(program: Program, wall: Option<Duration>) -> Run {
    Run {
        terminal: TerminalAccess::Denied,
        wall,
        ..Run::foreground(program, SourceOrigin::named("<hook>"))
    }
}

impl ReplHost {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            plugins: OnceLock::new(),
            above: AbovePromptPrinter::default(),
            history: Mutex::default(),
            prompt_fault: Mutex::default(),
            clipboard: Mutex::new(Clipboard::new(
                ral_core::host::var("SSH_CONNECTION").is_some(),
            )),
            settled: Mutex::default(),
        })
    }

    /// Record the session prompt's latest `fault`: the one to print, if it
    /// is not the one already printed.
    pub(super) fn prompt_fault(&self, fault: Option<String>) -> Option<String> {
        let mut last = self.prompt_fault.lock_ignore_poison();
        if *last == fault {
            return None;
        }
        last.clone_from(&fault);
        fault
    }

    /// Seat the plugins' hooks, warning of the keys that can never fire.
    pub(crate) fn install(&self, told: Vec<PluginHook>) {
        for warning in self.plugins.get_or_init(|| Plugins::new(told)).shadowed() {
            errln!("{warning}");
        }
    }

    pub(super) fn plugins(&self) -> &Plugins {
        self.plugins.get_or_init(Plugins::default)
    }

    pub(crate) fn dispatch(
        self: &Arc<Self>,
        t: &dyn Transport,
        run: Run,
        within: &Scope,
    ) -> Result<Report, Disconnect> {
        let mut call = ReplCall {
            host: self,
            hook: None,
        };
        dispatch_to_report(t, run, &mut call, within).map_err(DispatchLoss::into_disconnect)
    }

    /// Run a plugin's `hook` on `payload`: its result, or the fault to report.
    pub(super) fn fire<P: HookPayload>(
        self: &Arc<Self>,
        t: &dyn Transport,
        hook: &Hook,
        payload: P,
        wall: Option<Duration>,
        within: &Scope,
    ) -> Result<P::Result, String> {
        let program = Program::Hook {
            name: hook.name.clone(),
            args: vec![payload.encode()],
        };
        let mut call = ReplCall {
            host: self,
            hook: Some(hook),
        };
        let report = dispatch_to_report(t, hook_run(program, wall), &mut call, within)
            .map_err(DispatchLoss::into_disconnect);
        settle(&hook.name, wall, report).map(|value| {
            P::Result::decode(&value).expect("the rc's type holds every hook's result (SPEC §25.4)")
        })
    }

    /// Run one of the rc's own hooks.
    pub(super) fn run_hook(
        self: &Arc<Self>,
        t: &dyn Transport,
        name: &HookName,
        args: Vec<FOValue>,
        within: &Scope,
    ) -> Result<FOValue, String> {
        let program = Program::Hook {
            name: name.clone(),
            args,
        };
        let report = self.dispatch(t, hook_run(program, None), within);
        settle(name, None, report)
    }

    /// The `done`s held since the last prompt, one faint line each for a result
    /// still unclaimed: an already awaited or cancelled worker is not announced.
    pub(super) fn announce_settled(&self, t: &dyn Transport) {
        let settled = std::mem::take(&mut *self.settled.lock_ignore_poison());
        if settled.is_empty() {
            return;
        }
        let Ok(rows) = t.workers() else { return };
        for done in settled {
            if done.unclaimed_in(&rows) {
                let color = ui_color();
                let (dim, reset) = (ansi::when(color, DIM), ansi::when(color, RESET));
                let note = format!(
                    "{dim}note: worker #{} ({}) {}{reset}\n",
                    done.id.0,
                    done.title,
                    done.outcome.said()
                );
                let _ = self.above.print(&until_a_signal(), note);
            }
        }
    }

    fn render(&self, v: &Surfaced, scope: &Scope) -> io::Result<()> {
        if let Some(line) = crate::surface::watch_line(v) {
            return self.above.print(scope, line + "\n");
        }
        if let Some(note) = crate::surface::dropped(v) {
            say(scope, Sink::Stderr, &format!("{note}\n"));
        }
        Ok(())
    }
}

/// The value of `name`'s run, or the fault to report, which names it.
fn settle(
    name: &HookName,
    wall: Option<Duration>,
    report: Result<Report, Disconnect>,
) -> Result<FOValue, String> {
    let label = name.fault_label();
    let fault = match report {
        Err(cause) => format!("ral: {cause}"),
        Ok(Report::Checked { .. }) => "ral: expected a hook result, received a check report".into(),
        Ok(Report::Static { rendered, .. } | Report::Faulted { rendered, .. }) => rendered,
        Ok(Report::Ran(RunResult {
            ending, rendered, ..
        })) => match ending {
            Ending::Ok(value) => return Ok(value),
            Ending::Exited(_) => format!("{label}: `exit` does not end a session from a hook"),
            Ending::Stopped(CancelCause::TimedOut) => {
                let budget = wall.unwrap_or_default().as_millis();
                format!("{label} ran over its {budget}ms\n{rendered}")
            }
            Ending::Stopped(_) => format!("{label} was stopped\n{rendered}"),
            Ending::Err(_) | Ending::Panic(_) => rendered,
        },
    };
    Err(fault.trim_end().to_owned())
}

struct ReplCall<'a> {
    host: &'a Arc<ReplHost>,
    /// The plugin hook being run, if it is one.
    hook: Option<&'a Hook>,
}

impl ReplCall<'_> {
    /// The running plugin's place in `plugins:`, which its state cell goes by.
    fn place(&self) -> Result<usize, Error> {
        self.hook
            .map(|hook| hook.place)
            .ok_or_else(|| Error::new(Reason::host(&RalFailure::Editor(EditorFailure::NoPlugin))))
    }
}

impl Host for ReplCall<'_> {
    fn listener(&self) -> SurfaceSink {
        self.host.clone()
    }

    fn enquire(&mut self, req: FOValue, scope: &Scope) -> Result<FOValue, Error> {
        match Enquiry::decode(&req).map_err(|cause| {
            Error::new(ProtocolFailure::Decode {
                kind: ProtocolData::Request,
                operation: "repl".into(),
                cause,
            })
        })? {
            Enquiry::History { prefix, limit } => Ok(self
                .host
                .history
                .lock_ignore_poison()
                .matching(&prefix, limit)
                .encode()),
            Enquiry::State => {
                let place = self.place()?;
                let cells = &self.host.plugins().cells;
                let cell = cells.lock_ignore_poison().get(&place).cloned();
                Ok(cell.encode())
            }
            Enquiry::SetState(value) => {
                let place = self.place()?;
                let cells = &self.host.plugins().cells;
                cells.lock_ignore_poison().insert(place, value);
                Ok(FOValue::Unit)
            }
            Enquiry::Clipboard(ClipboardReq { text, osc52 }) => {
                let write = |bytes: &[u8]| write_stdout(scope, bytes);
                let terminal: Option<&clipboard::Terminal<'_>> = osc52.then_some(&write);
                let copied = (self.host.clipboard.lock_ignore_poison()).copy(&text, terminal);
                let whole = matches!(copied, Ok(CopyExtent::Whole));
                Ok(whole.encode())
            }
        }
    }
}

impl EventSink for ReplHost {
    fn emit(&self, val: Surfaced, scope: &Scope) {
        let _ = self.render(&val, scope);
    }
}

impl SessionHost for ReplHost {
    fn deliver(&self, scope: &Scope, batch: Vec<Surfaced>) -> io::Result<()> {
        batch.into_iter().try_for_each(|v| match v {
            Surfaced::Done(done) => {
                self.settled.lock_ignore_poison().push(done);
                Ok(())
            }
            v => self.render(&v, scope),
        })
    }
}

/// Compose the shell-exit notice: one compact line naming every worker still
/// running when the REPL tears down, or `None` when none are — POSIX's "you
/// have stopped jobs" register for the worker population. It announces the
/// sweep the engine performs as it drops, never performs one itself.
pub(crate) fn teardown_notice(workers: &[WorkerRow]) -> Option<String> {
    let running: Vec<String> = workers
        .iter()
        .filter(|row| matches!(row.state, WorkerState::Running | WorkerState::Stopping))
        .map(|row| format!("#{} ({})", row.id, row.title))
        .collect();
    if running.is_empty() {
        return None;
    }
    Some(format!(
        "ral: taking down {} still running: {}",
        plural(running.len(), "worker"),
        running.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::shell::runtime::Done;

    #[test]
    fn teardown_notice_names_live_workers_only() {
        let row = |id, title: &str, state| WorkerRow {
            id,
            title: title.into(),
            owner: ral_core::shell::runtime::Owner::Session,
            state,
            started: 0,
            elapsed: ral_core::data::Finite::from(0),
            settled: None,
            retention_left: None,
        };
        let ready = row(1, "done", WorkerState::Ready(Done::Ok(())));
        assert_eq!(teardown_notice(&[]), None);
        assert_eq!(teardown_notice(std::slice::from_ref(&ready)), None);
        assert_eq!(
            teardown_notice(&[
                row(2, "going", WorkerState::Running),
                row(9, "serving", WorkerState::Stopping),
                ready,
            ])
            .as_deref(),
            Some("ral: taking down 2 workers still running: #2 (going), #9 (serving)")
        );
    }

    /// A prompt fault prints when it changes: once while it repeats, again
    /// when it differs, and again after a render that did not fail.
    #[test]
    fn a_prompt_fault_prints_when_it_changes() {
        let host = ReplHost::new();
        let boom = || Some("prompt: boom".to_string());
        assert_eq!(host.prompt_fault(boom()), boom());
        assert_eq!(host.prompt_fault(boom()), None);
        assert_eq!(
            host.prompt_fault(Some("prompt: bang".into())).as_deref(),
            Some("prompt: bang")
        );
        assert_eq!(host.prompt_fault(None), None);
        assert_eq!(host.prompt_fault(boom()), boom());
    }

    #[test]
    fn a_state_cell_outside_a_plugins_hook_is_refused() {
        let host = ReplHost::new();
        let mut call = ReplCall {
            host: &host,
            hook: None,
        };
        for request in [Enquiry::State, Enquiry::SetState(FOValue::Unit)] {
            let err = call
                .enquire(request.encode(), &until_a_signal())
                .expect_err("no plugin");
            let no_plugin = RalFailure::Editor(EditorFailure::NoPlugin);
            assert_eq!(err.reason, Reason::host(&no_plugin));
        }
    }

    /// The host searches: only what was asked for crosses to the engine.
    #[test]
    fn a_history_enquiry_is_answered_with_its_matches_alone() {
        let host = ReplHost::new();
        for line in ["git a", "git b", "ls"] {
            host.history.lock_ignore_poison().record(line).unwrap();
        }
        let mut call = ReplCall {
            host: &host,
            hook: None,
        };
        let request = Enquiry::History {
            prefix: "git".into(),
            limit: Some(1),
        };
        let answer = call.enquire(request.encode(), &until_a_signal()).unwrap();
        assert_eq!(answer, vec!["git b".to_owned()].encode());
    }
}
