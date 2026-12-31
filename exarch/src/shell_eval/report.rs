//! The one composition of a dispatch's model-facing ending.
//!
//! [`render`] is the single stderr-composing function for a call that reached
//! evaluation: the engine's own rendering, its remedy, the audit of what
//! already stands, and the orphaned-work sentence — in that order, and nowhere
//! else.  Everything it reads is handed in, so it never touches a transport or
//! a registry itself.  A call that did not reach one has its own two endings:
//! [`rejection`], for a refusal before evaluation, and [`fault`], for an
//! engine that could not say what became of it.

use super::clip::clip;
use super::{ToolResult, ral_value_to_text};
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{ExitCode as _, Failure, Observation, WorkerRow};
use ral_core::process::{CancelCause, Scope};
use ral_core::protocol::{Ending, RunResult};
use ral_core::shell::runtime::Surfaced;
use std::collections::HashSet;

/// Enough of one call's fan-out to name without crowding the stderr it rides
/// on; the rest is counted aloud, never dropped in silence.
const NAMED: usize = 5;

/// Cap for a `Report::Static` or `Report::Faulted` blob.
///
/// The model reads a parse / type error or an engine fault whole and cannot
/// query it, so the cap sits well under the section caps: a diagnostic past a
/// few KB is noise.
const OPAQUE_CAP: usize = 3000;

/// What a rejection means, said after its diagnostic: the refusal came before
/// evaluation, so nothing stands and the whole call is resent corrected.
const REJECTION_TIP: &str = "\nThis call was rejected before it ran: no command ran and no `let` \
     bound. Fix it and resend the whole call, then consider covering this turn in your next `exarch-context `gist.\n";

/// What a fault means, said after its one-liner: the engine lost the
/// report, so nothing about what ran can be assumed either way.
const FAULT_TIP: &str = "\nThe engine faulted and lost this call's report, so what it did is unknown: \
     any part of it may have run, and its `let` bindings may or may not stand. Find out \
     what changed before you resend any of it.\n";

const PANIC_TIP: &str = "\nral itself panicked: a bug in ral, not in this call. The call's `let` \
     bindings were rolled back; what it ran outside the shell stands. Find out what \
     changed before you resend any of it.\n";

/// The model's sections of a run that reached evaluation: its captured
/// streams, its settled value, and [`render`]'s suffix and exit; `audit` is
/// the sentence for what the run already committed, if any.
pub(crate) fn tool_result(
    mut ran: RunResult,
    births: &HashSet<u64>,
    audit: Option<&str>,
    workers: &[WorkerRow],
    timeout_secs: u64,
) -> ToolResult {
    let printed = *ran.captured.take().unwrap_or_default();
    let mut said: String = printed
        .as_ref()
        .named()
        .into_iter()
        .filter_map(cut_note)
        .collect();
    let value = match &ran.ending {
        Ending::Ok(value) => ral_value_to_text(value),
        _ => None,
    };
    let (suffix, exit) = render(&ran, births, audit, workers, timeout_secs);
    said.push_str(&suffix);
    ToolResult {
        printed,
        said,
        value,
        exit,
    }
}

/// What the engine's capture cut from a stream, said where the model reads
/// it: the bytes carry no marker.
fn cut_note((stream, retained): (&str, &ral_core::Retained)) -> Option<String> {
    (!retained.is_whole()).then(|| {
        format!(
            "\nral: this call wrote {} bytes to {stream}; only the first {} were kept. \
             Redirect large output to a file and read a window of it.\n",
            retained.total,
            retained.bytes.len()
        )
    })
}

/// Compose a dispatch's ending into the stderr suffix the model reads, and
/// the exit code its `EXIT:` section carries.
///
/// `births` and `workers` are read-only, boundary-legal snapshots: the
/// `Observed::Worker` ids this dispatch's drain heard, and the `` `workers `` probe
/// taken at the run boundary.  A value without a note adds nothing; the audit
/// is for an ending that is no value.
fn render(
    ran: &RunResult,
    births: &HashSet<u64>,
    audit: Option<&str>,
    workers: &[WorkerRow],
    timeout_secs: u64,
) -> (String, u8) {
    let RunResult {
        ending,
        rendered,
        single_command,
        ..
    } = ran;
    let audit = match ending {
        Ending::Ok(_) if rendered.is_empty() => return (String::new(), 0),
        Ending::Ok(_) => None,
        _ => audit,
    };
    let mut out = rendered.clone();
    match ending {
        Ending::Err(record) if matches!(record.reason().failure(), Some(Failure::Exited(_))) => {
            out.push_str(&exit_tip(*single_command));
        }
        Ending::Stopped(CancelCause::TimedOut) => {
            out.push_str(&timeout_tip(timeout_secs, audit.is_none()));
        }
        Ending::Panic(_) => out.push_str(PANIC_TIP),
        _ => {}
    }

    if let Some(audit) = audit {
        out.push_str(audit);
    }
    if let Some(orphans) = orphan_note(births, workers, !matches!(ending, Ending::Panic(_))) {
        out.push_str(&orphans);
    }
    (out, ending.code())
}

/// Check-time observations have no live surface delivery.
pub(crate) fn record_trail(trail: &[FOValue], host: &dyn Host, scope: &Scope) {
    let listener = host.listener();
    for observation in trail.iter().filter_map(|v| Observation::decode(v).ok()) {
        listener.emit(Surfaced::Observed(Box::new(observation)), scope);
    }
}

/// A call refused before evaluation: the diagnostic, clipped, then
/// [`REJECTION_TIP`], which is never clipped.
pub(crate) fn rejection(rendered: &str) -> String {
    format!("{}{REJECTION_TIP}", clip(rendered, OPAQUE_CAP, None))
}

/// A call the engine could not report: the one-liner, clipped, then
/// [`FAULT_TIP`], which is never clipped, then the audit of what the run
/// already committed, if any — [`render`]'s order of remedy and audit.
pub(crate) fn fault(rendered: &str, audit: Option<&str>) -> String {
    format!(
        "{}{FAULT_TIP}{}",
        clip(rendered, OPAQUE_CAP, None),
        audit.unwrap_or_default()
    )
}

/// How to go on, and how to run the call anew where that repeats no act.
fn timeout_tip(timeout_secs: u64, repeatable: bool) -> String {
    let resume = if repeatable {
        "from there"
    } else {
        "after the work that stands"
    };
    let mut tip = format!(
        "\nthis call timed out after {timeout_secs}s at the point above. The steps \
         before it completed and their definitions are still bound; the step it names \
         did not complete, and the steps after it did not run: resume {resume} \
         rather than replaying this call.\n"
    );
    if repeatable {
        tip.push_str(
            "recovery: if the command is simply slow and there is nothing to overlap it \
             with, retry with a higher `timeout_secs`. If other work can run alongside it, \
             spawn it instead (`let h = spawn \"title\" { … }`) and let the run return: \
             the host notifies you when it settles, and `await $h` \
             behaves as if the block had run there.\n",
        );
    }
    tip
}

fn exit_tip(single_command: bool) -> String {
    let mut tip = String::from(
        "\nrecovery: this non-zero exit raised. If the exit code is the tool's own \
         answer rather than a failure (grep no-match=1, diff differs=1, test false=1, \
         valgrind --error-exitcode=N), list it in \
         `tolerate [1] { … }`, where it counts as success, or, if 1 is its \"no\", ask \
         with `passes { … }`; both still fail on any other status. `audit { … }` returns the outcome and the captured \
         stdout/stderr as data, and `try { … } { |err| … }` catches any failure.",
    );
    if !single_command {
        tip.push_str(
            " A non-zero exit also aborts the rest of this command: the steps after it \
             never ran, while the definitions that completed before it are still bound: \
             resume from the failing step rather than replaying the whole call. Wrap \
             risky tools in `audit`/`try`, or split them out.",
        );
    }
    tip.push('\n');
    tip
}

/// The sentence a failure or a noted value owes the model about work that
/// outlived it: a birth this dispatch made, still present in the registry
/// (running, stopping, or ready-unclaimed) is joined against `workers` by id.
/// A consumed worker has already left the registry and is nobody's orphan.
/// `None` when this dispatch spawned nothing still present.
fn orphan_note(
    births: &HashSet<u64>,
    workers: &[WorkerRow],
    bindings_survive: bool,
) -> Option<String> {
    let mut cmds: Vec<String> = workers
        .iter()
        .filter(|w| births.contains(&w.id))
        .map(|w| format!("#{} ({})", w.id, w.title))
        .collect();
    if cmds.is_empty() {
        return None;
    }
    let unnamed = cmds.len().saturating_sub(NAMED);
    cmds.truncate(NAMED);
    let named = cmds.join(", ");
    let overflow = match unnamed {
        0 => String::new(),
        n => format!(", and {n} more not named here"),
    };
    let fate = if bindings_survive {
        "A handle bound by a step that completed is still bound: `await $h` reaches it; \
         any other never landed"
    } else {
        "The call's newly bound handles were rolled back, even those bound by completed steps"
    };
    let status = "`workers` shows status; an ID cannot recover a handle";
    Some(format!(
        "\nwork this call spawned outlived it: {named}{overflow}. {fate} ({status}).\n"
    ))
}

#[cfg(test)]
mod tests;
