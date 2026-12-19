use super::{Commit, Display, Locus, NonEmpty, Record, Transcript};
use crate::card::{self, Change};
use crate::provider::tools::RAL_TOOL;
use ral_core::fact::WriteOutcome;
use std::fmt::Write as _;
use std::io;

pub(crate) const UNRUN_TOOL_CALL: &str =
    "[EXARCH // No result: the deliberation ended before this call ran.]";

const WITNESS_LIMIT: usize = 40;

/// An interrupted verdict can name only the call on this dispatch's own line.
pub(super) fn check_dispatch(dispatch: &Locus, line: Option<&Commit>) -> io::Result<()> {
    let found = line.is_some_and(|line| {
        let NonEmpty { first, rest } = line.records();
        let [call] = rest.as_slice() else {
            return false;
        };
        match (first.value(), call.value()) {
            (
                Record::Transcript(Transcript::ToolDispatched { .. }),
                Record::Display(Display::ToolCall {
                    tool,
                    summary: Some(_),
                    ..
                }),
            ) => first.locus() == dispatch && tool == RAL_TOOL,
            _ => false,
        }
    });
    if !found {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "commit {} must contain the recorded dispatch followed by its {RAL_TOOL} tool call",
                dispatch.seq().commit()
            ),
        ));
    }
    Ok(())
}

pub(super) fn in_flight_answer(
    commits: impl Iterator<Item = io::Result<Commit>>,
    restarted: bool,
) -> io::Result<String> {
    let mut lines = String::new();
    let mut witnesses = 0;
    let mut witness = || {
        witnesses += 1;
        witnesses <= WITNESS_LIMIT
    };
    for commit in commits {
        for record in commit?.records() {
            let Record::Display(shown) = record.value() else {
                continue;
            };
            let line = match shown {
                Display::Observation {
                    value,
                    deferred: false,
                } => match card::observation_display_card(value) {
                    Some(card) if witness() => card::summary_line(&card),
                    None | Some(_) => continue,
                },
                Display::Change {
                    change,
                    deferred: false,
                } if witness() => change_line(change),
                Display::HarnessCall {
                    verb,
                    subject,
                    failed,
                    ..
                } => {
                    let action = match subject {
                        Some(subject) => format!("{verb} '{}'", escape_line_breaks(subject)),
                        None => verb.clone(),
                    };
                    let testimony = if *failed { "refused" } else { "requested" };
                    format!("`{action}`: {testimony}")
                }
                Display::Thinking { .. }
                | Display::Answer { .. }
                | Display::ToolCall { .. }
                | Display::Verdict { .. }
                | Display::SubagentDone { .. }
                | Display::Observation { deferred: true, .. }
                | Display::Change { .. }
                | Display::Card { .. }
                | Display::Done { .. }
                | Display::Context { .. } => continue,
            };
            lines.push_str("- ");
            lines.push_str(&line);
            lines.push('\n');
        }
    }

    let stop = if restarted {
        "exarch stopped"
    } else {
        "the deliberation faulted"
    };
    let header = format!(
        "[EXARCH // {stop} after this call was dispatched: it may have run in part, and processes it started may still be running."
    );
    if lines.is_empty() {
        return Ok(format!(
            "{header}]\n[EXARCH // it recorded no effect before the stop.]"
        ));
    }
    if witnesses > WITNESS_LIMIT {
        writeln!(lines, "… and {} more", witnesses - WITNESS_LIMIT)
            .expect("writing to a String cannot fail");
    }
    Ok(format!(
        "{header} Witnessed before the stop:]\n{lines}[EXARCH // nothing else of this call was recorded.]"
    ))
}

fn change_line(change: &Change) -> String {
    let path = escape_line_breaks(&change.path);
    match change.outcome {
        WriteOutcome::Committed => match &change.diff {
            Some(diff) => format!("{path}: +{} −{}", diff.added, diff.removed),
            None => format!("{path}: written"),
        },
        WriteOutcome::Aborted => format!("{path}: write aborted"),
        WriteOutcome::Failed => format!("{path}: write failed"),
    }
}

fn escape_line_breaks(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

#[cfg(test)]
mod tests;
