use super::*;
use crate::record::AgentId;

fn fresh_log() -> AgentLog {
    AgentLog::for_test(AgentId::new(0), "test").expect("session log")
}

const COMPLETE: Result<&Outcome, &ProviderError> = Ok(&Outcome::Complete);
const EMPTY: Result<&Outcome, &ProviderError> = Ok(&Outcome::Empty);

fn facts(must_reply: bool, pinned: Option<&str>) -> Facts {
    Facts {
        must_reply,
        pinned: pinned.map(Into::into),
        quiet: true,
    }
}

/// Every word of the rows, and of those the notices alone.
fn said(rows: &NonEmpty<LocalTranscript>) -> (String, String) {
    let mut all = String::new();
    let mut system = String::new();
    for row in rows {
        match row {
            LocalTranscript::Notice { text } => {
                all.push_str(text);
                system.push_str(text);
            }
            LocalTranscript::Steering {
                text,
                voice: Voice::Relay,
                preface: None,
            } => all.push_str(text),
            other => panic!("not a nudge's row: {other:?}"),
        }
    }
    (all, system)
}

fn timed_out() -> ProviderError {
    ProviderError::Transient {
        cause: crate::failure::ServiceFailure::new("timed out"),
        attempts: 3,
    }
}

/// Another try at the same request, a cancellation, a trunk with nothing to
/// steer and a live helper each leave the model alone, spend nothing and
/// tell no pin.
#[test]
fn what_a_nudge_cannot_mend_is_left_alone() {
    let log = fresh_log();
    let transient = timed_out();
    let due = facts(true, Some("unfinished"));
    let busy = Facts {
        quiet: false,
        ..facts(true, Some("unfinished"))
    };
    let stopped = Outcome::Stopped {
        reason: genai::chat::StopReason::Other("early".into()),
    };
    for (steers, outcome, facts) in [
        (true, Err(&transient), &due),
        (true, Ok(&Outcome::Cancelled), &due),
        (false, EMPTY, &due),
        (true, EMPTY, &busy),
        (true, Ok(&stopped), &busy),
        (true, COMPLETE, &busy),
    ] {
        let mut nudges = Nudges::new(steers);
        let nudged = nudges.react(outcome, facts, &log);
        assert!(nudged.is_none() && nudges.used == 0, "{outcome:?}");
        if steers {
            let (nudge, _) = said(&nudges.react(COMPLETE, &due, &log).unwrap());
            assert!(
                nudge.contains("There is pinned state: unfinished"),
                "{nudge}"
            );
        }
    }
}

/// A stall is not an output cap: the model is told the connection failed.
#[test]
fn a_stalled_truncation_gets_its_own_message_and_cause() {
    let mut nudges = Nudges::new(true);
    let stall = timed_out();
    let error = ProviderError::Truncated {
        cause: Box::new(CutShort::Stalled(stall)),
    };
    let nudge = nudges.react(Err(&error), &facts(false, None), &fresh_log());
    assert_eq!(said(&nudge.unwrap()).1, STALLED_MESSAGE);
    assert_eq!(nudges.used, 1);
}

/// Past the budget a finish without a reply is accepted, and the attend loop
/// calls it failed. A pin due then is told once the budget is restored.
#[test]
fn no_reply_finish_re_nudges_up_to_budget_then_fails() {
    let mut nudges = Nudges::new(true);
    let log = fresh_log();
    for _ in 0..BUDGET {
        let nudge = nudges.react(COMPLETE, &facts(true, None), &log);
        assert!(nudge.is_some_and(|rows| said(&rows).1.contains("`reply`")));
    }
    let due = facts(true, Some("tasks 3/8"));
    assert!(nudges.react(COMPLETE, &due, &log).is_none());
    assert!(nudges.react(EMPTY, &due, &log).is_none());
    nudges.reset();
    let (nudge, system) = said(&nudges.react(COMPLETE, &due, &log).unwrap());
    assert!(
        system.contains("`reply`") && nudge.contains("There is pinned state: tasks 3/8"),
        "{nudge}"
    );
    assert!(!system.contains("tasks 3/8"), "{system}");
    assert_eq!(nudges.used, 1);
}

/// The livelock regression: a digest is told once while it stands, again when
/// it changes or comes back, and again after a rebirth; telling is free.
#[test]
fn pin_reminder_fires_once_per_register_change() {
    let mut nudges = Nudges::new(true);
    let log = fresh_log();
    let told = |nudges: &mut Nudges, pinned| {
        let nudge = nudges.react(COMPLETE, &facts(false, pinned), &log);
        assert_eq!(nudges.used, 0);
        nudge.is_some_and(|rows| said(&rows).0.contains(pinned.unwrap()))
    };
    for (pinned, tells) in [
        (Some("tasks 3/8"), true),
        (Some("tasks 3/8"), false),
        (Some("tasks 4/8"), true),
        (None, false),
        (Some("tasks 4/8"), true),
    ] {
        assert_eq!(told(&mut nudges, pinned), tells, "{pinned:?}");
        nudges.reset();
    }
    assert!(
        !told(&mut nudges, Some("tasks 4/8")),
        "a reset re-arms nothing"
    );
    let mut nudges = nudges.reborn();
    assert!(told(&mut nudges, Some("tasks 4/8")));
}

/// The budget is the repairs' alone.
#[test]
fn a_reminder_spends_no_budget_and_reaches_only_a_steered_trunk() {
    let log = fresh_log();
    let reminder = Reminder::Ration {
        service: "openrouter".into(),
        label: "5 hours".into(),
        pct: 91,
        windowed: true,
        resumes: true,
    };
    for steers in [true, false] {
        let nudges = Nudges::new(steers);
        assert_eq!(nudges.remind(&reminder, &log).is_some(), steers);
        assert_eq!(nudges.used, 0);
    }
}
