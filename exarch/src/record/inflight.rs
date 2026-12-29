use super::log::read_lines;
use super::{AgentId, Cursor, Decision, EnquiryAction, Line, Locus, Record, Transcript, ViewEvent};
use crate::card::{self, Change, DrawnObservation};
use ral_core::fact::WriteOutcome;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io;
use std::path::Path;

pub(crate) const UNRUN_TOOL_CALL: &str =
    "[EXARCH // No result: the deliberation ended before this call ran.]";

const WITNESS_LIMIT: usize = 40;

pub(crate) fn evidence(
    file: &mut File,
    path: &Path,
    end: Cursor,
    dispatches: &BTreeMap<AgentId, Locus>,
    restarted: bool,
) -> io::Result<BTreeMap<AgentId, String>> {
    let Some(earliest) = dispatches.values().min_by_key(|locus| locus.seq()) else {
        return Ok(BTreeMap::new());
    };
    let mut answers: BTreeMap<_, _> = dispatches
        .keys()
        .map(|&id| (id, Evidence::default()))
        .collect();
    let mut reached = Cursor::before(earliest);
    for line in read_lines(file, path, reached, end.end)? {
        let line = line?;
        reached = line.cursor();
        let birth = match line.line() {
            Line::Decision(Decision::Birth(birth)) => Some(birth),
            Line::Decision(_) | Line::Local { .. } => None,
        };
        for row in line.records() {
            let id = row.agent();
            let Some(dispatch) = dispatches.get(&id) else {
                continue;
            };
            let answer = answers.get_mut(&id).expect("one answer for each dispatch");
            if row.locus().seq() <= dispatch.seq() {
                answer.dispatched |= row.locus() == dispatch
                    && matches!(
                        row.value(),
                        Record::Transcript(Transcript::ToolDispatched { .. })
                    );
                continue;
            }
            let Record::Display(display) = row.value() else {
                continue;
            };
            match display {
                ViewEvent::Observation {
                    value,
                    deferred: false,
                } => {
                    if let Some(landed) = DrawnObservation::decode(value) {
                        answer.effect(|| landed_line(&landed));
                    }
                }
                ViewEvent::Change {
                    change,
                    deferred: false,
                } => answer.effect(|| change_line(change)),
                ViewEvent::HarnessCall {
                    verb,
                    subject,
                    outcome,
                } => {
                    let born = birth
                        .filter(|birth| birth.actor == id && birth.kind.act() == *verb)
                        .map(|birth| birth.child);
                    let text = if outcome.is_err() {
                        format!("refused `{}`{}", verb.verb(), named(subject.as_deref()))
                    } else {
                        act_line(*verb, subject.as_deref(), born, restarted)
                    };
                    answer.line(&text);
                }
                ViewEvent::Thinking { .. }
                | ViewEvent::ToolCall { .. }
                | ViewEvent::Verdict { .. }
                | ViewEvent::SubagentDone { .. }
                | ViewEvent::Observation { deferred: true, .. }
                | ViewEvent::Change { deferred: true, .. }
                | ViewEvent::Card { .. }
                | ViewEvent::Done { .. }
                | ViewEvent::Skill { .. }
                | ViewEvent::Context { .. }
                | ViewEvent::Resources { .. } => {}
            }
        }
    }
    if reached != end {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!(
                "{}: evidence reached line {} at byte {}, expected line {} at byte {}",
                ral_core::path::shown(path),
                reached.commit,
                reached.end,
                end.commit,
                end.end,
            ),
        ));
    }
    answers
        .into_iter()
        .map(|(id, answer)| {
            if !answer.dispatched {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "{}: the dispatch at {:?} does not name agent {id}'s call",
                        ral_core::path::shown(path),
                        dispatches[&id].seq()
                    ),
                ));
            }
            Ok((id, answer.answer(restarted)))
        })
        .collect()
}

#[derive(Default)]
struct Evidence {
    lines: String,
    effects: usize,
    dispatched: bool,
}

impl Evidence {
    fn effect(&mut self, line: impl FnOnce() -> String) {
        self.effects += 1;
        if self.effects <= WITNESS_LIMIT {
            self.line(&line());
        }
    }

    fn line(&mut self, line: &str) {
        self.lines.push_str("- ");
        self.lines.push_str(line);
        self.lines.push('\n');
    }

    fn answer(mut self, restarted: bool) -> String {
        let stop = if restarted {
            "exarch stopped"
        } else {
            "the deliberation faulted"
        };
        let header = format!(
            "[EXARCH // {stop} after this call was dispatched: it may have run in part, and processes it started may still be running."
        );
        if self.lines.is_empty() {
            return format!("{header}]\n[EXARCH // it recorded no effect before the stop.]");
        }
        if self.effects > WITNESS_LIMIT {
            writeln!(self.lines, "… and {} more", self.effects - WITNESS_LIMIT)
                .expect("writing to a String cannot fail");
        }
        format!(
            "{header} Witnessed before the stop:]\n{}[EXARCH // nothing else of this call was recorded.]",
            self.lines
        )
    }
}

pub(crate) fn act_line(
    act: EnquiryAction,
    subject: Option<&str>,
    born: Option<AgentId>,
    restarted: bool,
) -> String {
    let ephemeral = if restarted {
        " (not restored after restart)"
    } else {
        ""
    };
    let what = match act {
        EnquiryAction::Spawn => "started agent",
        EnquiryAction::New | EnquiryAction::Branch => "opened agent",
        EnquiryAction::Stop => {
            return format!("requested a stop for agent{}{ephemeral}", named(subject));
        }
        EnquiryAction::Dismiss => "dismissed agent",
        EnquiryAction::Message => "posted a message for agent",
        EnquiryAction::Schedule => "armed the wakeup",
        EnquiryAction::Unschedule => "removed the wakeup",
        EnquiryAction::Reply => return format!("staged your reply{ephemeral}"),
        EnquiryAction::Pin => "set pin",
        EnquiryAction::Unpin => "cleared pin",
        EnquiryAction::Gist => "given gists over",
        EnquiryAction::Look => "looked at",
        EnquiryAction::Config => "asked the person to change",
        EnquiryAction::Give => "gave the user",
        EnquiryAction::McpCall => {
            return format!("called {}, which may have run", subject.unwrap_or_default());
        }
    };
    let subject = named(subject);
    let agent = born.map_or_else(String::new, |id| format!(" (agent {id})"));
    format!("{what}{subject}{agent}")
}

fn landed_line(landed: &DrawnObservation) -> String {
    match landed {
        DrawnObservation::Effect(effect) => card::summary_line(&card::observation_card(effect)),
        DrawnObservation::Surfaced(check) => card::one_spaced(&format!(
            "check {} {} {}",
            check.resource,
            check.decision(),
            card::capability_fields(&check.fields)
        )),
        DrawnObservation::Announced(worker) => card::one_spaced(&format!(
            "errand #{} started · {}",
            worker.id.0, worker.title
        )),
    }
}

fn named(subject: Option<&str>) -> String {
    subject.map_or_else(String::new, |subject| {
        format!(" '{}'", escape_line_breaks(subject))
    })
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

pub(crate) fn escape_line_breaks(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

#[cfg(test)]
mod tests;
