use super::log::read_lines;
use super::{
    AgentId, Cursor, Decision, Display, EnquiryAction, Line, Lineage, Locus, Record, Transcript,
};
use crate::card::{self, Change};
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
        let birth = if let Line::Decision(
            Decision::Spawn { child, started, .. } | Decision::Hatch { child, started, .. },
        ) = line.line()
        {
            Some((*child, started.lineage))
        } else {
            None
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
                Display::Observation {
                    value,
                    deferred: false,
                } => {
                    if let Some(card) = card::observation_display_card(value) {
                        answer.effect(|| card::summary_line(&card));
                    }
                }
                Display::Change {
                    change,
                    deferred: false,
                } => answer.effect(|| change_line(change)),
                Display::HarnessCall {
                    verb,
                    subject,
                    failed,
                    ..
                } => {
                    let born = birth
                        .filter(|(_, lineage)| {
                            lineage.actor() == Some(id)
                                && match lineage {
                                    Lineage::Helper { .. } => *verb == EnquiryAction::Spawn,
                                    Lineage::New { .. } => *verb == EnquiryAction::New,
                                    Lineage::Branch { .. } => *verb == EnquiryAction::Branch,
                                    Lineage::Found { .. } => false,
                                }
                        })
                        .map(|(id, _)| id);
                    let text = if *failed {
                        format!("refused `{}`{}", verb.verb(), named(subject.as_deref()))
                    } else {
                        act_line(*verb, subject.as_deref(), born, restarted)
                    };
                    answer.line(&text);
                }
                Display::Thinking { .. }
                | Display::Answer { .. }
                | Display::ToolCall { .. }
                | Display::Verdict { .. }
                | Display::SubagentDone { .. }
                | Display::Observation { deferred: true, .. }
                | Display::Change { deferred: true, .. }
                | Display::Card { .. }
                | Display::Done { .. }
                | Display::Context { .. } => {}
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
        EnquiryAction::Stop => "requested a stop for agent",
        EnquiryAction::Dismiss => "dismissed agent",
        EnquiryAction::Message => "posted a message for agent",
        EnquiryAction::Schedule => "armed the wakeup",
        EnquiryAction::Unschedule => "removed the wakeup",
        EnquiryAction::Reply => return format!("staged your reply{ephemeral}"),
        EnquiryAction::ContextEvict => "evicted context",
        EnquiryAction::Pin => "set pin",
        EnquiryAction::Unpin => "cleared pin",
    };
    let subject = named(subject);
    let agent = born.map_or_else(String::new, |id| format!(" (agent {id})"));
    let suffix = if matches!(
        act,
        EnquiryAction::Stop | EnquiryAction::Pin | EnquiryAction::Unpin
    ) {
        ephemeral
    } else {
        ""
    };
    format!("{what}{subject}{agent}{suffix}")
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

fn escape_line_breaks(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

#[cfg(test)]
mod tests;
