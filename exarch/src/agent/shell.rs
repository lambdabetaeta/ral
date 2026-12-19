//! One shell call borrows the body and returns it before reading the report.

use crate::agent::digest::render;
use crate::agent::enquiry::{AgentEnquiries, Call, RunHost};
use crate::agent::{Agent, EngineLost};
use crate::bus::Emitter;
use crate::record::{AgentState, EditAuthority, Forensic, Span, Transient};
use crate::shell_eval;
use atomic_refcell::AtomicRefCell;
use ral_core::carrier::{Disconnect, DispatchLoss};
use ral_core::process::Scope;
use ral_core::protocol::Report;
use std::fmt::Write;
use std::sync::Arc;

pub(crate) struct Evaluated {
    pub text: String,
    pub failed: bool,
}

fn finish_evaluated(mut text: String, failed: bool, turn: Option<u64>) -> Evaluated {
    if let Some(turn) = turn {
        let _ = write!(text, "\nTURN: {turn}");
    }
    Evaluated { text, failed }
}

impl Agent {
    /// Replace the engine `cause` disconnected, told as `notice` says; else the
    /// agent's end.
    fn replaced(&mut self, cause: &Disconnect, notice: fn(&Disconnect) -> String) -> String {
        match self.replace_engine(cause.clone()) {
            Ok(()) => notice(cause),
            Err(lost) => EngineLost::running(&lost, self.run_dir()).to_string(),
        }
    }

    pub(crate) fn couple(&self, emit: &Emitter) {
        self.body.log.record_emitter().attach(emit.fleet_sink());
    }

    pub(crate) fn recorder(&self) -> crate::record::Emitter {
        self.body.log.record_emitter()
    }

    pub(crate) fn evict_unbidden(&mut self, span: Span, by: EditAuthority) -> Result<(), String> {
        self.body
            .log
            .evict(span, None, by)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn note_error(&self, message: &str) {
        self.recorder().emit_or_end(Forensic::Error {
            text: message.to_string(),
        });
    }

    pub(crate) fn note(&self, text: String) {
        self.recorder().emit_or_end(Forensic::SystemNote { text });
    }

    pub(crate) fn ral(
        &mut self,
        exchange: &Scope,
        cmd: &str,
        timeout_secs: u64,
        emit: &Emitter,
    ) -> Evaluated {
        self.couple(emit);
        let recorder = self.recorder();
        if let Err(failure) = recorder.sync() {
            return Evaluated {
                text: failure.to_string(),
                failed: true,
            };
        }
        // Recorded before its results, so this is the turn this result closes.
        let turn = self.body.log.context().current_turn();
        let engine = match self.state.live(self.run_dir()) {
            Ok(engine) => engine,
            Err(ended) => return finish_evaluated(ended, true, turn),
        };
        let source = turn.map_or_else(|| "tool call".to_string(), |turn| format!("turn {turn}"));
        let call = Call {
            handle: self.handle.clone(),
            home: self.mailbox.home(),
            fleet: self.fleet.clone(),
            emit: emit.clone(),
            acts: AtomicRefCell::new(Vec::new()),
        };
        recorder.transient(Transient::State(AgentState::Evaluating));
        let (report, host) = self.body.lend(|loan| {
            let host = Arc::new(RunHost {
                enquiries: AgentEnquiries {
                    loan: loan.clone(),
                    call,
                },
                apply: shell_eval::surface::SurfaceApplier::new(recorder),
            });
            let report = shell_eval::run_shell(
                engine.transport(),
                &source,
                cmd,
                timeout_secs,
                host.clone() as Arc<dyn ral_core::carrier::Host>,
                Some(exchange),
            );
            (report, host)
        });
        if report.is_ok() {
            self.losses = 0;
        }
        let audit = host.enquiries.call.audit();
        let (text, failed) = match report {
            Ok(Report::Ran(ran)) => {
                // The worker probe is legal only at a run boundary, i.e. now.
                let (workers, lost) = match engine.read(|t| t.workers()) {
                    Ok(workers) => (workers, None),
                    Err(cause) => (Vec::new(), Some(cause)),
                };
                let result = shell_eval::report::tool_result(
                    ran,
                    &host.apply.births(),
                    audit.as_deref(),
                    &workers,
                    timeout_secs,
                );
                let mut text = render(&result);
                if let Some(cause) = lost {
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(&self.replaced(&cause, EngineLost::replaced_at_rest));
                }
                (text, result.exit != 0)
            }
            Ok(Report::Static {
                rendered, trail, ..
            }) => {
                shell_eval::report::record_trail(&trail, &host.apply);
                (shell_eval::report::rejection(&rendered), true)
            }
            Ok(Report::Checked { trail }) => {
                shell_eval::report::record_trail(&trail, &host.apply);
                (
                    "ral: the engine returned a check-only report for a source run; the call \
                     was not evaluated. This is an engine bug; report it before retrying.\n"
                        .to_string(),
                    true,
                )
            }
            Ok(Report::Faulted { rendered, .. }) => {
                (shell_eval::report::fault(&rendered, audit.as_deref()), true)
            }
            Err(DispatchLoss::NotSent(cause)) => {
                (self.replaced(&cause, EngineLost::replaced_before_run), true)
            }
            Err(DispatchLoss::InFlight(cause)) => {
                let notice = self.replaced(&cause, EngineLost::replaced_mid_run);
                let text = match audit {
                    Some(audit) => format!("{notice}\n{audit}"),
                    None => notice,
                };
                (text, true)
            }
        };
        finish_evaluated(text, failed, turn)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
