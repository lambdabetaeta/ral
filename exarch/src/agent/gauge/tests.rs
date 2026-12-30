use super::judge::{
    ContextAction, Nudge, NudgeHistory, Reading, asks_in, judge, outlived, same_cache,
};
use crate::provider::ModelSelection;
use std::time::Duration;

mod disk;

fn reading(window: Option<u64>, used: u64) -> Reading {
    Reading {
        window: Reading::assumed_window(window),
        used,
        bytes: 0,
        folded: None,
        turn: 1,
        tools: true,
    }
}

fn step(reading: Reading) -> ContextAction {
    judge(reading, false, NudgeHistory::default()).0
}

fn first(forced: bool) -> ContextAction {
    ContextAction::Nudge(Nudge {
        forced,
        first: true,
    })
}

#[test]
fn the_judgment_at_and_around_each_line() {
    for (window, mark, forced_at) in [
        (Some(8_000), 6_400, 6_400),
        (Some(16_384), 13_104, 13_104),
        (Some(32_000), 25_600, 25_600),
        (Some(64_000), 51_200, 51_200),
        (Some(200_000), 160_000, 183_616),
        (Some(1_000_000), 800_000, 950_000),
        (None, 102_400, 111_616),
    ] {
        let at = |used| reading(window, used);
        assert_eq!(
            (at(0).mark(), at(0).forced_at()),
            (mark, forced_at),
            "{window:?}"
        );
        assert_eq!(step(at(mark)), ContextAction::Rest, "{window:?}");
        assert_eq!(step(at(mark + 1)), first(forced_at == mark), "{window:?}");
        assert_eq!(step(at(forced_at + 1)), first(true), "{window:?}");

        let w = at(0).window;
        // A fold is enough under three tenths past the mark, and under half
        // past `forced_at`.
        let past_mark = if forced_at == mark { w / 2 } else { w / 10 * 3 };
        for (used, enough) in [(mark + 1, past_mark), (forced_at + 1, w / 2)] {
            let left = |folded| Reading {
                folded: Some(folded),
                ..at(used)
            };
            assert_eq!(
                step(left(enough - 1)),
                ContextAction::Fold,
                "{window:?} {used}"
            );
            assert!(
                matches!(step(left(enough)), ContextAction::Nudge(_)),
                "{window:?}"
            );
        }
    }
}

/// Remind every five turns, nudge twice past `forced_at`, then copy.
/// Reset below the mark.
#[test]
fn what_was_nudged_is_remembered_until_the_context_falls_below_the_mark() {
    let at = |used, turn| Reading {
        turn,
        ..reading(Some(200_000), used)
    };
    let mut history = NudgeHistory::default();
    let line = |forced| {
        ContextAction::Nudge(Nudge {
            forced,
            first: false,
        })
    };
    for (used, turn, expected) in [
        (170_000, 10, first(false)),
        (170_000, 14, ContextAction::Rest),
        (170_000, 15, line(false)),
        (190_000, 16, line(true)),
        (190_000, 17, line(true)),
        (190_000, 18, ContextAction::Copy),
        (170_000, 30, line(false)),
        (190_000, 31, ContextAction::Copy),
        (100_000, 32, ContextAction::Rest),
        (190_000, 33, first(true)),
    ] {
        let (step, next) = judge(at(used, turn), false, history);
        assert_eq!(step, expected, "turn {turn}");
        history = next;
    }
}

#[test]
fn without_tools_nothing_is_said_and_a_lost_cache_folds_what_waits() {
    let chat = |used| Reading {
        tools: false,
        ..reading(Some(200_000), used)
    };
    assert_eq!(step(chat(170_000)), ContextAction::Rest);
    assert_eq!(step(chat(190_000)), ContextAction::Copy);
    let small = Reading {
        tools: false,
        ..reading(Some(16_384), 9_000)
    };
    assert_eq!(step(small), ContextAction::Rest);
    for (lost, folded, expected) in [
        (true, Some(50), ContextAction::Fold),
        (true, None, ContextAction::Rest),
        (false, Some(50), ContextAction::Rest),
    ] {
        let reading = Reading {
            folded,
            ..reading(Some(200_000), 100)
        };
        assert_eq!(judge(reading, lost, NudgeHistory::default()).0, expected);
    }
}

#[test]
fn a_cache_is_lost_with_the_selection_or_by_its_age() {
    let last = ModelSelection::for_test("a");
    assert!(same_cache(&last, &last));
    let mut other = last.clone();
    other.account.push('x');
    assert!(!same_cache(&last, &other));
    assert!(!same_cache(&last, &ModelSelection::for_test("b")));

    let life = Duration::from_mins(5);
    for (now, gone) in [
        (999, true),
        (1_000, false),
        (301_000, false),
        (301_001, true),
    ] {
        assert_eq!(outlived(1_000, now, life), gone, "{now}");
    }
}

/// By minutes: the cache's age as the rest begins, how long it has lasted, and
/// the wait that remains.
#[test]
fn an_agent_is_asked_while_what_its_cache_had_left_still_lasts() {
    let hour = Duration::from_hours(1);
    for (age, rested, wait) in [
        (0, 0, Some(25 * 60)),
        (0, 20, Some(5 * 60)),
        (26, 0, Some(14 * 60 + 10)),
        (26, 5, Some(9 * 60 + 10)),
        (40, 0, Some(8 * 60 + 20)),
        (0, 30, Some(0)),
        (60, 0, None),
        (61, 0, None),
    ] {
        let (read, since) = (1_000, 1_000 + age * 60_000);
        let wait = wait.map(Duration::from_secs);
        let asks = asks_in(read, since, since + rested * 60_000, hour);
        assert_eq!(asks, wait, "{age}, {rested}");
    }
    assert_eq!(
        asks_in(1_000, 999, 999, hour),
        None,
        "a clock that went back"
    );
    assert_eq!(asks_in(999, 1_000, 999, hour), None, "and in the rest");
}
