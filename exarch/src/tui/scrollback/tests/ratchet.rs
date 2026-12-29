//! Text that has moved up the screen does not come down again by itself.

use super::*;
use crate::tui::scrollback::RowPos;
use ral_core::fact::{AuditIo, Command, CommandOrigin, Observed};

/// A call that runs so many commands of its own, and returns.
fn ran(sb: &mut Scrollback, log: &mut Stream, intent: &str, commands: usize) {
    use ral_core::data::datum::Datum as _;
    let call = log.call(sb, intent, "…");
    for i in 0..commands {
        let io = AuditIo::default();
        let args = [format!("{intent} {i}")];
        let seen = Command::new("run", args, 0, CommandOrigin::External, io, None);
        let site = ral_core::test_helper::site();
        let value = ral_core::shell::runtime::Observation::instant(
            site,
            "/work".into(),
            None,
            Observed::Command(seen),
        )
        .encode();
        let deferred = false;
        let _ = log.land(sb, ViewEvent::Observation { value, deferred }.into());
    }
    let (call, verdict) = (BlockId::new(call), Verdict::of("a line\n", false));
    let _ = log.land(sb, ViewEvent::Verdict { call, verdict }.into());
}

/// Every row with text on the screen, by where it stands in the transcript.
fn screen(
    sb: &mut Scrollback,
    width: u16,
    height: usize,
    open: (&str, &str),
) -> Vec<(RowPos, usize, String)> {
    let window = sb.render_window(width, height, open);
    let rows = window.places.into_iter().zip(&window.lines).enumerate();
    rows.map(|(y, (at, row))| (at, y, row.plain()))
        .filter(|(.., text)| !text.trim().is_empty())
        .collect()
}

/// Whether no row that is still there stands lower than it did.
fn holds(before: &[(RowPos, usize, String)], after: &[(RowPos, usize, String)]) -> bool {
    before.iter().all(|(at, y, text)| {
        let still = after.iter().find(|(p, _, t)| (p, t) == (at, text));
        still.is_none_or(|(_, now, _)| now <= y)
    })
}

fn y_of(screen: &[(RowPos, usize, String)], what: &str) -> usize {
    let found = screen.iter().find(|(.., text)| text.contains(what));
    found.unwrap_or_else(|| panic!("{what} in {screen:?}")).1
}

#[test]
fn a_call_with_less_to_show_leaves_its_row_blank() {
    let (mut sb, mut log) = (scrollback(), Stream::new());
    fill(&mut sb, &mut log, 30);
    ran(&mut sb, &mut log, "look", 1);
    let before = screen(&mut sb, READ_W, 9, ("", ""));
    assert_eq!(y_of(&before, "$ run"), 8);
    ran(&mut sb, &mut log, "think", 0);
    let after = screen(&mut sb, READ_W, 9, ("", ""));
    assert_eq!(y_of(&after, "marker 29"), y_of(&before, "marker 29"));
    assert_eq!(after.last().unwrap().1, 7, "{after:?}");
}

/// Calls of many shapes, and then the agent's words, in windows of many shapes.
#[test]
fn a_run_of_calls_never_moves_the_text_above_it_down() {
    for (width, height) in [(READ_W, 20), (READ_W, 9), (30, 12), (30, 5)] {
        let (mut sb, mut log) = (scrollback(), Stream::new());
        fill(&mut sb, &mut log, 30);
        let mut before = screen(&mut sb, width, height, ("", ""));
        for (i, n) in [2, 0, 1, 7, 3, 0, 0, 1].into_iter().enumerate() {
            let intent = format!("a few {i}{}", " words of intent".repeat(i % 3));
            ran(&mut sb, &mut log, &intent, n);
            let after = screen(&mut sb, width, height, ("", ""));
            assert!(holds(&before, &after), "{before:#?}\n{after:#?}");
            assert!(
                after.iter().any(|(.., text)| text.contains("a few")),
                "{after:#?}"
            );
            before = after;
        }
        for said in ["So", "So it", "So it is.\n\nAnd more."] {
            let after = screen(&mut sb, width, height, (said, ""));
            assert!(holds(&before, &after), "{before:#?}\n{after:#?}");
            before = after;
        }
        log.say(&mut sb, "So it is.\n\nAnd more.");
        assert!(holds(&before, &screen(&mut sb, width, height, ("", ""))));
    }
}

/// What is said next uses the gap up before anything moves.
#[test]
fn the_gap_is_filled_before_the_text_moves() {
    let (mut sb, mut log) = (scrollback(), Stream::new());
    fill(&mut sb, &mut log, 30);
    ran(&mut sb, &mut log, "look", 3);
    let before = screen(&mut sb, READ_W, 12, ("", ""));
    ran(&mut sb, &mut log, "think", 0);
    let _ = screen(&mut sb, READ_W, 12, ("", ""));
    log.say(&mut sb, "one\n\ntwo\n");
    let after = screen(&mut sb, READ_W, 12, ("", ""));
    assert_eq!(y_of(&after, "marker 29"), y_of(&before, "marker 29") - 1);
    assert_eq!(y_of(&after, "two"), 11);
}

/// The prompt box closes, or an unfinished answer is dropped.
#[test]
fn a_taller_screen_and_a_dropped_answer_leave_the_text_in_place() {
    let (mut sb, mut log) = (scrollback(), Stream::new());
    fill(&mut sb, &mut log, 30);
    let low = screen(&mut sb, READ_W, 8, ("", ""));
    assert_eq!(screen(&mut sb, READ_W, 12, ("", "")), low);
    let saying = screen(&mut sb, READ_W, 12, ("one\n\ntwo\n\nthree\n\nfour", ""));
    let dropped = screen(&mut sb, READ_W, 12, ("", ""));
    assert!(y_of(&saying, "marker 29") < y_of(&low, "marker 29"));
    assert_eq!(y_of(&dropped, "marker 29"), y_of(&saying, "marker 29"));
}

#[test]
fn a_run_shorter_than_the_screen_it_filled_is_shown_from_its_head() {
    let (mut sb, mut log) = (scrollback(), Stream::new());
    fill(&mut sb, &mut log, 30);
    ran(&mut sb, &mut log, "look", 40);
    let _ = screen(&mut sb, READ_W, 10, ("", ""));
    ran(&mut sb, &mut log, "think", 35);
    let _ = screen(&mut sb, READ_W, 40, ("", ""));
    ran(&mut sb, &mut log, "rest", 2);
    let after = screen(&mut sb, READ_W, 40, ("", ""));
    assert_eq!((y_of(&after, "rest"), after.len()), (0, 3), "{after:?}");
}

/// A screen that opened on the blank under a prompt does not stay blank when all
/// the rest of it is dropped.
#[test]
fn a_dropped_answer_that_filled_the_screen_leaves_no_blank_one() {
    let mut sb = scrollback();
    let _ = Stream::new().land(&mut sb, prompt("go").into());
    assert_eq!(
        y_of(&screen(&mut sb, READ_W, 4, ("one\n\ntwo", "")), "one"),
        1
    );
    let dropped = screen(&mut sb, READ_W, 4, ("", ""));
    assert!(y_of(&dropped, "go") < 4, "{dropped:?}");
}

/// A reader a little above the end is not moved by what shrinks below him, and
/// his own scrolling moves the text by just as much as he asks.
#[test]
fn a_reader_near_the_end_is_moved_by_his_own_hand_alone() {
    let (mut sb, mut log) = (scrollback(), Stream::new());
    fill(&mut sb, &mut log, 30);
    ran(&mut sb, &mut log, "look", 6);
    let _ = screen(&mut sb, READ_W, 12, ("", ""));
    sb.scroll_up(2);
    let before = screen(&mut sb, READ_W, 12, ("", ""));
    ran(&mut sb, &mut log, "think", 0);
    let at = |sb: &mut Scrollback| y_of(&screen(sb, READ_W, 12, ("", "")), "marker 29");
    let y = y_of(&before, "marker 29");
    assert_eq!(at(&mut sb), y);
    sb.scroll_down(3);
    assert_eq!(at(&mut sb), y);
    sb.scroll_up(1);
    assert_eq!(at(&mut sb), y + 1);
    sb.scroll_down(1);
    sb.scroll_up(2);
    assert_eq!(at(&mut sb), y + 2);
}

/// A resize, `/thinking`, a rewind and a clear lay the screen anew, to the end.
#[test]
fn a_screen_laid_anew_has_no_gap() {
    let anew: [fn(&mut Scrollback, &mut Stream); 2] = [
        |sb, _| sb.set_thinking_level(Detail::Summary),
        |sb, log| {
            let _ = log.land(sb, Transcript::Rewound { anchor: 99 }.into());
        },
    ];
    for (width, act) in [(READ_W, anew[0]), (READ_W, anew[1]), (60, |_, _| ())] {
        let (mut sb, mut log) = (scrollback(), Stream::new());
        fill(&mut sb, &mut log, 30);
        ran(&mut sb, &mut log, "look", 5);
        let _ = screen(&mut sb, READ_W, 12, ("", ""));
        ran(&mut sb, &mut log, "think", 0);
        assert!(screen(&mut sb, READ_W, 12, ("", "")).last().unwrap().1 < 11);
        act(&mut sb, &mut log);
        assert_eq!(screen(&mut sb, width, 12, ("", "")).last().unwrap().1, 11);
    }
}
