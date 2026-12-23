//! The REPL's [`Host`]: it answers the engine's editor, plugin-state and
//! clipboard enquiries, renders what the engine surfaces, and is the one place
//! every plugin hook's dispatch goes through.

use clipboard::{Clipboard, Copied};
use ral_core::RequestedTerminalAccess;
use ral_core::carrier::{Disconnect, DispatchLoss, Host, Transport, dispatch_to_report};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::errln;
use ral_core::error::Error;
use ral_core::fact::{ProtocolData, ProtocolFailure, Reason};
use ral_core::io::ansi::{self, DIM, RESET};
use ral_core::io::terminal::ui_color;
use ral_core::process::CancelCause;
use ral_core::protocol::probe::{WorkerRow, WorkerState};
use ral_core::protocol::{Ending, Program, Ran, Report, Run};
use ral_core::shell::runtime::{DeferredSink, DoneEvent, HookName, HookPayload};
use ral_core::source::SourceOrigin;
use ral_core::sync::LockExt as _;
use ral_core::text::plural;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::above::Above;
use super::history::History;
use super::plugin::editor::PluginContext;
use super::plugin::{Hook, PluginRuntime, Plugins};
use crate::protocol::enquiry::{ClipboardReq, Enquiry};
use crate::protocol::failure::{EditorFailure, RalFailure};
use crate::protocol::plugin::PluginHook;

pub(crate) struct ReplHost {
    pub(crate) runtime: Mutex<PluginRuntime>,
    /// Told once, in the boot answer.
    plugins: OnceLock<Plugins>,
    pub(super) above: Above,
    pub(super) history: Mutex<History>,
    /// The session prompt's latest fault, so a broken prompt says so once.
    prompt_fault: Mutex<Option<String>>,
    clipboard: Mutex<Clipboard>,
    settled: Mutex<Vec<DoneEvent>>,
}

/// How a hook run ended, settling on a `T`.  An `exit` from a hook is
/// ignored.  A fault is rendered by the engine and labelled with the hook's
/// name; a stop is reported like a fault but is nobody's fault.
pub(super) enum Outcome<T = FOValue> {
    Settled(T),
    Exited,
    Faulted(String),
    Walled(String),
    Stopped(String),
}

impl Outcome {
    /// This outcome with its value decoded as the result its hook was held
    /// to: every hook decoded is the rc's, its type checked.
    pub(super) fn decode<R: Datum>(self) -> Outcome<R> {
        match self {
            Self::Settled(value) => Outcome::Settled(
                R::decode(&value).expect("the rc's type holds every hook's result (SPEC §15.6)"),
            ),
            Self::Exited => Outcome::Exited,
            Self::Faulted(f) => Outcome::Faulted(f),
            Self::Walled(f) => Outcome::Walled(f),
            Self::Stopped(f) => Outcome::Stopped(f),
        }
    }
}

/// What one hook dispatch came to.
pub(super) struct HookResult<T = FOValue> {
    pub(super) outcome: Outcome<T>,
    pub(super) ctx: Option<PluginContext>,
}

/// A run of a registered hook: its registered policy decides capture,
/// terminal authority, and whether it runs aside.
pub(super) fn hook_run(program: Program, wall: Option<Duration>) -> Run {
    Run {
        terminal: RequestedTerminalAccess::Denied,
        wall,
        ..Run::foreground(program, SourceOrigin::named("<hook>"))
    }
}

impl ReplHost {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            runtime: Mutex::default(),
            plugins: OnceLock::new(),
            above: Above::default(),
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

    /// Dispatch `run` and return its updated editor context.
    pub(crate) fn dispatch(
        &self,
        t: &dyn Transport,
        run: Run,
        ctx: Option<PluginContext>,
    ) -> (Result<Report, Disconnect>, Option<PluginContext>) {
        self.dispatch_for(t, run, None, ctx)
    }

    /// [`Self::dispatch`], of a plugin's `hook` if one is given.
    fn dispatch_for(
        &self,
        t: &dyn Transport,
        run: Run,
        hook: Option<&Hook>,
        ctx: Option<PluginContext>,
    ) -> (Result<Report, Disconnect>, Option<PluginContext>) {
        let mut call = ReplCall {
            host: self,
            hook,
            editor: ctx,
        };
        let report =
            dispatch_to_report(t, run, &mut call, None).map_err(DispatchLoss::into_disconnect);
        (report, call.editor)
    }

    /// Run a plugin's `hook` on `payload`, settling on its payload's result.
    pub(super) fn run_plugin_hook<P: HookPayload>(
        &self,
        t: &dyn Transport,
        hook: &Hook,
        payload: P,
        wall: Option<Duration>,
        ctx: Option<PluginContext>,
    ) -> HookResult<P::Result> {
        let name = hook.name.clone();
        let args = vec![payload.encode()];
        let HookResult { outcome, ctx } = self.run_hook_for(t, Some(hook), name, args, wall, ctx);
        HookResult {
            outcome: outcome.decode(),
            ctx,
        }
    }

    pub(super) fn run_hook(
        &self,
        t: &dyn Transport,
        name: HookName,
        args: Vec<FOValue>,
        wall: Option<Duration>,
        ctx: Option<PluginContext>,
    ) -> HookResult {
        self.run_hook_for(t, None, name, args, wall, ctx)
    }

    fn run_hook_for(
        &self,
        t: &dyn Transport,
        hook: Option<&Hook>,
        name: HookName,
        args: Vec<FOValue>,
        wall: Option<Duration>,
        ctx: Option<PluginContext>,
    ) -> HookResult {
        let run = hook_run(Program::Hook { name, args }, wall);
        let (report, ctx) = self.dispatch_for(t, run, hook, ctx);
        let mut outcome = match report {
            Err(cause) => Outcome::Faulted(format!("ral: {cause}")),
            Ok(Report::Checked { .. }) => {
                Outcome::Faulted("ral: expected a hook result, received a check report".into())
            }
            Ok(Report::Static { rendered, .. } | Report::Faulted { rendered, .. }) => {
                Outcome::Faulted(rendered)
            }
            Ok(Report::Ran(Ran {
                ending, rendered, ..
            })) => match ending {
                Ending::Ok(value) => Outcome::Settled(value),
                Ending::Exited(_) => Outcome::Exited,
                Ending::Stopped(CancelCause::TimedOut) => Outcome::Walled(rendered),
                Ending::Stopped(_) => Outcome::Stopped(rendered),
                Ending::Err(_) | Ending::Panic(_) => Outcome::Faulted(rendered),
            },
        };
        if let Outcome::Faulted(f) | Outcome::Walled(f) | Outcome::Stopped(f) = &mut outcome {
            f.truncate(f.trim_end().len());
        }
        HookResult { outcome, ctx }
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
                self.above.print(format!(
                    "{dim}note: worker #{} ({}) {}{reset}\n",
                    done.id.0,
                    done.title,
                    done.outcome.said()
                ));
            }
        }
    }

    fn render(&self, v: &FOValue) {
        if let Some(line) = crate::surface::watch_line(v) {
            return self.above.print(line + "\n");
        }
        if let Some(note) = crate::surface::dropped(v) {
            errln!("{note}");
        }
    }
}

struct ReplCall<'a> {
    host: &'a ReplHost,
    /// The plugin hook being run, if it is one.
    hook: Option<&'a Hook>,
    editor: Option<PluginContext>,
}

impl ReplCall<'_> {
    /// The running plugin's name, which its state cell goes by.
    fn plugin(&self) -> Result<String, Error> {
        self.hook
            .map(|hook| hook.plugin.clone())
            .ok_or_else(|| Error::new(Reason::host(&RalFailure::Editor(EditorFailure::NoPlugin))))
    }
}

impl Host for ReplCall<'_> {
    fn surface(&mut self, val: &FOValue) {
        self.host.render(val);
    }

    fn enquire(&mut self, req: FOValue) -> Result<FOValue, Error> {
        match Enquiry::decode(&req).map_err(|cause| {
            Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
                kind: ProtocolData::Request,
                operation: "repl".into(),
                cause,
            })))
        })? {
            Enquiry::Editor(op) => self
                .editor
                .as_mut()
                .ok_or_else(|| {
                    Error::new(Reason::host(&RalFailure::Editor(
                        EditorFailure::NoPluginContext,
                    )))
                })?
                .apply(op, &self.host.history.lock_ignore_poison()),
            Enquiry::State => {
                let plugin = self.plugin()?;
                let cells = &self.host.plugins().cells;
                let cell = cells.lock_ignore_poison().get(&plugin).cloned();
                Ok(cell.encode())
            }
            Enquiry::SetState(value) => {
                let plugin = self.plugin()?;
                let cells = &self.host.plugins().cells;
                cells.lock_ignore_poison().insert(plugin, value);
                Ok(FOValue::Unit)
            }
            Enquiry::Clipboard(ClipboardReq { text, osc52 }) => {
                let whole = matches!(
                    self.host.clipboard.lock_ignore_poison().copy(&text, osc52),
                    Ok(Copied::Whole)
                );
                Ok(whole.encode())
            }
        }
    }
}

impl DeferredSink for ReplHost {
    fn deliver(&self, batch: Vec<FOValue>) {
        for v in &batch {
            if let Some(done) = DoneEvent::from_surface(v) {
                self.settled.lock_ignore_poison().push(done);
            } else {
                self.render(v);
            }
        }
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
    fn an_editor_op_or_state_outside_a_handler_is_refused() {
        let host = ReplHost::new();
        let mut call = ReplCall {
            host: &host,
            hook: None,
            editor: None,
        };
        for (request, failure) in [
            (
                Enquiry::Editor(crate::protocol::enquiry::EditorOp::Get),
                EditorFailure::NoPluginContext,
            ),
            (Enquiry::State, EditorFailure::NoPlugin),
            (Enquiry::SetState(FOValue::Unit), EditorFailure::NoPlugin),
        ] {
            let err = call.enquire(request.encode()).expect_err("no plugin");
            assert_eq!(err.reason, Reason::host(&RalFailure::Editor(failure)));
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
            editor: Some(PluginContext::default()),
        };
        let op = crate::protocol::enquiry::EditorOp::History {
            prefix: "git".into(),
            limit: Some(1),
        };
        let answer = call.enquire(Enquiry::Editor(op).encode()).unwrap();
        assert_eq!(answer, vec!["git b".to_owned()].encode());
    }
}
