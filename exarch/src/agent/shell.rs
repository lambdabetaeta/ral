//! One shell call borrows the engine and body independently.

use crate::agent::digest::render;
use crate::agent::engine_lost::Successor;
use crate::agent::enquiry::Dispatch;
use crate::agent::{Agent, EngineLost, Unreplaced};
use crate::record::{AgentState, Forensic, Transient};
use crate::shell_eval;
use ral_core::carrier::{Disconnect, DispatchLoss, Unanswered};
use ral_core::process::Scope;
use ral_core::protocol::Report;
use std::fmt::Write;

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
    /// Replace the engine `cause` disconnected, and tell of both as `notice` says.
    fn replaced(
        &mut self,
        exchange: &Scope,
        cause: &Disconnect,
        notice: fn(&Disconnect, Successor) -> String,
    ) -> String {
        let successor = match self.replace_engine(cause.clone(), exchange) {
            Ok(()) => Successor::Here,
            Err(Unreplaced::Stopped) => Successor::Due,
            Err(Unreplaced::Ended(_)) => Successor::None,
        };
        notice(cause, successor)
    }

    pub(crate) fn note_error(&self, message: &str) {
        self.seam().emit_or_end(Forensic::Error {
            text: message.to_string(),
        });
    }

    pub(crate) fn note(&self, text: String) {
        self.seam().emit_or_end(Forensic::SystemNote { text });
    }

    pub(crate) fn ral(&mut self, exchange: &Scope, cmd: &str, timeout_secs: u64) -> Evaluated {
        // Recorded before its results, so this is the turn this result closes.
        let turn = self.body.log.context().current_turn();
        let engine = match self.state.live(self.run_dir()) {
            Ok(engine) => engine,
            Err(ended) => return finish_evaluated(ended, true, turn),
        };
        let source = turn.map_or_else(|| "tool call".to_string(), |turn| format!("turn {turn}"));
        self.seam()
            .transient(Transient::State(AgentState::Evaluating));
        let aside = self.body.nudges.asking();
        let mut dispatch = Dispatch::new(&mut self.body, &self.mailbox, &self.fleet, exchange);
        let report = shell_eval::run_shell(
            engine.transport(),
            &source,
            cmd,
            timeout_secs,
            &mut dispatch,
            Some(exchange),
            aside,
        );
        if let Ok(Report::Static { trail, .. } | Report::Checked { trail }) = &report {
            shell_eval::report::record_trail(trail, &mut dispatch);
        }
        let (audit, births) = dispatch.finish();
        if report.is_ok() {
            self.losses = 0;
        }
        let (text, failed) = match report {
            Ok(Report::Ran(ran)) => {
                // The worker probe is legal only at a run boundary, i.e. now.
                let (workers, lost) = match engine.read(Some(exchange), |t| t.workers()) {
                    Ok(workers) => (workers, None),
                    Err(Unanswered::GivenUp(_)) => (Vec::new(), None),
                    Err(Unanswered::Disconnected(cause)) => (Vec::new(), Some(cause)),
                };
                let result = shell_eval::report::tool_result(
                    ran,
                    &births,
                    audit.as_deref(),
                    &workers,
                    timeout_secs,
                );
                let mut text = render(&result);
                if let Some(cause) = lost {
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(&self.replaced(exchange, &cause, EngineLost::replaced_at_rest));
                }
                (text, result.exit != 0)
            }
            Ok(Report::Static { rendered, .. }) => (shell_eval::report::rejection(&rendered), true),
            Ok(Report::Checked { .. }) => (
                "ral: the engine returned a check-only report for a source run; the call \
                 was not evaluated. This is an engine bug; report it before retrying.\n"
                    .to_string(),
                true,
            ),
            Ok(Report::Faulted { rendered, .. }) => {
                (shell_eval::report::fault(&rendered, audit.as_deref()), true)
            }
            Err(DispatchLoss::NotSent(why)) => {
                let notice = match why {
                    Unanswered::Disconnected(cause) => {
                        self.replaced(exchange, &cause, EngineLost::replaced_before_run)
                    }
                    Unanswered::GivenUp(long) => EngineLost::stopped_before_run(long),
                };
                (notice, true)
            }
            Err(DispatchLoss::InFlight(why)) => {
                let notice = match why {
                    Unanswered::Disconnected(cause) => {
                        self.replaced(exchange, &cause, EngineLost::replaced_mid_run)
                    }
                    Unanswered::GivenUp(long) => EngineLost::stopped_mid_run(long),
                };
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
