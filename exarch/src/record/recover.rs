//! Validation and reconciliation of a crash prefix, never replay of its work.

use super::context::Context;
use super::decision::{self, Pre};
use super::forest::End;
use super::inflight::evidence;
use super::log::read_lines;
use super::{
    AgentId, AppendError, Cause, Control, ControlState, Cursor, Decision, Failure, Forensic,
    Forest, Life, Line, Lineage, LocalControl, LocalRow, LocalTranscript, Locus, Log, NonEmpty,
    Post, PostId, Presentation, QuiesceReason, RECORD, Record, Recorded, Refusal, Resumed,
    Schedule, ScheduleOrigin, SeedKind, Selected, Sender, Seq, Snapshot, Started, Status, Sum,
    Transcript, Unavailable, fold_transcripts, notice, quiesce_rows,
};
use crate::failure::RecordingStage;
use crate::provider::Usage;
use genai::chat::ChatMessage;
use ral_core::own::OwnDir;
use ral_core::path::{Kind, Visibility};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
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
}

pub(crate) fn scan(mut file: File, run_dir: &OwnDir) -> io::Result<ValidatedTree> {
    let path = run_dir.path().join(RECORD);
    let measured_len = file.metadata()?.len();
    let mut written = Cursor::start();
    let mut forest = Forest::default();
    let mut agents = BTreeMap::<AgentId, SavedAgent>::new();
    let mut usage = Usage::default();
    let mut tear = None;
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
        let at = line.at_unix_ms();
        let records = line.records();
        let act = line.line();
        let states: BTreeMap<_, _> = act
            .agents()
            .into_iter()
            .chain(records.iter().map(Recorded::agent))
            .filter_map(|id| agents.get(&id).map(|a| (id, &a.control)))
            .collect();
        let context = act
            .context_agent()
            .and_then(|id| agents.get(&id))
            .and_then(|agent| agent.context.as_ref());
        let pre = Pre {
            number: cursor.commit,
            stamp: at,
            forest: &forest,
            states,
            context,
        };
        let mut stepped = act.apply(&pre).map_err(invalid)?;
        // A birth that needs its actor's transcript is one that inherits.
        let mut seeds = act.newborn().and(context).map(Context::fork_seeds);
        if let Some((id, started)) = birth(act) {
            let _ = agents.insert(
                id,
                SavedAgent {
                    started: started.clone(),
                    control: stepped
                        .touched
                        .remove(&id)
                        .expect("an applied birth opens its state"),
                    context: Some(Context::new(id, run_dir.clone())),
                    last_activity: at,
                },
            );
        }
        for (id, control) in stepped.touched {
            agents
                .get_mut(&id)
                .expect("an applied line touches known agents")
                .control = control;
        }
        for row in &records {
            let agent = agents
                .get_mut(&row.agent())
                .expect("an applied line shows rows to known agents");
            let seeds = (act.newborn() == Some(row.agent()))
                .then(|| seeds.take())
                .flatten();
            if let Some(context) = &mut agent.context {
                fold_transcripts(context, [row], seeds).map_err(invalid)?;
            }
            if matches!(
                row.value(),
                Record::Control(Control::JobOpened | Control::Taken { .. })
                    | Record::Transcript(
                        Transcript::AssistantMessage { .. } | Transcript::ToolDispatched { .. }
                    )
            ) {
                agent.last_activity = at;
            }
            if let Record::Forensic(Forensic::UsageDelta { usage: delta, .. }) = row.value() {
                usage += *delta;
            }
        }
        forest.install(stepped.delta);
        for row in &records {
            if forest.get(row.agent()).is_some_and(|node| !node.is_open()) {
                agents
                    .get_mut(&row.agent())
                    .expect("a closed agent is known")
                    .context = None;
            }
        }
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
    })
}

/// The agent `line` births, as it was started.
fn birth(line: &Line) -> Option<(AgentId, &Started)> {
    if let Line::Decision(
        Decision::Found { started, .. }
        | Decision::Spawn { started, .. }
        | Decision::Hatch { started, .. },
    ) = line
    {
        line.newborn().map(|id| (id, started))
    } else {
        None
    }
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
        reserved: BTreeMap::new(),
        stage: Vec::new(),
    };
    let mut agents = tree.agents.clone();
    let mut forest = tree.forest.clone();
    let mut written = tree.written;
    maintenance(&mut agents, &plan, &BTreeMap::new(), |agents, step| {
        dry_step(agents, &mut forest, &mut written, plan.options.now, step)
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
            Step::Decide(Act::Stage(seeds)),
        )?;
    }
    Ok(plan)
}

/// Reopen the scanned file and write what `plan` owes it. What is written here
/// is the caller's to certify.
pub(crate) fn reconcile(
    dir: &OwnDir,
    tree: ValidatedTree,
    plan: &ResumePlan,
    prepared: &BTreeMap<AgentId, Prepared>,
    stopped: impl Fn() -> bool,
) -> io::Result<(Log, BTreeMap<AgentId, SavedAgent>)> {
    let ValidatedTree {
        file,
        written,
        forest,
        mut agents,
        ..
    } = tree;
    let mut log = Log::reopen(dir, file, written, forest)?;
    // No line may follow a prefix that power loss could still take.
    sync(dir, &log)?;
    let mut write = |agents: &mut BTreeMap<AgentId, SavedAgent>, step| {
        if stopped() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "recovery was stopped between decisions",
            ));
        }
        real_step(agents, &mut log, plan.options.now, step)
    };
    maintenance(&mut agents, plan, prepared, &mut write)?;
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
            let row = LocalRow::Control(LocalControl::ModelChanged { selected });
            write(&mut agents, Step::Local(id, NonEmpty::one(row)))?;
        }
        if let Some(text) = system {
            let row = LocalRow::Authored(LocalTranscript::System { text }.into());
            write(&mut agents, Step::Local(id, NonEmpty::one(row)))?;
        }
    }
    Ok((log, agents))
}

fn sync(dir: &OwnDir, log: &Log) -> io::Result<()> {
    if let Some(file) = log.sync_handle() {
        file.sync_data()
            .map_err(|error| failed(dir, RecordingStage::Sync, &error))?;
    }
    #[cfg(any(test, feature = "test-util"))]
    crate::crash::certified(dir, log.written().commit, log.written().end);
    Ok(())
}

fn failed(dir: &OwnDir, stage: RecordingStage, error: &io::Error) -> io::Error {
    Unavailable::Failed(Arc::new(Failure::recording(Some(dir), stage, error))).into()
}

fn maintenance(
    agents: &mut BTreeMap<AgentId, SavedAgent>,
    plan: &ResumePlan,
    prepared: &BTreeMap<AgentId, Prepared>,
    mut step: impl FnMut(&mut BTreeMap<AgentId, SavedAgent>, Step) -> io::Result<()>,
) -> io::Result<()> {
    for &id in plan.open.iter().rev() {
        if let Some(removed) = reset_retirements(plan, &agents[&id]) {
            step(agents, Step::Local(id, removed))?;
        }
        let context = agents[&id].context();
        if !context.is_ready()
            && let Some(rows) = quiesce_rows(
                context,
                QuiesceReason::Restarted,
                plan.evidence.get(&id).cloned(),
            )
        {
            step(agents, Step::Local(id, rows.map(LocalRow::Authored)))?;
        }
        for (label, next) in plan.due.get(&id).into_iter().flatten() {
            let schedule = agents[&id]
                .control
                .schedules()
                .get(label)
                .expect("the due booking survives maintenance");
            let due_at = timestamp(schedule.next_unix_ms);
            let prompt = format!(
                "[scheduled '{label}' · missed at {due_at}] {}",
                schedule.prompt
            );
            step(
                agents,
                Step::Decide(Act::Fire {
                    agent: id,
                    label: label.clone(),
                    next: *next,
                    prompt,
                }),
            )?;
        }
        if let Some(open) = opening(
            agents,
            plan,
            id,
            prepared.get(&id).and_then(|p| p.fallback.as_deref()),
        ) {
            step(agents, Step::Decide(open))?;
        }
    }
    Ok(())
}

fn reset_retirements(plan: &ResumePlan, agent: &SavedAgent) -> Option<NonEmpty<LocalRow>> {
    if plan.options.resume_on_reset {
        return None;
    }
    let state = &agent.control;
    let unschedule = state
        .schedules()
        .iter()
        .filter(|(_, schedule)| schedule.origin == ScheduleOrigin::ProviderReset)
        .map(|(label, _)| LocalControl::Unscheduled {
            label: label.into(),
        });
    let withdraw = NonEmpty::collect(state.mail().pending().filter_map(|(id, post)| {
        matches!(
            post.sender,
            Sender::Wakeup {
                origin: ScheduleOrigin::ProviderReset,
                ..
            }
        )
        .then_some(id)
    }))
    .map(|posts| LocalControl::Withdrawn { posts });
    NonEmpty::collect(unschedule.chain(withdraw).map(LocalRow::Control))
}

fn opening(
    agents: &BTreeMap<AgentId, SavedAgent>,
    plan: &ResumePlan,
    id: AgentId,
    fallback: Option<&str>,
) -> Option<Act> {
    let agent = &agents[&id];
    let state = &agent.control;
    let mail = state.mail();
    let parent = agent.started.lineage.parent();
    let reserved = reserved(plan, id, agent);
    let (_, imported, discarded) = decision::opening_mail(state, reserved);
    if !decision::opens(state, parent, &imported, &discarded) {
        return None;
    }
    let describe = |ids: &[PostId]| -> Vec<String> {
        mail.pending()
            .filter(|(post, _)| ids.contains(post))
            .map(|(_, post)| describe(post))
            .collect()
    };
    let arrived = describe(&imported);
    let withdrawn = describe(&discarded);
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
    Some(Act::Open {
        agent: id,
        reserved,
        note: ChatMessage::user(text),
        rows: (!withdrawn.is_empty())
            .then(|| {
                Presentation::from(Forensic::SystemNote {
                    text: format!("restart withdrew {}", withdrawn.join("; ")),
                })
            })
            .into_iter()
            .collect(),
        report: mail.owes(parent).then(|| {
            notice(
                &agent.started.name,
                &status,
                Duration::from_millis(plan.options.now.saturating_sub(agent.last_activity)),
            )
        }),
    })
}

/// How an opening tells the agent of a post it imported or withdrew.
fn describe(post: &Post) -> String {
    match &post.sender {
        Sender::Human { preface } => {
            let preface = preface
                .as_ref()
                .map_or_else(String::new, |p| format!("{p}\n"));
            format!("[human]\n{preface}{}", post.text)
        }
        Sender::Agent { from } => format!("[agent {from}]\n{}", post.text),
        Sender::Report { child } => format!("[report from agent {child}]\n{}", post.text),
        Sender::Seed(SeedKind::Prompt) => format!("[previous prompt]\n{}", post.text),
        Sender::Wakeup { .. } => format!("[wakeup]\n{}", post.text),
        Sender::Command(verb) => {
            format!(
                "command {verb:?}: {}",
                post.text.lines().next().unwrap_or_default()
            )
        }
        Sender::Surface => format!("surface: {}", post.text.lines().next().unwrap_or_default()),
        Sender::Seed(SeedKind::Continue) => "stale continuation".into(),
    }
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

/// One recovery write: a local line of one agent, or a decision.
enum Step {
    Local(AgentId, NonEmpty<LocalRow>),
    Decide(Act),
}

/// A decision still to be completed from the state before its line.
enum Act {
    Fire {
        agent: AgentId,
        label: String,
        next: Option<u64>,
        prompt: String,
    },
    Stage(NonEmpty<(AgentId, SeedKind, String)>),
    Open {
        agent: AgentId,
        reserved: Option<PostId>,
        note: ChatMessage,
        rows: Vec<Presentation>,
        report: Option<String>,
    },
}

impl Act {
    fn decision(self, pre: &Pre<'_>) -> Result<Decision, Refusal> {
        match self {
            Self::Fire {
                agent,
                label,
                next,
                prompt,
            } => pre.fire(agent, &label, next, prompt),
            Self::Stage(seeds) => Ok(Decision::Stage(seeds)),
            Self::Open {
                agent,
                reserved,
                note,
                rows,
                report,
            } => pre.open(agent, reserved, note, rows, report),
        }
    }
}

impl Step {
    /// The agent whose context checks the transcript rows of this step.
    fn owner(&self) -> Option<AgentId> {
        match self {
            Self::Local(id, _) | Self::Decide(Act::Open { agent: id, .. }) => Some(*id),
            Self::Decide(Act::Fire { .. } | Act::Stage(_)) => None,
        }
    }
}

fn dry_step(
    agents: &mut BTreeMap<AgentId, SavedAgent>,
    forest: &mut Forest,
    written: &mut Cursor,
    stamp: u64,
    step: Step,
) -> io::Result<()> {
    let number = written
        .commit
        .checked_add(1)
        .ok_or_else(|| invalid("run line number overflow"))?;
    let states: BTreeMap<_, _> = agents
        .iter()
        .map(|(id, agent)| (*id, &agent.control))
        .collect();
    let pre = Pre {
        number,
        stamp,
        forest,
        states,
        context: step.owner().and_then(|id| agents[&id].context.as_ref()),
    };
    let line = match step {
        Step::Local(agent, rows) => Line::Local { agent, rows },
        Step::Decide(act) => Line::Decision(act.decision(&pre).map_err(invalid)?),
    };
    let stepped = line.apply(&pre).map_err(invalid)?;
    for (id, control) in stepped.touched {
        agents
            .get_mut(&id)
            .expect("recovery touches a known agent")
            .control = control;
    }
    for (index, (id, value)) in line.project().into_iter().enumerate() {
        let locus = Locus {
            seq: Seq::new(number, index),
            bytes: 0..0,
            sum: Sum::of(&[]),
        };
        let row = Recorded::new(id, locus, stamp, value);
        let agent = agents.get_mut(&id).expect("recovery touches a known agent");
        let context = agent.context.as_mut().expect("an open agent has a context");
        fold_transcripts(context, [&row], None).map_err(invalid)?;
    }
    forest.install(stepped.delta);
    written.commit = number;
    Ok(())
}

fn real_step(
    agents: &mut BTreeMap<AgentId, SavedAgent>,
    log: &mut Log,
    stamp: u64,
    step: Step,
) -> io::Result<()> {
    let owner = step.owner();
    #[cfg(any(test, feature = "test-util"))]
    let cut = match &step {
        Step::Decide(Act::Open { .. }) => Some(crate::crash::Point::ResumeOpenedOne),
        Step::Decide(Act::Fire { .. }) => Some(crate::crash::Point::FireCommitted),
        Step::Local(..) | Step::Decide(Act::Stage(_)) => None,
    };
    let appended = match step {
        Step::Local(id, rows) => {
            let SavedAgent {
                control, context, ..
            } = agents.get_mut(&id).expect("recovery touches a known agent");
            let line = Line::Local { agent: id, rows };
            log.append(line, &mut [(id, control)], context.as_mut(), stamp)
        }
        Step::Decide(act) => {
            let mut context = None;
            let mut held = Vec::new();
            for (id, agent) in agents.iter_mut() {
                let SavedAgent {
                    control,
                    context: saved,
                    ..
                } = agent;
                if owner == Some(*id) {
                    context = saved.as_mut();
                }
                held.push((*id, control));
            }
            let decision = act
                .decision(&log.pre(stamp, &held, context.as_deref()))
                .map_err(invalid)?;
            log.append(Line::Decision(decision), &mut held, context, stamp)
        }
    };
    let _ = appended.map_err(|error| match error {
        AppendError::Refused(refusal) => invalid(refusal),
        AppendError::Failed(error) => {
            let dir = log.dir().expect("a reopened log has a directory");
            failed(dir, RecordingStage::Append, &error)
        }
        AppendError::Broken => io::Error::other("the run log is broken by an earlier failed write"),
    })?;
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
