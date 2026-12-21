//! Validation and reconciliation of a crash prefix, never replay of its work.

use super::context::Context;
use super::forest::End;
use super::inflight::evidence;
use super::judge::{self, DecisionLine};
use super::log::read_lines;
use super::session::{fold_transcripts, quiesce_rows};
use super::{
    AgentId, Cause, Control, ControlState, Cursor, Forensic, Forest, Group, Life, Lineage, Locus,
    NonEmpty, PostId, QuiesceReason, RECORD, Record, Recorded, Resumed, RunLog, Schedule,
    ScheduleOrigin, SeedKind, Selected, Sender, Seq, Snapshot, Started, Status, Sum, Transcript,
    notice,
};
use crate::provider::Usage;
use genai::chat::ChatMessage;
use ral_core::own::OwnDir;
use ral_core::path::{Kind, Visibility};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::Duration;

const CRASH: &str = "record.jsonl.crash";

#[derive(Clone)]
pub(crate) struct SavedAgent {
    pub(crate) started: Started,
    pub(crate) control: ControlState,
    pub(crate) context: Option<Context>,
    pub(crate) last_activity: u64,
}

impl SavedAgent {
    pub(crate) fn resumed(&self, written: Cursor) -> Resumed {
        Resumed {
            turn: self
                .context
                .as_ref()
                .and_then(Context::current_turn)
                .unwrap_or(0),
            bytes: written.end,
        }
    }

    fn context(&self) -> &Context {
        self.context.as_ref().expect("an open agent has a context")
    }
}

pub(crate) struct ValidatedTree {
    pub(crate) file: File,
    pub(crate) measured_len: u64,
    pub(crate) written: Cursor,
    pub(crate) tear: Option<(u64, u64)>,
    pub(crate) usage: Usage,
    pub(crate) forest: Forest,
    pub(crate) agents: BTreeMap<AgentId, SavedAgent>,
    path: PathBuf,
    reset_wakeups: BTreeSet<(AgentId, u64)>,
}

pub(crate) fn scan(mut file: File, run_dir: &OwnDir) -> io::Result<ValidatedTree> {
    let path = run_dir.path().join(RECORD);
    let measured_len = file.metadata()?.len();
    let mut written = Cursor::start();
    let mut forest = Forest::default();
    let mut agents = BTreeMap::<AgentId, SavedAgent>::new();
    let mut usage = Usage::default();
    let mut tear = None;
    let mut reset_wakeups = BTreeSet::new();
    for line in read_lines(&mut file, &path, written, measured_len)? {
        let line = match line {
            Ok(line) => line,
            Err(error)
                if error.is_tear() && error.bytes.end == measured_len && written.commit != 0 =>
            {
                tear = Some((error.bytes.start, error.bytes.end));
                break;
            }
            Err(error) => return Err(error.into()),
        };
        let cursor = line.cursor();
        let at = line.records().first.at_unix_ms();
        let head = line.records().iter().find_map(|r| {
            let Record::Control(Control::SessionStarted(started)) = r.value() else {
                return None;
            };
            Some(started)
        });
        let inheritance = if line
            .records()
            .iter()
            .any(|r| matches!(r.value(), Record::Transcript(Transcript::Inherited { .. })))
        {
            head.and_then(|s| s.lineage.actor())
                .and_then(|id| agents.get(&id))
                .and_then(|a| a.context.as_ref())
        } else {
            None
        };
        let touched: BTreeSet<_> = line.records().iter().map(Recorded::agent).collect();
        let states = touched
            .into_iter()
            .filter_map(|id| agents.get(&id).map(|a| (id, a.control.clone())))
            .collect();
        let context = head
            .is_none()
            .then(|| {
                line.records()
                    .iter()
                    .find(|row| matches!(row.value(), Record::Transcript(_)))
                    .and_then(|row| {
                        agents.get(&row.agent()).and_then(|agent| {
                            agent.context.as_ref().map(|context| (row.agent(), context))
                        })
                    })
            })
            .flatten();
        let mut judged = judge::judge_rows(
            cursor.commit,
            at,
            line.records().iter().map(|r| (r.agent(), r.value())),
            &forest,
            states,
            inheritance,
            context,
        )
        .map_err(invalid)?;
        let mut seeds = inheritance.map(Context::fork_seeds);
        for slice in line.project(&forest) {
            let id = slice.agent();
            let control = judged
                .states
                .remove(&id)
                .expect("scan supplied the agent's pre-state");
            if let Record::Control(Control::SessionStarted(started)) = slice.records().first.value()
            {
                let mut context = Context::new(id, run_dir.clone());
                fold_transcripts(&mut context, slice.records(), seeds.take()).map_err(invalid)?;
                let _ = agents.insert(
                    id,
                    SavedAgent {
                        started: started.clone(),
                        control,
                        context: Some(context),
                        last_activity: at,
                    },
                );
            } else {
                let agent = agents.get_mut(&id).expect("judge requires a known agent");
                fold_transcripts(
                    agent.context.as_mut().expect("the agent was open"),
                    slice.records(),
                    None,
                )
                .map_err(invalid)?;
                for row in slice.records() {
                    if matches!(
                        row.value(),
                        Record::Control(Control::JobOpened | Control::Taken { .. })
                            | Record::Transcript(
                                Transcript::AssistantMessage { .. }
                                    | Transcript::ToolDispatched { .. }
                            )
                    ) {
                        agent.last_activity = at;
                    }
                    if let Record::Control(Control::Fired { booking, label, .. }) = row.value()
                        && agent
                            .control
                            .schedules()
                            .get(label)
                            .is_some_and(|s| s.origin == ScheduleOrigin::ProviderReset)
                    {
                        let _ = reset_wakeups.insert((id, *booking));
                    }
                }
                agent.control = control;
                if agent.control.mail().life() == Life::Closed {
                    agent.context = None;
                }
                let pending: BTreeSet<_> = agent
                    .control
                    .mail()
                    .pending()
                    .filter_map(|(_, post)| {
                        if let Sender::Wakeup { booking } = post.sender {
                            Some(booking)
                        } else {
                            None
                        }
                    })
                    .collect();
                reset_wakeups.retain(|&(agent, booking)| agent != id || pending.contains(&booking));
            }
            for row in slice.records() {
                if let Record::Forensic(Forensic::UsageDelta { usage: delta, .. }) = row.value() {
                    usage += *delta;
                }
            }
        }
        forest.install(judged.delta);
        written = cursor;
    }
    if written.commit == 0 {
        return Err(invalid(format!(
            "{} has no published founding line",
            ral_core::path::shown(&path)
        )));
    }
    Ok(ValidatedTree {
        file,
        measured_len,
        written,
        tear,
        usage,
        forest,
        agents,
        path,
        reset_wakeups,
    })
}

impl ValidatedTree {
    pub(crate) fn retained_helpers(&self) -> impl Iterator<Item = AgentId> {
        self.forest.iter().filter_map(|(id, node)| {
            let End::Closed(line) = node.end else {
                return None;
            };
            let parent = self.forest.get(node.lineage.parent()?)?;
            (parent.is_open() && line > parent.epoch).then_some(id)
        })
    }

    pub(crate) fn snapshot(&self, agent: AgentId) -> io::Result<Snapshot> {
        Ok(Snapshot::bounded(
            self.file.try_clone()?,
            self.path.clone(),
            agent,
            self.written,
        ))
    }

    /// Recheck and truncate the same held file that was scanned.
    pub(crate) fn quarantine(&mut self, run_dir: &OwnDir) -> io::Result<()> {
        let measured = self.file.metadata()?.len();
        if self.measured_len != measured {
            return Err(invalid(format!(
                "{} changed length after validation ({} to {measured} bytes)",
                ral_core::path::shown(&self.path),
                self.measured_len
            )));
        }
        let Some((offset, end)) = self.tear else {
            run_dir.sync()?;
            return Ok(());
        };
        if offset != self.written.end || end != measured || offset >= end {
            return Err(invalid("invalid validated torn-tail range"));
        }
        let size = end - offset;
        let _ = self.file.seek(SeekFrom::Start(offset))?;
        let mut tail = Vec::new();
        let read = (&mut self.file).take(size).read_to_end(&mut tail)?;
        if u64::try_from(read) != Ok(size) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the validated torn tail changed before quarantine",
            ));
        }
        let archive = run_dir.make_dir(CRASH)?;
        archive_tail(&archive, offset, &tail)?;
        // Windows cannot order namespace changes across power loss.
        archive.sync()?;
        run_dir.sync()?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ResumeArchived);
        self.file.set_len(offset)?;
        self.measured_len = offset;
        self.tear = None;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ResumeTruncated);
        Ok(())
    }
}

fn archive_tail(archive: &OwnDir, offset: u64, tail: &[u8]) -> io::Result<()> {
    for suffix in 0..=u64::MAX {
        let name = if suffix == 0 {
            offset.to_string()
        } else {
            format!("{offset}-{suffix}")
        };
        match archive.publish(&name, tail, Visibility::Private) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if archive
                    .try_stat(&name)?
                    .is_some_and(|stat| stat.kind == Kind::File)
                {
                    let mut candidate = Vec::new();
                    let limit = (tail.len() as u64).saturating_add(1);
                    let _ = archive
                        .open(&name)?
                        .take(limit)
                        .read_to_end(&mut candidate)?;
                    if candidate == tail {
                        return Ok(());
                    }
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(invalid(format!(
        "{archive}: no vacant name for the damaged tail at byte {offset}"
    )))
}

pub(crate) struct ResumeOptions {
    pub(crate) now: u64,
    pub(crate) headless: bool,
    pub(crate) seed: Option<(SeedKind, String)>,
    pub(crate) allow_schedule: bool,
    pub(crate) resume_on_reset: bool,
}

pub(crate) struct ResumePlan {
    pub(crate) open: Vec<AgentId>,
    pub(crate) reserved: BTreeMap<AgentId, PostId>,
    pub(crate) stage: Vec<(AgentId, SeedKind, String)>,
    options: ResumeOptions,
    roots: Vec<AgentId>,
    due: BTreeMap<AgentId, Vec<(String, Option<u64>)>>,
    evidence: BTreeMap<AgentId, String>,
    reset_wakeups: BTreeSet<(AgentId, u64)>,
}

pub(crate) struct Prepared {
    pub(crate) selection: Selected,
    pub(crate) system: String,
    pub(crate) fallback: Option<String>,
}

pub(crate) fn admit_resume(
    tree: &mut ValidatedTree,
    options: ResumeOptions,
    mut eligibility: impl FnMut(AgentId, &SavedAgent) -> io::Result<()>,
    mut successor: impl FnMut(AgentId, &str, &Schedule, u64) -> io::Result<Option<u64>>,
) -> io::Result<ResumePlan> {
    if !matches!(
        tree.agents[&AgentId::new(0)].started.lineage,
        Lineage::Found { resumable: true }
    ) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the founding engine was not a resumable local engine with tools",
        ));
    }
    let open: Vec<_> = tree
        .forest
        .iter()
        .filter_map(|(id, node)| node.is_open().then_some(id))
        .collect();
    let roots: Vec<_> = open
        .iter()
        .copied()
        .filter(|id| tree.agents[id].started.lineage.parent().is_none())
        .collect();
    if roots.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the run has no open human root",
        ));
    }
    if options.headless && roots.len() != 1 {
        return Err(invalid(format!(
            "a headless resume requires exactly one open human root, not {}",
            roots.len()
        )));
    }
    if options.headless
        && options
            .seed
            .as_ref()
            .is_none_or(|(_, text)| text.trim().is_empty())
    {
        return Err(invalid(
            "headless resume requires --prompt, --file, or an eligible --continue",
        ));
    }
    let mut names = BTreeMap::new();
    let mut due = BTreeMap::new();
    let mut dispatches = BTreeMap::new();
    for &id in &open {
        let agent = &tree.agents[&id];
        let name = &agent.started.name;
        if let Some(previous) = names.insert(name, id) {
            return Err(invalid(format!(
                "agents {previous} and {id} both hold the open name {name:?}"
            )));
        }
        eligibility(id, agent)?;
        for (label, schedule) in agent.control.schedules().iter() {
            if schedule.origin == ScheduleOrigin::Agent && !options.allow_schedule {
                return Err(invalid(format!(
                    "agent {id} ({name}) has booking {label:?}; allow scheduling before resuming"
                )));
            }
            let next = successor(id, label, schedule, options.now)?;
            if schedule.next_unix_ms <= options.now
                && (schedule.origin != ScheduleOrigin::ProviderReset || options.resume_on_reset)
            {
                if schedule.cron.is_some() != next.is_some()
                    || next.is_some_and(|time| time <= options.now)
                {
                    return Err(invalid(format!(
                        "agent {id}: booking {label:?} has no valid successor after the sampled resume time"
                    )));
                }
                due.entry(id)
                    .or_insert_with(Vec::new)
                    .push((label.into(), next));
            }
        }
        if let Some(dispatch) = agent.context().in_flight() {
            let _ = dispatches.insert(id, dispatch.clone());
        }
    }
    let evidence = evidence(&mut tree.file, &tree.path, tree.written, &dispatches, true)?;
    let mut plan = ResumePlan {
        options,
        open,
        roots,
        due,
        evidence,
        reset_wakeups: tree.reset_wakeups.clone(),
        reserved: BTreeMap::new(),
        stage: Vec::new(),
    };
    let mut agents = tree.agents.clone();
    let mut forest = tree.forest.clone();
    let mut written = tree.written;
    maintenance(&mut agents, &plan, &BTreeMap::new(), |agents, line| {
        dry_step(agents, &mut forest, &mut written, plan.options.now, line)
    })?;
    if let Some((kind, text)) = &plan.options.seed {
        let wanted = |id, agent: &SavedAgent| match kind {
            SeedKind::Prompt => plan.roots.first() == Some(&id),
            SeedKind::Continue => agent.control.mail().life() == Life::Interrupted,
        };
        for &id in &plan.roots {
            let agent = &agents[&id];
            if wanted(id, agent) {
                if let Some(post) = reserved(&plan, id, agent) {
                    let _ = plan.reserved.insert(id, post);
                } else {
                    plan.stage.push((id, *kind, text.clone()));
                }
            }
        }
        if plan.options.headless && plan.reserved.is_empty() && plan.stage.is_empty() {
            let root = &agents[&plan.roots[0]].started.name;
            return Err(invalid(format!(
                "agent {root:?} is not interrupted; resume headless with --prompt or --file instead"
            )));
        }
    }
    if let Some(seeds) = NonEmpty::collect(plan.stage.clone()) {
        dry_step(
            &mut agents,
            &mut forest,
            &mut written,
            plan.options.now,
            judge::stage(seeds),
        )?;
    }
    Ok(plan)
}

pub(crate) fn reconcile(
    run: &RunLog,
    agents: &mut BTreeMap<AgentId, SavedAgent>,
    plan: &ResumePlan,
    prepared: &BTreeMap<AgentId, Prepared>,
    stopped: impl Fn() -> bool,
) -> io::Result<()> {
    let write = |agents: &mut BTreeMap<AgentId, SavedAgent>, line| {
        if stopped() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "recovery was stopped between decisions",
            ));
        }
        real_step(agents, run, plan.options.now, line)
    };
    maintenance(agents, plan, prepared, &write)?;
    for &id in &plan.open {
        let agent = &agents[&id];
        let Some(configuration) = prepared.get(&id) else {
            continue;
        };
        let model = (agent.control.model().selected() != &configuration.selection)
            .then(|| configuration.selection.clone());
        let system = (**agent.context().system() != configuration.system)
            .then(|| configuration.system.clone());
        if let Some(selected) = model {
            write(
                agents,
                one(
                    id,
                    NonEmpty::one(Record::Control(Control::ModelChanged { selected })),
                ),
            )?;
        }
        if let Some(text) = system {
            write(
                agents,
                one(id, NonEmpty::one(Transcript::System { text }.into())),
            )?;
        }
    }
    Ok(())
}

fn maintenance(
    agents: &mut BTreeMap<AgentId, SavedAgent>,
    plan: &ResumePlan,
    prepared: &BTreeMap<AgentId, Prepared>,
    mut step: impl FnMut(&mut BTreeMap<AgentId, SavedAgent>, DecisionLine) -> io::Result<()>,
) -> io::Result<()> {
    for &id in plan.open.iter().rev() {
        if let Some(removed) = reset_retirements(plan, id, &agents[&id]) {
            step(agents, one(id, removed))?;
        }
        let context = agents[&id].context();
        if !context.is_ready()
            && let Some(rows) = quiesce_rows(
                context,
                QuiesceReason::Restarted,
                plan.evidence.get(&id).cloned(),
            )
        {
            step(agents, one(id, rows))?;
        }
        for (label, next) in plan.due.get(&id).into_iter().flatten() {
            let state = &agents[&id].control;
            let schedule = state
                .schedules()
                .get(label)
                .expect("the due booking survives maintenance");
            let due_at = timestamp(schedule.next_unix_ms);
            let prompt = format!(
                "[scheduled '{label}' · missed at {due_at}] {}",
                schedule.prompt
            );
            let line =
                judge::fire(id, state, label, *next, prompt).expect("the due booking is current");
            step(agents, line)?;
        }
        if let Some(line) = opening(
            agents,
            plan,
            id,
            prepared.get(&id).and_then(|p| p.fallback.as_deref()),
        ) {
            step(agents, line)?;
        }
    }
    Ok(())
}

fn reset_retirements(
    plan: &ResumePlan,
    id: AgentId,
    agent: &SavedAgent,
) -> Option<NonEmpty<Record>> {
    if plan.options.resume_on_reset {
        return None;
    }
    let scheduled: Vec<_> = agent
        .control
        .schedules()
        .bookings()
        .filter(|(_, _, s)| s.origin == ScheduleOrigin::ProviderReset)
        .collect();
    let remove = agent.control.mail().pending().filter_map(|(post, input)| {
        if let Sender::Wakeup { booking } = input.sender
            && (plan.reset_wakeups.contains(&(id, booking))
                || scheduled.iter().any(|(_, b, _)| booking == *b))
        {
            Some(post)
        } else {
            None
        }
    });
    let withdraw = ControlState::withdraw(remove);
    NonEmpty::collect(
        scheduled
            .into_iter()
            .map(|(label, _, _)| Control::Unscheduled {
                label: label.into(),
            })
            .chain(withdraw)
            .map(Record::Control),
    )
}

fn opening(
    agents: &BTreeMap<AgentId, SavedAgent>,
    plan: &ResumePlan,
    id: AgentId,
    fallback: Option<&str>,
) -> Option<DecisionLine> {
    let agent = &agents[&id];
    let state = &agent.control;
    let mail = state.mail();
    let reserved = reserved(plan, id, agent);
    let mut imported = Vec::new();
    let mut arrived = Vec::new();
    let mut discarded = Vec::new();
    let mut withdrawn = Vec::new();
    let mut interrupted = matches!(mail.life(), Life::Working(_) | Life::Interrupted);
    for (post_id, post) in mail.pending() {
        if Some(post_id) == reserved {
            continue;
        }
        let who = match &post.sender {
            Sender::Human { preface } => {
                interrupted = true;
                imported.push(post_id);
                let preface = preface
                    .as_ref()
                    .map_or_else(String::new, |p| format!("{p}\n"));
                arrived.push(format!("[human]\n{preface}{}", post.text));
                continue;
            }
            Sender::Agent { from } => {
                interrupted = true;
                format!("agent {from}")
            }
            Sender::Report { child } => {
                interrupted = true;
                format!("report from agent {child}")
            }
            Sender::Seed(SeedKind::Prompt) => {
                interrupted = true;
                "previous prompt".into()
            }
            Sender::Wakeup { .. } => "wakeup".into(),
            Sender::Command(_) | Sender::Surface | Sender::Seed(SeedKind::Continue) => {
                discarded.push(post_id);
                let description = post.text.lines().next().unwrap_or_default();
                let text = if let Sender::Command(verb) = &post.sender {
                    format!("command {verb:?}: {description}")
                } else if post.sender == Sender::Surface {
                    format!("surface: {description}")
                } else {
                    "stale continuation".into()
                };
                withdrawn.push(text);
                continue;
            }
        };
        imported.push(post_id);
        arrived.push(format!("[{who}]\n{}", post.text));
    }
    if !(mail.opening_due()
        || !imported.is_empty()
        || !discarded.is_empty()
        || mail.job().is_some()
        || mail.owes())
    {
        return None;
    }
    let shown = |items: Vec<String>| {
        if items.is_empty() {
            "none".into()
        } else {
            items.join(", ")
        }
    };
    let helpers = shown(
        plan.open
            .iter()
            .copied()
            .filter(|child| agents[child].started.lineage.parent() == Some(id))
            .map(|child| format!("{} (agent {child})", agents[&child].started.name))
            .collect(),
    );
    let bookings = shown(
        state
            .schedules()
            .iter()
            .map(|(label, schedule)| format!("{label} at {}", timestamp(schedule.next_unix_ms)))
            .collect(),
    );
    let mut text = format!(
        "[EXARCH // Resumed at {}; last active at {}.\nSurviving helpers: {helpers}. Armed wakeups: {bookings}.\nShell bindings, cwd, background workers and pins were not restored. $EXARCH_SCRATCH is a fresh directory at the same path. Surviving host processes may still run. Old descriptors still refer to the retired objects, even after sweeping; reopening the path reaches the new directory.",
        timestamp(plan.options.now),
        timestamp(agent.last_activity),
    );
    if let Some(fallback) = fallback {
        text.push('\n');
        text.push_str(fallback);
    }
    text.push_str("]\n");
    if !arrived.is_empty() {
        text.push_str("\nInput received before restart:\n");
        text.push_str(&arrived.join("\n\n"));
    }
    let status = Status::<()>::Failed(Cause::Restarted);
    let report = judge::report_part(
        id,
        state,
        notice(
            &agent.started.name,
            &status,
            Duration::from_millis(plan.options.now.saturating_sub(agent.last_activity)),
        ),
    );
    let at = agent.context().next_id();
    let rows = state
        .stopped_job()
        .into_iter()
        .chain(mail.owes().then_some(Control::Status {
            status: Status::Failed(Cause::Restarted),
        }))
        .chain([Control::SessionResumed {
            interrupted,
            imported,
        }])
        .chain(ControlState::withdraw(discarded))
        .map(Record::Control)
        .chain([Transcript::Import {
            turn: at,
            message: ChatMessage::user(text),
        }
        .into()])
        .chain((!withdrawn.is_empty()).then(|| {
            Forensic::SystemNote {
                text: format!("restart withdrew {}", withdrawn.join("; ")),
            }
            .into()
        }));
    Some(NonEmpty {
        first: (
            id,
            NonEmpty::collect(rows).expect("an opening contains a resume"),
        ),
        rest: report.into_iter().collect(),
    })
}

fn reserved(plan: &ResumePlan, id: AgentId, agent: &SavedAgent) -> Option<PostId> {
    let (kind, text) = plan.options.seed.as_ref()?;
    if !plan.roots.contains(&id) || (*kind == SeedKind::Prompt && plan.roots.first() != Some(&id)) {
        return None;
    }
    agent.control.mail().pending().find_map(|(id, post)| {
        (post.sender == Sender::Seed(*kind) && post.text == *text).then_some(id)
    })
}

fn one(id: AgentId, rows: NonEmpty<Record>) -> DecisionLine {
    NonEmpty::one((id, rows))
}

fn dry_step(
    agents: &mut BTreeMap<AgentId, SavedAgent>,
    forest: &mut Forest,
    written: &mut Cursor,
    stamp: u64,
    line: DecisionLine,
) -> io::Result<()> {
    let number = written
        .commit
        .checked_add(1)
        .ok_or_else(|| invalid("run line number overflow"))?;
    let states = line
        .iter()
        .map(|(id, _)| (*id, agents[id].control.clone()))
        .collect();
    let context = transcript_agent(&line).map(|id| (id, agents[&id].context()));
    let mut stepped = judge::judge_rows(
        number,
        stamp,
        line.iter()
            .flat_map(|(id, rows)| rows.iter().map(|row| (*id, row))),
        forest,
        states,
        None,
        context,
    )
    .map_err(invalid)?;
    let mut index = 0;
    for (id, rows) in line {
        let agent = agents.get_mut(&id).expect("recovery touches a known agent");
        let rows = rows
            .into_iter()
            .map(|value| {
                let locus = Locus {
                    seq: Seq::new(number, index),
                    bytes: 0..0,
                    sum: Sum::of(&[]),
                };
                index += 1;
                Recorded::new(id, locus, stamp, value)
            })
            .collect::<Vec<_>>();
        agent.control = stepped.states.remove(&id).expect("judged recovery state");
        fold_transcripts(
            agent.context.as_mut().expect("an open agent has a context"),
            &rows,
            None,
        )
        .map_err(invalid)?;
    }
    forest.install(stepped.delta);
    written.commit = number;
    Ok(())
}

fn transcript_agent(line: &DecisionLine) -> Option<AgentId> {
    line.iter().find_map(|(id, rows)| {
        rows.iter()
            .any(|row| matches!(row, Record::Transcript(_)))
            .then_some(*id)
    })
}

fn real_step(
    agents: &mut BTreeMap<AgentId, SavedAgent>,
    run: &RunLog,
    stamp: u64,
    line: DecisionLine,
) -> io::Result<()> {
    let ids: BTreeSet<_> = line.iter().map(|(id, _)| *id).collect();
    #[cfg(any(test, feature = "test-util"))]
    let cut = line.iter().flat_map(|(_, rows)| rows).find_map(|row| {
        if matches!(row, Record::Control(Control::SessionResumed { .. })) {
            Some(crate::crash::Point::ResumeOpenedOne)
        } else if matches!(row, Record::Control(Control::Fired { .. })) {
            Some(crate::crash::Point::FireCommitted)
        } else {
            None
        }
    });
    let transcript = transcript_agent(&line);
    let mut context = None;
    let mut states: BTreeMap<_, _> = agents
        .iter_mut()
        .filter(|(id, _)| ids.contains(id))
        .map(|(id, a)| {
            if transcript == Some(*id) {
                context = a.context.as_ref().map(|context| (*id, context));
            }
            (*id, &mut a.control)
        })
        .collect();
    let groups = NonEmpty::collect(line.into_iter().map(|(agent, records)| {
        if records.iter().any(Record::is_control) {
            Group::Steps {
                agent,
                state: states
                    .remove(&agent)
                    .expect("recovery touches a known agent"),
                records,
            }
        } else {
            Group::Rows { agent, records }
        }
    }))
    .expect("a recovery decision has participants");
    let slices = match context {
        Some(context) => run.commit_with_context(groups, Some(stamp), context)?,
        None => run.commit_with_at(groups, stamp)?,
    };
    for (slice, _) in slices {
        let context = agents
            .get_mut(&slice.agent())
            .and_then(|a| a.context.as_mut())
            .expect("a recovery slice is open");
        fold_transcripts(context, slice.records(), None).map_err(invalid)?;
    }
    #[cfg(any(test, feature = "test-util"))]
    if let Some(cut) = cut {
        crate::crash::hit(cut);
    }
    Ok(())
}

fn timestamp(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map_or_else(|| format!("Unix {ms}ms"), |t| t.to_string())
}

fn invalid(reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
