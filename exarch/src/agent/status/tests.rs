use super::*;
use crate::agent::testkit::*;
use crate::schedule::{Cron, Trigger};
use ral_core::data::Finite;
use ral_core::fact::Owner;
use ral_core::process::SessionScope;
use ral_core::test_access::cancel_worker_for_cleanup;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

fn reading(used: u64, tools: bool) -> Reading {
    Reading {
        window: 200_000,
        used,
        bytes: 0,
        after_fold: used,
        tools,
    }
}

fn booked(next: Timestamp, cron: Option<&str>, line: &str) -> Schedule {
    Schedule {
        prompt: line.into(),
        trigger: cron.unwrap_or_default().into(),
        cron: cron.map(|text| Cron::parse(text).expect("a cron")),
        next_unix_ms: crate::schedule::unix_ms(next),
        fires: 0,
        origin: ScheduleOrigin::Agent,
    }
}

/// The cases in which a sentence of the pane could be false.
#[test]
fn no_sentence_says_what_is_not_so() {
    let summaries = Summaries {
        replaced: 1,
        truncated: 2,
        prepared: 1,
        smaller: 0,
    };
    let past = |clears| {
        let rows = chat(reading(192_000, false), false, clears, Summaries::default());
        rows[0].value.plain()
    };
    let left = RetainedCgroupRow {
        command: "npm start".into(),
        tasks: 1,
        unkilled: false,
    };
    let below = |left: &[_], others_run| {
        let [tasks, _, below] = work(&[], left, Vec::new(), others_run);
        crate::card::summary_line(&Card([tasks, below].concat()))
    };
    let programs = |location, busy| {
        let shell = Footprint {
            own: None,
            programs: Some(1),
        };
        memory(&location, None, shell, busy, None)[0].value.plain()
    };
    let estimate =
        "estimate; the model's limit is unknown. Old messages are about to be truncated.";
    for (said, holds) in [
        (past(false), estimate.to_owned()),
        (
            past(true),
            format!("{estimate} /clear resets the chat, tasks, prompts and helpers."),
        ),
        (
            summarized(summaries).unwrap_or_default(),
            "1 message has been replaced by a summary, and 1 more summary has been prepared. \
             2 messages have been truncated."
                .into(),
        ),
        (
            below(&[], true),
            "No scheduled prompts, and no background tasks of this agent.".into(),
        ),
        (
            programs(ShellLocation::Here, true),
            "background tasks and running commands".into(),
        ),
        (
            programs(ShellLocation::At("box".into()), true),
            "background tasks".into(),
        ),
    ] {
        assert_eq!(said, holds);
    }
    let remnant = below(&[left], false);
    assert!(remnant.contains("npm start") && !remnant.contains("To cancel"));
    // Either day field is enough in the first, so it fires daily.
    for other in ["0 9 1-31 * 1-5", "0 9 */2 * *", "0 9 * 6 *", "*/20 * * * *"] {
        let cron = Cron::parse(other).expect("a cron");
        assert_eq!(cron.in_words(), None, "{other}");
    }
}

/// A live agent's tasks by title, its own reset apart from the prompts, another agent's prompt
/// by its name, and nothing taken from the queue.
#[test]
fn the_card_surveys_a_live_agent_and_takes_nothing() {
    let mut session = dressed_trunk(|runtime| {
        runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
    });
    let spawns = "spawn \"blocker\" { test-clear-block-forever }\n\
                  let h = spawn \"done\" { return 7 }\nawait $h";
    let ran = session.ral(&SessionScope::default().child(), spawns, 30);
    assert!(!ran.failed, "{}", ran.text);
    let helper = helper_of(&session.fleet, &session.mailbox, "todos");
    let (own, theirs) = (&session.mailbox, &helper.mailbox);
    let (agent, reset) = (ScheduleOrigin::Agent, ScheduleOrigin::ProviderReset);
    for (to, hours, line, title, origin) in [
        (own, 2, "look", "build", agent),
        (theirs, 1, "go on\nat once", "later", agent),
        (own, 3, "carry on", "provider-reset", reset),
    ] {
        let after = Trigger::After(Duration::from_secs(hours * 3600));
        book(to, &after, line.into(), title, origin).unwrap();
    }
    session.address().say("hold").unwrap();
    let queued = session.address().queued_posts();

    let card = card(
        &session.body,
        &session.state,
        &session.fleet,
        session.mailbox.address(),
        None,
        &SessionScope::default(),
    );
    let told = crate::tui::drawn(&card.expect("an identity engine answers"), 120).join("\n");
    let at = |words| {
        told.find(words)
            .unwrap_or_else(|| panic!("{words}: {told}"))
    };
    // The provider refuses nothing now.
    assert!(at("Resumes at") < at("Chat") && !told.contains("limit reached"));
    assert!(at("blocker") < at("Scheduled prompts"));
    assert!(at("“later”") < at("“build”"), "by next time: {told}");
    assert!(told.contains(", agent “todos”") && told.contains("ask its agent."));
    assert!(!told.contains("done") && !told.contains("at once") && !told.contains("carry on"));
    assert_eq!(session.address().queued_posts(), queued);
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

#[test]
fn a_busy_card_is_drawn_as_designed() {
    let on = |day, hour, minute| {
        let reading = jiff::civil::date(2027, 1, day).at(hour, minute, 0, 0);
        let zone = jiff::tz::TimeZone::system();
        reading.to_zoned(zone).expect("a local time").timestamp()
    };
    let now = on(4, 18, 55);
    let workers = [
        ("dev server on port 5173", 10_800.0),
        ("release build", 2_460.0),
    ]
    .map(|(title, elapsed)| WorkerRow {
        id: 0,
        title: title.into(),
        owner: Owner::Session,
        state: WorkerState::Running,
        started: 0,
        elapsed: Finite::new(elapsed).expect("finite"),
        settled: None,
    });
    let build = "See whether the release build passed, and say so.";
    let ci = "Read last night's CI run and fix what broke.";
    let prompts = [
        ("ci", on(5, 9, 0), Some("0 9 * * 1-5"), ci, None),
        ("build", on(4, 20, 54), None, build, None),
        (
            "nightly",
            on(5, 2, 0),
            None,
            "Go through the open items again.",
            Some("todos"),
        ),
    ]
    .map(|(title, next, cron, line, of)| {
        let schedule = booked(next, cron, line);
        let row = prompt(title, &schedule, of, false, now);
        (schedule.next_unix_ms, of.is_some(), row)
    });
    let summaries = Summaries {
        replaced: 210,
        truncated: 0,
        prepared: 34,
        smaller: 62,
    };
    let shell = Footprint {
        own: None,
        programs: Some(21 * GIB / 10),
    };
    let (own, window) = (Some(41 * MIB), Some(22 * MIB));
    let session = (49 * MIB, "/s".as_ref());
    let card = pane(
        &title(None, now),
        Vec::new(),
        chat(reading(82_000, true), true, true, summaries),
        work(&workers, &[], prompts.into(), true),
        memory(&ShellLocation::Here, own, shell, false, window),
        disk(&ShellLocation::Here, (640 * MIB, "/t"), session),
    );
    let drawn = |width| {
        let rows = crate::tui::drawn(&card, width);
        let rows: Vec<_> = rows.iter().map(|row| row.trim()).collect();
        rows.join("\n").trim().to_owned()
    };
    assert_eq!(drawn(80), WIDE.trim());
    // Narrower, a sentence hangs in its own column.
    let narrow = drawn(46);
    assert!(
        narrow.contains("│              replaced by summaries"),
        "{narrow}"
    );
    assert!(
        narrow.lines().all(|row| row.chars().count() <= 44),
        "{narrow}"
    );
}

const WIDE: &str = "
╭─ exarch status, Mon 18:55 ─────────────────────────────────────────────╮
│ Chat                                                                   │
│ 41% full                                                               │
│ 62% smaller  210 messages have been replaced by summaries, and 34 more │
│              summaries have been prepared.                             │
│                                                                        │
│ Background tasks                                                       │
│ for 3 h      dev server on port 5173                                   │
│ for 41 min   release build                                             │
│                                                                        │
│ Scheduled prompts                                                      │
│ in 2 h       “build”, 20:54, once                                      │
│              See whether the release build passed, and say so.         │
│ in 7 h       “nightly”, Tue 02:00, once, agent “todos”                 │
│              Go through the open items again.                          │
│ in 14 h      “ci”, weekdays 09:00                                      │
│              Read last night's CI run and fix what broke.              │
│                                                                        │
│ To cancel one, ask its agent.                                          │
│                                                                        │
│ Memory                                                                 │
│ 41 MB        exarch memory usage                                       │
│ 2.1 GB       background tasks                                          │
│ 22 MB        user interface                                            │
│                                                                        │
│ Disk                                                                   │
│ 640 MB       temporary files                                           │
│ 49 MB        size of session on disk                                   │
╰────────────────────────────────────────────────────────────────────────╯
";
