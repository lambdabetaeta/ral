//! Validation of a crash prefix and the one plan that reconciles it, never a
//! replay of its work.
//!
//! Every prefix of a plan's lines is a valid log: each line consumes what
//! caused it, so planning again from a prefix converges on the same facts.

use super::context::Context;
use super::decision::{self, Pre};
use super::inflight::evidence;
use super::log::{read_lines, write_through};
use super::{
    AgentId, Cause, Commit, Control, ControlState, Cursor, Decision, Draft, Failure, Forensic,
    Forest, Life, Line, Lineage, LocalControl, LocalRow, LocalTranscript, Log, NonEmpty, Post,
    PostId, Presentation, QuiesceReason, RECORD, Record, Recorded, Resumed, ScheduleOrigin,
    SeedKind, Selected, Sender, Snapshot, Started, Status, Transcript, Unavailable,
    fold_transcripts, notice, quiesce_rows,
};
use crate::failure::RecordingStage;
use crate::provider::Usage;
use genai::chat::ChatMessage;
use ral_core::own::OwnDir;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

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
        let newborn = act.newborn();
        let seeds = newborn.and(context).map(Context::fork_seeds);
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
        // A birth's rows open its context in one fold, which hands the seeds to
        // the row that inherits.
        if let Some(id) = newborn
            && let Some(context) = agents.get_mut(&id).and_then(|a| a.context.as_mut())
        {
            let rows = records.iter().filter(|row| row.agent() == id);
            fold_transcripts(context, rows, seeds).map_err(invalid)?;
        }
        for row in &records {
            let agent = agents
                .get_mut(&row.agent())
                .expect("an applied line shows rows to known agents");
            if newborn != Some(row.agent())
                && let Some(context) = &mut agent.context
            {
                fold_transcripts(context, [row], None).map_err(invalid)?;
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
    pub(crate) fn snapshot(&self, agent: AgentId) -> io::Result<Snapshot> {
        Ok(Snapshot::bounded(
            self.file.try_clone()?,
            self.path.clone(),
            agent,
            self.written,
        ))
    }
}

pub(crate) struct ResumeOptions {
    pub(crate) now: u64,
    pub(crate) headless: bool,
    pub(crate) seed: Option<(SeedKind, String)>,
    pub(crate) resume_on_reset: bool,
}

/// What admission read from the file for the planner.
pub(crate) struct Admitted {
    /// What each dispatched, unanswered call is told.
    evidence: BTreeMap<AgentId, String>,
    /// The pending copy of the submitted seed at each root it addresses.
    reserved: BTreeMap<AgentId, PostId>,
}

impl Admitted {
    /// Whether the submitted seed already sits pending in the file.
    pub(crate) fn reserved(&self) -> bool {
        !self.reserved.is_empty()
    }
}

/// Refuse a resume that cannot go ahead, whatever becomes of its helpers. `root`
/// says whether an open human root can reopen. Nothing is written.
pub(crate) fn admit(
    tree: &mut ValidatedTree,
    options: &ResumeOptions,
    root: impl Fn(AgentId, &SavedAgent) -> io::Result<()>,
) -> io::Result<Admitted> {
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
        .filter(|(_, node)| node.is_open())
        .map(|(id, _)| (id, &tree.agents[&id]))
        .collect();
    let roots: Vec<_> = open
        .iter()
        .copied()
        .filter(|(_, agent)| agent.started.lineage.parent().is_none())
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
    let mut dispatches = BTreeMap::new();
    for &(id, agent) in &open {
        let name = &agent.started.name;
        if let Some(previous) = names.insert(name, id) {
            return Err(invalid(format!(
                "agents {previous} and {id} both hold the open name {name:?}"
            )));
        }
        if agent.started.lineage.parent().is_none() {
            root(id, agent)?;
        }
        if let Some(dispatch) = agent.context().in_flight() {
            let _ = dispatches.insert(id, dispatch.clone());
        }
    }
    let reserved = options
        .seed
        .iter()
        .flat_map(|(kind, text)| {
            // A prompt addresses the first root; a continuation, each of them.
            let addressed = match kind {
                SeedKind::Prompt => 1,
                SeedKind::Continue => roots.len(),
            };
            roots.iter().take(addressed).filter_map(|&(id, agent)| {
                agent.control.mail().pending().find_map(|(post_id, post)| {
                    (post.sender == Sender::Seed(*kind) && post.text == *text)
                        .then_some((id, post_id))
                })
            })
        })
        .collect();
    let evidence = evidence(&mut tree.file, &tree.path, tree.written, &dispatches, true)?;
    Ok(Admitted { evidence, reserved })
}

/// Each booking due at the resume time, with its successor if it recurs.
pub(crate) type Due = Vec<(String, Option<u64>)>;

/// What preflight found of one open agent.
pub(crate) enum Outcome {
    Ready {
        selected: Box<Selected>,
        system: String,
        due: Due,
    },
    /// Why this helper cannot be reopened. Its descendants have no outcome.
    Lost(String),
}

/// The lines a resume owes the file, accepted and not yet written.
pub(crate) struct Recovery {
    file: File,
    /// The file's length as scanned, any torn tail included.
    measured_len: u64,
    /// The end of the scanned prefix.
    scanned: Cursor,
    torn: bool,
    draft: Draft,
    seeds: Vec<(AgentId, PostId)>,
    #[cfg(test)]
    fail_after: Option<usize>,
}

/// What recovery keeps of an agent beside its folds.
struct Facts {
    name: String,
    last_activity: u64,
}

/// Plan the lines that close each lost helper, settle every other open agent and
/// stage the submission. No I/O.
pub(crate) fn plan(
    tree: ValidatedTree,
    admitted: Admitted,
    options: &ResumeOptions,
    outcomes: &BTreeMap<AgentId, Outcome>,
) -> io::Result<Recovery> {
    let ValidatedTree {
        file,
        measured_len,
        written,
        tear,
        forest,
        agents,
        ..
    } = tree;
    let Admitted {
        mut evidence,
        reserved: pending,
    } = admitted;
    let mut facts = BTreeMap::new();
    let mut states = BTreeMap::new();
    let mut contexts = BTreeMap::new();
    for (id, agent) in agents {
        let _ = facts.insert(
            id,
            Facts {
                name: agent.started.name,
                last_activity: agent.last_activity,
            },
        );
        let _ = states.insert(id, agent.control);
        if let Some(context) = agent.context {
            let _ = contexts.insert(id, context);
        }
    }
    let mut draft = Draft::resume(written, forest, states, contexts, options.now);

    for (&id, outcome) in outcomes.iter().rev() {
        if let Outcome::Lost(why) = outcome
            && draft.node(id).is_some_and(|node| node.is_open())
        {
            let line = closing(&draft, id, &facts[&id], options.now, why)?;
            let _ = push(&mut draft, line)?;
        }
    }

    // A parent's opening imports what its helpers' lines post, so they go first.
    let survivors: Vec<_> = draft.open().collect();
    for &id in survivors.iter().rev() {
        let Some(Outcome::Ready {
            selected,
            system,
            due,
        }) = outcomes.get(&id)
        else {
            return Err(io::Error::other(format!(
                "cannot resume agent {id}: it is open, but was not prepared"
            )));
        };
        retire_resets(&mut draft, options, id)?;
        repair(&mut draft, evidence.remove(&id), id)?;
        fire_due(&mut draft, options.now, id, due)?;
        let reserved = pending.get(&id).copied();
        if let Some(open) = opening(&draft, &facts, id, reserved, options.now)? {
            let _ = push(&mut draft, Line::Decision(open))?;
        }
        configure(&mut draft, id, selected, system)?;
    }

    let mut seeds = Vec::new();
    if let Some((kind, text)) = &options.seed {
        let roots: Vec<_> = draft
            .open()
            .filter(|&id| parent_of(&draft, id).is_none())
            .collect();
        let wanted = roots.iter().copied().filter(|&id| match kind {
            SeedKind::Prompt => roots.first() == Some(&id),
            SeedKind::Continue => control(&draft, id).mail().life() == Life::Interrupted,
        });
        let mut unstaged = Vec::new();
        for id in wanted {
            match pending.get(&id) {
                Some(&post) => seeds.push((id, post)),
                None => unstaged.push((id, *kind, text.clone())),
            }
        }
        if let Some(unstaged) = NonEmpty::collect(unstaged) {
            let commits = push(&mut draft, Line::Decision(Decision::Stage(unstaged)))?;
            seeds.extend(
                commits
                    .iter()
                    .map(|commit| (commit.agent(), PostId::of(commit))),
            );
        }
        if options.headless && seeds.is_empty() {
            let root = &facts[&roots[0]].name;
            return Err(invalid(format!(
                "agent {root:?} is not interrupted; resume headless with --prompt or --file instead"
            )));
        }
    }
    Ok(Recovery {
        file,
        measured_len,
        scanned: written,
        torn: tear.is_some(),
        draft,
        seeds,
        #[cfg(test)]
        fail_after: None,
    })
}

/// A failed commit, by what it may have left in the file.
#[derive(Debug)]
pub(crate) enum Unwritten {
    /// The file is as it was.
    Untouched(io::Error),
    /// The file may hold the new lines, or part of them.
    Uncertain(io::Error),
}

pub(crate) struct Recovered {
    pub(crate) log: Log,
    /// The transcripts of the open agents.
    pub(crate) contexts: BTreeMap<AgentId, Context>,
}

impl Recovery {
    /// The posts that carry the submission, reserved or newly staged.
    pub(crate) fn seeds(&self) -> &[(AgentId, PostId)] {
        &self.seeds
    }

    /// Let only `bytes` of the batch reach the file.
    #[cfg(test)]
    pub(crate) fn fail_after(&mut self, bytes: usize) {
        self.fail_after = Some(bytes);
    }

    /// Cut any torn tail from the scanned file and append the plan in one write,
    /// durable on return.
    pub(crate) fn commit(self, dir: &OwnDir) -> Result<Recovered, Unwritten> {
        let Self {
            mut file,
            measured_len,
            scanned,
            torn,
            draft,
            seeds: _,
            #[cfg(test)]
            fail_after,
        } = self;
        let path = ral_core::path::shown(dir.path().join(RECORD));
        let found = file.metadata().map_err(Unwritten::Untouched)?.len();
        if found != measured_len {
            return Err(Unwritten::Untouched(invalid(format!(
                "{path} changed length after validation ({measured_len} to {found} bytes); \
                 something else is writing it"
            ))));
        }
        let uncertain = |stage, error: io::Error| Unwritten::Uncertain(failed(dir, stage, &error));
        if torn {
            file.set_len(scanned.end)
                .and_then(|()| file.sync_data())
                .map_err(|error| uncertain(RecordingStage::Sync, error))?;
            #[cfg(any(test, feature = "test-util"))]
            crate::crash::hit(crate::crash::Point::ResumeTruncated);
        }
        // No line may follow a file whose name power loss could still take.
        dir.sync()
            .map_err(|error| uncertain(RecordingStage::Sync, error.into()))?;
        let _ = file
            .seek(SeekFrom::Start(scanned.end))
            .map_err(Unwritten::Untouched)?;
        let batch = draft.bytes();
        #[cfg(test)]
        let reaching = fail_after.map_or(batch.len(), |limit| limit.min(batch.len()));
        #[cfg(not(test))]
        let reaching = batch.len();
        write_through(&file, batch, reaching)
            .map_err(|error| uncertain(RecordingStage::Append, error))?;
        file.sync_data()
            .map_err(|error| uncertain(RecordingStage::Sync, error))?;
        Ok(draft.install(dir, file))
    }
}

pub(super) fn failed(dir: &OwnDir, stage: RecordingStage, error: &io::Error) -> io::Error {
    Unavailable::Failed(Arc::new(Failure::recording(Some(dir), stage, error))).into()
}

fn push(draft: &mut Draft, line: Line) -> io::Result<Vec<Commit>> {
    draft.push(line).map_err(invalid)
}

fn control(draft: &Draft, id: AgentId) -> &ControlState {
    draft.control(id).expect("a scanned agent has a state")
}

fn context(draft: &Draft, id: AgentId) -> &Context {
    draft.context(id).expect("an open agent has a context")
}

fn parent_of(draft: &Draft, id: AgentId) -> Option<AgentId> {
    draft.node(id)?.lineage.parent()
}

/// The close of a helper that cannot be reopened, telling a parent it owed why.
fn closing(draft: &Draft, id: AgentId, facts: &Facts, now: u64, why: &str) -> io::Result<Line> {
    let parent = parent_of(draft, id)
        .ok_or_else(|| invalid(format!("cannot resume the human root {id}: {why}")))?;
    let report = control(draft, id).mail().owes(Some(parent)).then(|| {
        format!(
            "{}\n[EXARCH // It could not be reopened after a restart, and is closed: {why}]",
            restarted_notice(facts, now)
        )
    });
    draft
        .pre(id)
        .close(id, None, Cause::Restarted, report)
        .map(Line::Decision)
        .map_err(invalid)
}

fn restarted_notice(facts: &Facts, now: u64) -> String {
    notice(
        &facts.name,
        &Status::<()>::Failed(Cause::Restarted),
        Duration::from_millis(now.saturating_sub(facts.last_activity)),
    )
}

/// Without a resume on reset, a root's provider reset bookings and their
/// pending wakeups go.
fn retire_resets(draft: &mut Draft, options: &ResumeOptions, id: AgentId) -> io::Result<()> {
    if options.resume_on_reset {
        return Ok(());
    }
    let state = control(draft, id);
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
    let rows = NonEmpty::collect(unschedule.chain(withdraw).map(LocalRow::Control));
    rows.map_or(Ok(()), |rows| {
        push(draft, Line::Local { agent: id, rows }).map(drop)
    })
}

/// Answer what the restart left of `id`'s turn unanswered.
fn repair(draft: &mut Draft, evidence: Option<String>, id: AgentId) -> io::Result<()> {
    let history = context(draft, id);
    let rows = (!history.is_ready())
        .then(|| quiesce_rows(history, QuiesceReason::Restarted, evidence))
        .flatten();
    rows.map_or(Ok(()), |rows| {
        let rows = rows.map(LocalRow::Authored);
        push(draft, Line::Local { agent: id, rows }).map(drop)
    })
}

/// Fire each booking of `due` that no earlier line has fired or retired.
fn fire_due(draft: &mut Draft, now: u64, id: AgentId, due: &Due) -> io::Result<()> {
    for (label, next) in due {
        let Some(schedule) = control(draft, id)
            .schedules()
            .get(label)
            .filter(|schedule| schedule.next_unix_ms <= now)
        else {
            continue;
        };
        let prompt = format!(
            "[scheduled '{label}' · missed at {}] {}",
            timestamp(schedule.next_unix_ms),
            schedule.prompt
        );
        let fire = draft
            .pre(id)
            .fire(id, label, *next, prompt)
            .map_err(invalid)?;
        let _ = push(draft, Line::Decision(fire))?;
    }
    Ok(())
}

/// Record a changed system prompt, and a root's changed model: a helper keeps
/// the model it was recorded with.
fn configure(draft: &mut Draft, id: AgentId, selected: &Selected, system: &str) -> io::Result<()> {
    let model = (parent_of(draft, id).is_none()
        && control(draft, id).model().selected() != selected)
        .then(|| {
            LocalRow::Control(LocalControl::ModelChanged {
                selected: selected.clone(),
            })
        });
    let system = (&**context(draft, id).system() != system).then(|| {
        LocalRow::Authored(
            LocalTranscript::System {
                text: system.to_owned(),
            }
            .into(),
        )
    });
    let rows = NonEmpty::collect(model.into_iter().chain(system));
    rows.map_or(Ok(()), |rows| {
        push(draft, Line::Local { agent: id, rows }).map(drop)
    })
}

/// The opening `id` is due, if any.
fn opening(
    draft: &Draft,
    facts: &BTreeMap<AgentId, Facts>,
    id: AgentId,
    reserved: Option<PostId>,
    now: u64,
) -> io::Result<Option<Decision>> {
    let state = control(draft, id);
    let mail = state.mail();
    let parent = parent_of(draft, id);
    let (_, imported, discarded) = decision::opening_mail(state, reserved);
    if !decision::opens(state, parent, &imported, &discarded) {
        return Ok(None);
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
        draft
            .open()
            .filter(|&child| parent_of(draft, child) == Some(id))
            .map(|child| format!("{} (agent {child})", facts[&child].name))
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
        "[EXARCH // Resumed at {}; last active at {}.\nSurviving helpers: {helpers}. Armed wakeups: {bookings}.\nShell bindings, cwd, background workers and pins were not restored. $EXARCH_SCRATCH is a fresh directory at the same path. Surviving host processes may still run. Old descriptors still refer to the retired objects, even after sweeping; reopening the path reaches the new directory.]\n",
        timestamp(now),
        timestamp(facts[&id].last_activity),
    );
    if !arrived.is_empty() {
        text.push_str("\nInput received before restart:\n");
        text.push_str(&arrived.join("\n\n"));
    }
    let rows = (!withdrawn.is_empty())
        .then(|| {
            Presentation::from(Forensic::SystemNote {
                text: format!("restart withdrew {}", withdrawn.join("; ")),
            })
        })
        .into_iter()
        .collect();
    let report = mail
        .owes(parent)
        .then(|| restarted_notice(&facts[&id], now));
    draft
        .pre(id)
        .open(id, reserved, ChatMessage::user(text), rows, report)
        .map(Some)
        .map_err(invalid)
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

fn timestamp(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map_or_else(|| format!("Unix {ms}ms"), |t| t.to_string())
}

fn invalid(reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
