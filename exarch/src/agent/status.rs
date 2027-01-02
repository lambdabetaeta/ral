//! The `/status` card: what a person can act on, in plain words. Nothing is changed, and no
//! idle end delayed.

use crate::agent::engine::Engine;
use crate::agent::fleet::Fleet;
use crate::agent::gauge::judge::Reading;
use crate::agent::{Body, EngineState};
use crate::card::{Card, Field, FieldVal, Mark, Span, one_spaced};
use crate::clock::{about, local, size, time_of};
use crate::exarchate::{AgentAddress, View};
use crate::record::recover::instant;
use crate::record::{AgentId, Schedule, ScheduleOrigin, ShellLocation, Summaries};
use jiff::Timestamp;
use ral_core::carrier::WaitError;
use ral_core::path::shown_at_home;
use ral_core::process::{Footprint, Scope, own_memory};
use ral_core::protocol::probe::{RetainedCgroupRow, WorkerRow, WorkerState};
use std::path::Path;
use std::time::Duration;

/// From this size on a file's line says what to do about it.
const MUCH: u64 = 1 << 30;

/// So much is shown of a scheduled prompt's first line.
const PROMPT_CHARS: usize = 80;

/// The card, or the note that says why there is none. `window` is the memory of the window
/// that asks.
pub(super) fn card(
    body: &Body,
    state: &EngineState,
    fleet: &Fleet,
    address: &AgentAddress,
    window: Option<u64>,
    within: &Scope,
) -> Result<Card, String> {
    let engine = state.live(fleet.launch.dir())?;
    survey(body, engine, fleet, address, window, within).map_err(|why| match why {
        WaitError::Disconnected(cause) => format!(
            "the ral engine was lost ({}): {cause}; it will be replaced on the next turn",
            cause.code()
        ),
        WaitError::GivenUp(_) => format!("{why}; ask again in a while"),
    })
}

/// Read all that the sections draw, without taking anything from the queue.
fn survey(
    body: &Body,
    engine: &Engine,
    fleet: &Fleet,
    address: &AgentAddress,
    window: Option<u64>,
    within: &Scope,
) -> Result<Card, WaitError> {
    let scratch = &*fleet.launch.scratch;
    let workers = engine.read(within, |t| t.workers())?;
    let left = engine.read(within, |t| t.retained_cgroups())?;
    let shell = engine.read(within, |t| t.footprint())?;
    let temporary = engine.read(within, |t| t.path_bytes(scratch))?;

    let (me, now) = (address.id(), Timestamp::now());
    let exarchate = &fleet.exarchate;
    let refused = body.client.on_hold();
    let mut limits = exarchate.survey(|view| limit(me, refused, view, now));
    limits.sort();
    let booked = exarchate.survey(|view| Some(prompts(me, view, now)));
    let running = exarchate.survey(|view| view.may_run().then_some(view.who().id));
    let others_run = running.iter().any(|&id| id != me);
    let others_evaluate = exarchate
        .live()
        .look(|state| state.agents.others_evaluate(me));

    // A helper cannot be cleared while it answers its parent.
    let (model_window, clears) = address
        .inspect(|view| {
            let answers = address.parent().is_some() && view.mail().answering().is_some();
            (view.model().window(), !answers)
        })
        .unwrap_or_default();
    let search = fleet.may_search(Some(engine));
    let reader = body.client.reader(fleet.launch.policy.tools, search);
    let reading = body.reading(&reader, model_window);
    let known = model_window.is_some_and(|tokens| tokens > 0);

    let location = fleet.launch.factory.location();
    let dir = fleet.launch.dir().path();
    let session = ral_core::path::tree::bytes(dir);
    Ok(pane(
        &title(address.parent().map(|_| address.name()), now),
        limits.into_iter().map(|(_, line)| line).collect(),
        chat(reading, known, clears, body.log.context().summaries()),
        work(&workers, &left, booked.concat(), others_run),
        memory(
            &location,
            own_memory(),
            shell,
            programs(&location, others_run, others_evaluate),
            window,
        ),
        disk(&location, (temporary, scratch), (session, dir)),
    ))
}

fn title(helper: Option<&str>, now: Timestamp) -> String {
    let of = helper.map_or_else(String::new, |name| format!(": {name}"));
    format!("exarch status{of}, {}", local(now))
}

/// The sections in order, a blank line between each; an empty one is left out.
fn pane(
    title: &str,
    limits: Vec<String>,
    chat: Vec<Field>,
    work: [Vec<Mark>; 3],
    memory: Vec<Field>,
    disk: Vec<Field>,
) -> Card {
    let sections = [lines(limits), section("Chat", chat)]
        .into_iter()
        .chain(work)
        .chain([section("Memory", memory), section("Disk", disk)]);
    let sections: Vec<_> = sections.filter(|marks| !marks.is_empty()).collect();
    let body = sections.join(&Mark::Text { spans: Vec::new() });
    Card(std::iter::once(Mark::heading(title)).chain(body).collect())
}

fn section(heading: &str, rows: Vec<Field>) -> Vec<Mark> {
    if rows.is_empty() {
        return Vec::new();
    }
    vec![Mark::heading(heading), Mark::Fields { rows }]
}

fn lines(said: impl IntoIterator<Item = String>) -> Vec<Mark> {
    let line = |text| Mark::Text {
        spans: vec![Span::plain(text)],
    };
    said.into_iter().map(line).collect()
}

fn field(label: impl Into<String>, value: impl Into<String>) -> Field {
    Field {
        label: label.into(),
        value: FieldVal::inline(vec![Span::plain(value)]),
    }
}

/// The usage limit that `view` waits out, and whether it is another's than `asker`'s. `refused`
/// is whether the asker's provider refuses it still.
fn limit(asker: AgentId, refused: bool, view: &View<'_>, now: Timestamp) -> Option<(bool, String)> {
    let who = view.who();
    let theirs = who.id != asker;
    // Another that is at work waits for no reset.
    if view.mail().is_dismissed() || theirs && view.active() {
        return None;
    }
    let (_, reset) = (view.schedules().iter())
        .find(|(_, schedule)| schedule.origin == ScheduleOrigin::ProviderReset)?;
    let resumes = format!("Resumes at {}.", time_of(instant(reset.next_unix_ms)?, now));
    let line = if theirs {
        format!("{}: Usage limit reached. {resumes}", who.name)
    } else if refused {
        format!("Usage limit reached. {resumes} /model switches provider.")
    } else {
        resumes
    };
    Some((theirs, line))
}

/// `known` is whether the model's window is, and `clears` whether `/clear` would be taken.
fn chat(reading: Reading, known: bool, clears: bool, summaries: Summaries) -> Vec<Field> {
    // Rounded as in the status line.
    let full =
        (reading.used.saturating_mul(100)).saturating_add(reading.window / 2) / reading.window;
    let estimate = (!known).then_some("estimate; the model's limit is unknown");
    let soon = reading.past_forced_threshold().then(|| {
        let first = if reading.tools { "summarized or " } else { "" };
        let clear = if clears {
            " /clear resets the chat, tasks, prompts and helpers."
        } else {
            ""
        };
        format!("Old messages are about to be {first}truncated.{clear}")
    });
    let said: Vec<_> = estimate.map(String::from).into_iter().chain(soon).collect();
    let fullness = field(format!("{full}% full"), said.join(". "));
    let smaller = match summaries.smaller {
        0 => String::new(),
        percent => format!("{percent}% smaller"),
    };
    let summarized = summarized(summaries).map(|sentence| field(smaller, sentence));
    std::iter::once(fullness).chain(summarized).collect()
}

fn summarized(of: Summaries) -> Option<String> {
    let said = |count: usize, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let replaced = said(
        of.replaced,
        "message has been replaced by a summary",
        "messages have been replaced by summaries",
    );
    let more = if replaced.is_some() { "more " } else { "" };
    let prepared = said(
        of.prepared,
        &format!("{more}summary has been prepared"),
        &format!("{more}summaries have been prepared"),
    );
    let truncated = said(
        of.truncated,
        "message has been truncated",
        "messages have been truncated",
    );
    let summaries: Vec<_> = replaced.into_iter().chain(prepared).collect();
    let summaries = (!summaries.is_empty()).then(|| summaries.join(", and "));
    let told: Vec<_> = summaries.into_iter().chain(truncated).collect();
    (!told.is_empty()).then(|| format!("{}.", told.join(". ")))
}

/// A scheduled prompt: when it is next, whether it is another agent's, and its row.
type Booked = (u64, bool, Field);

/// This agent's tasks, every agent's prompts, and how to cancel one. `others_run` is whether
/// another agent's shell may run something.
fn work(
    workers: &[WorkerRow],
    left: &[RetainedCgroupRow],
    mut booked: Vec<Booked>,
    others_run: bool,
) -> [Vec<Mark>; 3] {
    booked.sort_by_key(|&(next, ..)| next);
    let mut tasks: Vec<_> = (workers.iter())
        .filter(|worker| worker.state.live())
        .map(task)
        .collect();
    let others = booked.iter().any(|&(_, theirs, _)| theirs);
    // No agent can end what a command left running.
    let below = match (tasks.is_empty() && booked.is_empty(), left.is_empty()) {
        (false, _) if others => Some("To cancel one, ask its agent."),
        (false, _) => Some("To cancel, ask the agent."),
        (true, false) => None,
        (true, true) if others_run => {
            Some("No scheduled prompts, and no background tasks of this agent.")
        }
        (true, true) => Some("No background tasks or scheduled prompts."),
    };
    tasks.extend(left.iter().map(|row| {
        let command = one_spaced(&row.command);
        let said = format!("left running by `{command}` (ends with the session)");
        field("", said)
    }));
    let prompts = booked.into_iter().map(|(.., row)| row).collect();
    [
        section("Background tasks", tasks),
        section("Scheduled prompts", prompts),
        lines(below.map(String::from)),
    ]
}

fn task(worker: &WorkerRow) -> Field {
    let elapsed = Duration::try_from_secs_f64(worker.elapsed.get()).unwrap_or_default();
    let title = one_spaced(&worker.title);
    let stopping = if worker.state == WorkerState::Stopping {
        " (stopping)"
    } else {
        ""
    };
    let label = format!("for {}", about(elapsed));
    field(label, title + stopping)
}

/// The wakeups that `view` has booked; a dismissed agent's do not fire.
fn prompts(asker: AgentId, view: &View<'_>, now: Timestamp) -> Vec<Booked> {
    let who = view.who();
    let theirs = who.id != asker;
    let of = theirs.then_some(&*who.name);
    (view.schedules().iter())
        .filter(|_| !view.mail().is_dismissed())
        .filter(|(_, schedule)| schedule.origin == ScheduleOrigin::Agent)
        .map(|(title, schedule)| {
            let row = prompt(title, schedule, of, view.held(), now);
            (schedule.next_unix_ms, theirs, row)
        })
        .collect()
}

fn prompt(title: &str, schedule: &Schedule, of: Option<&str>, held: bool, now: Timestamp) -> Field {
    let next = instant(schedule.next_unix_ms).unwrap_or(now);
    let wait = crate::clock::until(next, now);
    let label = if held {
        "paused".to_owned()
    } else if wait.is_zero() {
        "now".to_owned()
    } else {
        format!("in {}", about(wait))
    };
    let when = match &schedule.cron {
        Some(cron) => (cron.in_words()).unwrap_or_else(|| format!("cron {}", schedule.trigger)),
        None => format!("{}, once", time_of(next, now)),
    };
    let of = of.map_or_else(String::new, |name| format!(", agent “{name}”"));
    let first = schedule.prompt.trim().lines().next().unwrap_or_default();
    let mut line: String = first.chars().take(PROMPT_CHARS).collect();
    if line.len() < first.len() {
        line.push('…');
    }
    field(label, format!("“{title}”, {when}{of}\n{line}"))
}

/// What the programs of the shell's process are. On this computer all agents share it, and so
/// what other agents run is counted.
fn programs(location: &ShellLocation, others_run: bool, others_evaluate: bool) -> &'static str {
    match location {
        ShellLocation::Here | ShellLocation::Chat if others_evaluate => {
            "background tasks and running commands of all agents"
        }
        ShellLocation::Here | ShellLocation::Chat if others_run => "background tasks of all agents",
        _ => "background tasks",
    }
}

/// `exarch` is the exarchate's own process and `shell` what the shell's process says of
/// itself, with the word for its `programs`.
fn memory(
    location: &ShellLocation,
    exarch: Option<u64>,
    shell: Footprint,
    programs: &str,
    window: Option<u64>,
) -> Vec<Field> {
    let elsewhere = match location {
        ShellLocation::Here | ShellLocation::Chat => None,
        ShellLocation::At(place) => Some((shell.own, format!("shell memory usage, on {place}"))),
        ShellLocation::Machine => Some((shell.own, "shell memory usage".to_owned())),
    };
    let rows = [
        Some((exarch, "exarch memory usage".to_owned())),
        elsewhere,
        Some((
            shell.programs.filter(|&bytes| bytes > 0),
            programs.to_owned(),
        )),
        Some((window, "user interface".to_owned())),
    ];
    (rows.into_iter().flatten())
        .filter_map(|(bytes, what)| Some(field(size(bytes?), what)))
        .collect()
}

/// Each is a size, and where it was taken: `scratch` where the shell is, `session` here.
fn disk(location: &ShellLocation, scratch: (u64, &str), session: (u64, &Path)) -> Vec<Field> {
    let row = |bytes, what: &str, advice: String| {
        let much = bytes >= MUCH;
        let value = if much {
            format!("{what}. {advice}")
        } else {
            what.into()
        };
        field(size(bytes), value)
    };
    let end = match location {
        ShellLocation::Here | ShellLocation::Chat => format!(
            "Deleted when exarch next starts after this session. \
             To delete them now, ask the agent.\n{}",
            shown_at_home(scratch.1)
        ),
        ShellLocation::At(_) | ShellLocation::Machine => "Deleted with the session.".into(),
    };
    let kept = format!(
        "Needed for --resume. Never deleted automatically.\n{}",
        shown_at_home(session.1)
    );
    let temporary = (scratch.0 > 0).then(|| row(scratch.0, "temporary files", end));
    let session = row(session.0, "size of session on disk", kept);
    temporary.into_iter().chain([session]).collect()
}

#[cfg(test)]
mod tests;
