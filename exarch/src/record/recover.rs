//! Validation of a crash prefix and the one plan that reconciles it, never a
//! replay of its work.
//!
//! Every prefix of a plan's lines is a valid log: each line consumes what
//! caused it, so planning again from a prefix converges on the same facts.

use super::context::Context;
use super::decision::build::{opening_mail, opens};
use super::inflight::evidence;
use super::log::{PhysicalLine, read_lines, write_through};
use super::{
    AgentId, Brief, Cause, Commit, Cursor, Decision, Draft, Failure, Forensic, Life, Line,
    LocalControl, LocalPost, LocalRow, LocalSender, LocalTranscript, Log, ModelSelection, NonEmpty,
    Post, PostId, QuiesceReason, RECORD, Record, Recorded, RecordedFolder, Replay, Sandbox,
    ScheduleOrigin, SeedKind, Sender, ShellLocation, SideRow, Status, Unavailable, Verb, joined,
    notice, or_a_picture, quiesce_rows, wakeup_text,
};
use crate::failure::RecordingStage;
use crate::policy::Profile;
use ral_core::own::OwnDir;
use ral_core::path::CwdPath;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct ValidatedTree {
    pub(crate) file: File,
    pub(crate) measured_len: u64,
    pub(crate) replay: Replay,
}

pub(crate) fn scan(mut file: File, run_dir: &OwnDir) -> io::Result<ValidatedTree> {
    let path = run_dir.path().join(RECORD);
    let measured_len = file.metadata()?.len();
    let mut replay = Replay::new(run_dir.clone());
    for line in read_lines(&mut file, &path, replay.written(), measured_len)? {
        let line = match line {
            Ok(line) => line,
            Err(error)
                if error.is_tear()
                    && error.bytes.end == measured_len
                    && replay.written().commit != 0 =>
            {
                break;
            }
            Err(error) => return Err(error.into()),
        };
        let _ = replay.accept(&line).map_err(invalid)?;
    }
    if replay.written().commit == 0 {
        return Err(invalid(format!(
            "{} has no published start line",
            ral_core::path::shown(&path)
        )));
    }
    Ok(ValidatedTree {
        file,
        measured_len,
        replay,
    })
}

/// Launch details read from the beginning of the log.
pub(crate) struct LaunchHeader {
    pub(crate) location: ShellLocation,
    pub(crate) returns: bool,
    /// Folders from the last brief before the first message; `None` for runs not started by an app.
    pub(crate) folders: Option<Vec<RecordedFolder>>,
    /// The profile of the same brief.
    pub(crate) profile: Option<Profile>,
    /// The first words said to an agent.
    pub(crate) words: Option<String>,
    /// A line could not be read, so the words may be beyond it.
    pub(crate) cut: bool,
}

impl LaunchHeader {
    /// Whether the log was read far enough to show that nothing was said to any agent.
    pub(crate) fn unsaid(&self) -> bool {
        self.words.is_none() && !self.cut
    }
}

/// [`LaunchHeader::unsaid`] of the log in `run_dir`.
pub(crate) fn unsaid(run_dir: &OwnDir) -> bool {
    launch_header(run_dir).is_ok_and(|head| head.unsaid())
}

/// Read the log in `run_dir` from its first line to the first words, writing nothing. A fault
/// after the first line only ends the reading.
pub(crate) fn launch_header(run_dir: &OwnDir) -> io::Result<LaunchHeader> {
    let path = run_dir.path().join(RECORD);
    let mut file = run_dir.open(RECORD)?;
    let len = file.metadata()?.len();
    let mut lines = read_lines(&mut file, &path, Cursor::start(), len)?;
    let first = lines.next().transpose()?;
    let Some(Line::Decision(Decision::Start {
        tools,
        returns,
        place,
        machine,
        ..
    })) = first.as_ref().map(PhysicalLine::line)
    else {
        return Err(invalid(format!(
            "{} does not begin with a start line",
            ral_core::path::shown(&path)
        )));
    };
    let mut head = LaunchHeader {
        location: ShellLocation::of(place.as_ref(), *machine, *tools),
        returns: *returns,
        folders: None,
        profile: None,
        words: None,
        cut: false,
    };
    for line in lines {
        let Ok(line) = line else {
            head.cut = true;
            break;
        };
        match line.line() {
            Line::Decision(Decision::Stage(seeds)) => {
                head.words = seeds
                    .iter()
                    .find(|(_, kind, _)| *kind == SeedKind::Prompt)
                    .map(|(.., text)| text.clone());
            }
            Line::Local { rows, .. } => {
                for row in rows {
                    match row {
                        LocalRow::Control(LocalControl::Briefed(brief)) => {
                            let mut folders = brief.folders.clone();
                            folders.retain(|folder| folder.withdrawn.is_none());
                            head.folders = Some(folders);
                            head.profile = brief.profile;
                        }
                        // No app's says so, and the terminal's say so after the folders.
                        LocalRow::Control(LocalControl::Sandboxed(_)) => head.folders = None,
                        LocalRow::Control(LocalControl::Posted(LocalPost {
                            sender: LocalSender::Human,
                            text,
                            ..
                        })) => {
                            head.words = Some(or_a_picture(text).to_owned());
                            break;
                        }
                        LocalRow::Control(_) | LocalRow::Authored(_) => {}
                    }
                }
            }
            Line::Decision(_) => {}
        }
        if head.words.is_some() {
            break;
        }
    }
    Ok(head)
}

/// Where the shells work of the sandbox that the log in `run_dir` names last, if it is read so far.
pub(crate) fn worked_in(run_dir: &OwnDir) -> Option<CwdPath> {
    let mut file = run_dir.open(RECORD).ok()?;
    let len = file.metadata().ok()?.len();
    let path = run_dir.path().join(RECORD);
    let lines = read_lines(&mut file, &path, Cursor::start(), len).ok()?;
    let cwd = |line: PhysicalLine| match line.line() {
        Line::Local { rows, .. } => rows.iter().rev().find_map(|row| match row {
            LocalRow::Control(LocalControl::Sandboxed(sandbox)) => Some(sandbox.cwd.clone()),
            LocalRow::Control(_) | LocalRow::Authored(_) => None,
        }),
        Line::Decision(_) => None,
    };
    lines.map_while(Result::ok).filter_map(cwd).last()
}

/// The torn tail of a file of `len` bytes whose whole lines end at `scanned`.
fn tear(scanned: Cursor, len: u64) -> Option<(u64, u64)> {
    (scanned.end < len).then_some((scanned.end, len))
}

impl ValidatedTree {
    #[cfg(test)]
    pub(crate) fn tear(&self) -> Option<(u64, u64)> {
        tear(self.replay.written(), self.measured_len)
    }

    fn path(&self) -> PathBuf {
        self.replay.run_dir().path().join(RECORD)
    }

    /// `agent`'s records in the lines that were validated, read again.
    pub(crate) fn records(
        &self,
        agent: AgentId,
    ) -> io::Result<impl Iterator<Item = io::Result<Recorded<Record>>> + use<>> {
        let end = self.replay.written().end;
        let lines = read_lines(self.file.try_clone()?, &self.path(), Cursor::start(), end)?;
        Ok(lines.flat_map(move |line| match line {
            Ok(line) => {
                let rows = line.records().into_iter();
                rows.filter(|row| row.agent() == agent).map(Ok).collect()
            }
            Err(error) => vec![Err(error.into())],
        }))
    }
}

/// The disposition of the run's previous shells.
#[cfg_attr(
    not(all(unix, feature = "vm")),
    allow(
        dead_code,
        reason = "Windows reaches no place, and a build may have no machine"
    )
)]
pub(crate) enum OldShellStatus {
    /// They were this machine's, which has not looked.
    Here,
    /// They have ended with all that they started.
    Ended { place: String },
    /// The place cannot say so, for the reason given.
    Unsaid { place: String, why: String },
    /// They were in a virtual machine; the new one is without the folders `left` out, and why.
    NewMachine { left: Vec<String> },
    /// A chat has none.
    None,
}

const NEW_MACHINE: &str = "The machine is a new one: what was installed or saved in the old one \
                           outside the shared folders is gone.";

impl OldShellStatus {
    /// The shell recovery notice for a resumed agent.
    fn notice(&self) -> String {
        let fresh = "Shell bindings, cwd and background workers were not restored.";
        let scratch = "$EXARCH_SCRATCH is a fresh directory";
        match self {
            Self::Here => format!(
                "{fresh} {scratch} at the same path. Surviving host processes may still run. Old \
                 descriptors still refer to the retired objects, even after sweeping; reopening \
                 the path reaches the new directory."
            ),
            Self::Ended { place } => format!(
                "{fresh} {scratch}. The run's old shells at '{place}' have ended, with every \
                 process that they started."
            ),
            Self::Unsaid { .. } => format!(
                "{fresh} {scratch}. {} Look at what is there before you repeat anything.",
                self.warning().unwrap_or_default()
            ),
            Self::NewMachine { .. } => format!("{fresh} {scratch}. {NEW_MACHINE}"),
            Self::None => String::new(),
        }
    }

    /// Warn the user about shells that may remain or state that was lost.
    pub(crate) fn warning(&self) -> Option<String> {
        match self {
            Self::Unsaid { place, why } => Some(format!(
                "Nobody can say whether the run's old shells at '{place}' have ended, so what \
                 they started may still run there: {why}."
            )),
            Self::NewMachine { left } => {
                Some([&[NEW_MACHINE.to_owned()], &left[..]].concat().join("\n"))
            }
            Self::Here | Self::Ended { .. } | Self::None => None,
        }
    }
}

pub(crate) struct ResumeOptions {
    pub(crate) now: u64,
    pub(crate) headless: bool,
    pub(crate) seed: Option<(SeedKind, String)>,
    pub(crate) resume_on_reset: bool,
    pub(crate) shells: OldShellStatus,
}

/// Log data validated for the recovery planner.
pub(crate) struct ResumeEvidence {
    /// Recovery evidence for dispatched calls that have no answer.
    evidence: BTreeMap<AgentId, String>,
    /// The pending copy of the submitted seed at each root it addresses.
    reserved: BTreeMap<AgentId, PostId>,
}

impl ResumeEvidence {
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
    root: impl Fn(AgentId, &Replay) -> io::Result<()>,
) -> io::Result<ResumeEvidence> {
    let replay = &tree.replay;
    let roots: Vec<_> = replay
        .open()
        .filter(|&id| parent_of(replay, id).is_none())
        .collect();
    if roots.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the exarchate has no open agent that answers to you",
        ));
    }
    if options.headless && roots.len() != 1 {
        return Err(invalid(format!(
            "a headless resume needs exactly one open agent that answers to you, not {}",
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
    for id in replay.open() {
        let name = &replay.head(id).started.name;
        if let Some(previous) = names.insert(name, id) {
            return Err(invalid(format!(
                "agents {previous} and {id} both hold the open name {name:?}"
            )));
        }
        if parent_of(replay, id).is_none() {
            root(id, replay)?;
        }
        if let Some(dispatch) = context(replay, id).in_flight() {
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
            roots.iter().take(addressed).filter_map(|&id| {
                replay
                    .control(id)
                    .mail()
                    .pending()
                    .find_map(|(post_id, post)| {
                        (post.sender == Sender::Seed(*kind) && post.text == *text)
                            .then_some((id, post_id))
                    })
            })
        })
        .collect();
    let path = tree.path();
    let written = tree.replay.written();
    let evidence = evidence(&mut tree.file, &path, written, &dispatches, true)?;
    Ok(ResumeEvidence { evidence, reserved })
}

/// Each booking due at the resume time, with its successor if it recurs.
pub(crate) type Due = Vec<(String, Option<u64>)>;

/// The preflight result for one open agent.
pub(crate) enum Outcome {
    Ready {
        selected: Box<ModelSelection>,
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
    draft: Draft,
    seeds: Vec<(AgentId, PostId)>,
    #[cfg(test)]
    fail_after: Option<usize>,
}

/// Plan the lines that close each lost helper, settle every other open agent and
/// stage the submission. No I/O.
pub(crate) fn plan(
    tree: ValidatedTree,
    admitted: ResumeEvidence,
    options: &ResumeOptions,
    outcomes: &BTreeMap<AgentId, Outcome>,
    sandbox: Option<&Sandbox>,
    brief: Option<&Brief>,
) -> io::Result<Recovery> {
    let ValidatedTree {
        file,
        measured_len,
        replay,
        ..
    } = tree;
    let ResumeEvidence {
        mut evidence,
        reserved: pending,
    } = admitted;
    let written = replay.written();
    let mut draft = Draft::new(replay, options.now);

    for (&id, outcome) in outcomes.iter().rev() {
        if let Outcome::Lost(why) = outcome
            && draft
                .replay
                .forest()
                .get(id)
                .is_some_and(|node| node.is_open())
        {
            let line = closing(&draft, id, options.now, why)?;
            let _ = push(&mut draft, line)?;
        }
    }

    // A parent's opening imports what its helpers' lines post, so they go first.
    let survivors: Vec<_> = draft.replay.open().collect();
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
        let unread = || draft.replay.control(id).mail().heard();
        let reserved = pending.get(&id).copied().or_else(unread);
        if let Some(open) = opening(&draft, id, reserved, options)? {
            let _ = push(&mut draft, Line::Decision(open))?;
        }
        // An opening is the agent's to read; no window shows it.
        if let Some(text) = options.shells.warning()
            && parent_of(&draft.replay, id).is_none()
        {
            let told = LocalRow::Authored(SideRow::from(Forensic::SystemNote { text }).into());
            let rows = NonEmpty::one(told);
            let _ = push(&mut draft, Line::Local { agent: id, rows })?;
        }
        configure(&mut draft, id, selected, system, sandbox, brief)?;
    }

    let mut seeds = Vec::new();
    if let Some((kind, text)) = &options.seed {
        let roots: Vec<_> = draft
            .replay
            .open()
            .filter(|&id| parent_of(&draft.replay, id).is_none())
            .collect();
        let wanted = roots.iter().copied().filter(|&id| match kind {
            SeedKind::Prompt => roots.first() == Some(&id),
            SeedKind::Continue => draft.replay.control(id).mail().life() == Life::Interrupted,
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
            let root = &draft.replay.head(roots[0]).started.name;
            return Err(invalid(format!(
                "agent {root:?} is not interrupted; resume headless with --prompt or --file instead"
            )));
        }
    }
    Ok(Recovery {
        file,
        measured_len,
        scanned: written,
        draft,
        seeds,
        #[cfg(test)]
        fail_after: None,
    })
}

/// A failed commit, by what it may have left in the file.
#[derive(Debug)]
pub(crate) enum Unwritten {
    /// None of the new lines is in the file.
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
    pub(crate) fn commit(self) -> Result<Recovered, Unwritten> {
        let Self {
            mut file,
            measured_len,
            scanned,
            draft,
            seeds: _,
            #[cfg(test)]
            fail_after,
        } = self;
        let dir = draft.replay.run_dir();
        let path = ral_core::path::shown(dir.path().join(RECORD));
        let found = file.metadata().map_err(Unwritten::Untouched)?.len();
        if found != measured_len {
            return Err(Unwritten::Untouched(invalid(format!(
                "{path} changed length after validation ({measured_len} to {found} bytes); \
                 something else is writing it"
            ))));
        }
        let untouched =
            |error: io::Error| Unwritten::Untouched(failed(dir, RecordingStage::Sync, &error));
        let uncertain = |stage, error: io::Error| Unwritten::Uncertain(failed(dir, stage, &error));
        if tear(scanned, measured_len).is_some() {
            file.set_len(scanned.end)
                .and_then(|()| file.sync_data())
                .map_err(untouched)?;
            crate::crash::hit(crate::crash::Point::ResumeTruncated);
        }
        // No line may follow a file whose name power loss could still take.
        dir.sync().map_err(|error| untouched(error.into()))?;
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
        Ok(draft.install(file))
    }
}

pub(super) fn failed(dir: &OwnDir, stage: RecordingStage, error: &io::Error) -> io::Error {
    Unavailable::Failed(Arc::new(Failure::recording(dir, stage, error))).into()
}

fn push(draft: &mut Draft, line: Line) -> io::Result<Vec<Commit>> {
    draft.push(line).map_err(invalid)
}

fn context(replay: &Replay, id: AgentId) -> &Context {
    replay.context(id).expect("an open agent has a context")
}

fn parent_of(replay: &Replay, id: AgentId) -> Option<AgentId> {
    replay.forest().get(id)?.lineage.parent()
}

/// The close of a helper that cannot be reopened, telling a parent it owed why.
fn closing(draft: &Draft, id: AgentId, now: u64, why: &str) -> io::Result<Line> {
    if parent_of(&draft.replay, id).is_none() {
        return Err(invalid(format!("cannot resume the human root {id}: {why}")));
    }
    let report = format!(
        "{}\n[EXARCH // It could not be reopened after a restart, and is closed: {why}]",
        restarted_notice(draft.replay.head(id), now)
    );
    draft
        .pre()
        .close(id, None, Cause::Restarted, report)
        .map(Line::Decision)
        .map_err(invalid)
}

fn restarted_notice(head: &super::AgentActivity, now: u64) -> String {
    notice(
        &head.started.name,
        &Status::<()>::Failed(Cause::Restarted),
        Duration::from_millis(now.saturating_sub(head.last_activity)),
    )
}

/// Without a resume on reset, a root's provider reset bookings and their
/// pending wakeups go.
fn retire_resets(draft: &mut Draft, options: &ResumeOptions, id: AgentId) -> io::Result<()> {
    if options.resume_on_reset {
        return Ok(());
    }
    let state = draft.replay.control(id);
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
    let history = context(&draft.replay, id);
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
        let Some(schedule) = draft
            .replay
            .control(id)
            .schedules()
            .get(label)
            .filter(|schedule| schedule.next_unix_ms <= now)
        else {
            continue;
        };
        let missed = format!("missed at {}", timestamp(schedule.next_unix_ms));
        let prompt = wakeup_text(label, missed, &schedule.prompt);
        let fire = draft
            .pre()
            .fire(id, label, *next, prompt)
            .map_err(invalid)?;
        let _ = push(draft, Line::Decision(fire))?;
    }
    Ok(())
}

/// Record a changed system prompt, and with a root its changed model, the exarchate's changed
/// sandbox and its folders: a helper keeps the model it was recorded with.
fn configure(
    draft: &mut Draft,
    id: AgentId,
    selected: &ModelSelection,
    system: &str,
    sandbox: Option<&Sandbox>,
    brief: Option<&Brief>,
) -> io::Result<()> {
    let root = parent_of(&draft.replay, id).is_none();
    let model = (root && draft.replay.control(id).model().selected() != selected).then(|| {
        LocalRow::Control(LocalControl::ModelChanged {
            selected: selected.clone(),
        })
    });
    let system = (&**context(&draft.replay, id).system() != system).then(|| {
        LocalRow::Authored(
            LocalTranscript::System {
                text: system.to_owned(),
            }
            .into(),
        )
    });
    let sandbox = sandbox
        .filter(|&sandbox| root && draft.replay.sandbox() != Some(sandbox))
        .map(|sandbox| LocalRow::Control(LocalControl::Sandboxed(sandbox.clone())));
    // Changed or not: the places in the list before may be others.
    let brief = (brief.filter(|_| root))
        .map(|brief| LocalRow::Control(LocalControl::Briefed(brief.clone())));
    let rows = model.into_iter().chain(system).chain(sandbox).chain(brief);
    let rows = NonEmpty::collect(rows);
    rows.map_or(Ok(()), |rows| {
        push(draft, Line::Local { agent: id, rows }).map(drop)
    })
}

/// The opening `id` is due, if any.
fn opening(
    draft: &Draft,
    id: AgentId,
    reserved: Option<PostId>,
    options: &ResumeOptions,
) -> io::Result<Option<Decision>> {
    let now = options.now;
    let replay = &draft.replay;
    let state = replay.control(id);
    let mail = state.mail();
    let parent = parent_of(replay, id);
    let (_, imported, discarded) = opening_mail(state, reserved);
    if !opens(state, parent, &imported, &discarded) {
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
        replay
            .open()
            .filter(|&child| parent_of(replay, child) == Some(id))
            .map(|child| format!("{} (agent {child})", replay.head(child).started.name))
            .collect(),
    );
    let bookings = shown(
        state
            .schedules()
            .iter()
            .map(|(label, schedule)| format!("{label} at {}", timestamp(schedule.next_unix_ms)))
            .collect(),
    );
    let note = format!(
        "Resumed at {}; last active at {}.\n{}",
        timestamp(now),
        timestamp(replay.head(id).last_activity),
        options.shells.notice(),
    );
    // Names, labels and keys are a model's words, so they are passed on too.
    let pins = shown(state.pins().keys().cloned().collect());
    let mut received = format!(
        "[EXARCH // Surviving helpers: {helpers}. Armed wakeups: {bookings}. Pins: {pins}.]"
    );
    if !arrived.is_empty() {
        received.push_str("\n\nInput received before restart:\n");
        received.push_str(&arrived.join("\n\n"));
    }
    let rows = (!withdrawn.is_empty())
        .then(|| {
            SideRow::from(Forensic::SystemNote {
                text: format!("restart withdrew {}", withdrawn.join("; ")),
            })
        })
        .into_iter()
        .collect();
    let report = restarted_notice(replay.head(id), now);
    draft
        .pre()
        .open(context(replay, id), reserved, note, received, rows, report)
        .map(Some)
        .map_err(invalid)
}

/// How an opening tells the agent of a post it imported or withdrew.
fn describe(post: &Post) -> String {
    match &post.sender {
        Sender::Human => format!("[human]\n{}", joined([post].into_iter())),
        Sender::Agent { from } => format!("[agent {from}]\n{}", post.text),
        Sender::Report { child } => format!("[report from agent {child}]\n{}", post.text),
        Sender::Seed(SeedKind::Prompt) => format!("[previous prompt]\n{}", post.text),
        Sender::Wakeup { .. } => format!("[wakeup]\n{}", post.text),
        Sender::Command(verb) => {
            let verb: &dyn std::fmt::Debug = match verb {
                Verb::Model => verb,
                Verb::Other(command) => command,
            };
            format!(
                "command {verb:?}: {}",
                post.text.lines().next().unwrap_or_default()
            )
        }
        Sender::Server => "events".into(),
        Sender::Surface => format!("surface: {}", post.text.lines().next().unwrap_or_default()),
        Sender::Seed(SeedKind::Continue) => "stale continuation".into(),
    }
}

pub(crate) fn instant(ms: u64) -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_millisecond(i64::try_from(ms).ok()?).ok()
}

fn timestamp(ms: u64) -> String {
    instant(ms).map_or_else(|| format!("Unix {ms}ms"), |t| t.to_string())
}

fn invalid(reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
