use super::judge::{Nudge, Reading, Step, Told, cache_lost, judge};
use crate::provider::Selected;

mod disk;

fn reading(window: Option<u64>, used: u64) -> Reading {
    Reading {
        window: Reading::assumed_window(window),
        used,
        folded: None,
        lost: false,
        turn: 1,
        tools: true,
    }
}

fn step(reading: Reading) -> Step {
    judge(reading, Told::default()).0
}

fn first(brink: bool) -> Step {
    Step::Nudge(Nudge { brink, first: true })
}

#[test]
fn the_judgment_at_and_around_each_line() {
    for (window, mark, brink) in [
        (Some(64_000), 51_200, 47_616),
        (Some(200_000), 160_000, 183_616),
        (Some(1_000_000), 800_000, 950_000),
        (None, 102_400, 111_616),
    ] {
        let at = |used| reading(window, used);
        assert_eq!((at(0).mark(), at(0).brink()), (mark, brink), "{window:?}");
        let line = mark.min(brink);
        assert_eq!(step(at(line)), Step::Rest, "{window:?}");
        assert_eq!(step(at(line + 1)), first(brink < mark), "{window:?}");
        assert_eq!(step(at(brink + 1)), first(true), "{window:?}");

        let w = at(0).window;
        // A fold is enough under three tenths past the mark, and under half
        // past the brink.
        for (used, enough) in [(mark + 1, w / 10 * 3), (brink + 1, w / 2)] {
            let left = |folded| Reading {
                folded: Some(folded),
                ..at(used)
            };
            if used > brink || mark < brink {
                let enough = if used > brink { w / 2 } else { enough };
                assert_eq!(step(left(enough - 1)), Step::Fold, "{window:?} {used}");
                assert!(matches!(step(left(enough)), Step::Nudge(_)), "{window:?}");
            }
        }
    }
}

/// The excursion's memory: a reminder every five turns, two nudges at the
/// brink and then copied lines, all forgotten below the mark.
#[test]
fn what_was_nudged_is_remembered_until_the_context_falls_below_the_mark() {
    let at = |used, turn| Reading {
        turn,
        ..reading(Some(200_000), used)
    };
    let mut told = Told::default();
    let line = |brink| {
        Step::Nudge(Nudge {
            brink,
            first: false,
        })
    };
    for (used, turn, expected) in [
        (170_000, 10, first(false)),
        (170_000, 14, Step::Rest),
        (170_000, 15, line(false)),
        (190_000, 16, line(true)),
        (190_000, 17, line(true)),
        (190_000, 18, Step::Copy),
        (170_000, 30, line(false)),
        (190_000, 31, Step::Copy),
        (100_000, 32, Step::Rest),
        (190_000, 33, first(true)),
    ] {
        let (step, next) = judge(at(used, turn), told);
        assert_eq!(step, expected, "turn {turn}");
        told = next;
    }
}

#[test]
fn without_tools_nothing_is_said_and_a_lost_cache_folds_what_waits() {
    let chat = |used| Reading {
        tools: false,
        ..reading(Some(200_000), used)
    };
    assert_eq!(step(chat(170_000)), Step::Rest);
    assert_eq!(step(chat(190_000)), Step::Copy);
    let lost = |folded| Reading {
        lost: true,
        folded,
        ..reading(Some(200_000), 100)
    };
    assert_eq!(step(lost(Some(50))), Step::Fold);
    assert_eq!(step(lost(None)), Step::Rest);
}

#[test]
fn the_cache_is_lost_with_the_account_model_route_or_effort() {
    let last = Selected::for_test("a");
    assert!(!cache_lost(None, &last));
    assert!(!cache_lost(Some(&last), &last));
    let mut other = last.clone();
    other.account.push('x');
    assert!(cache_lost(Some(&last), &other));
    assert!(cache_lost(Some(&last), &Selected::for_test("b")));
}
