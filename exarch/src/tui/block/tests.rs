use super::super::scrollback::{RowPos, Scrollback};
use super::super::text;
use super::*;
use crate::card::Mark;
use crate::record::{
    AgentId, Blocks, Commit, EnquiryAction, Locus, NonEmpty, Record, Recorded, Seq, Transcript,
    ViewEvent, Voice,
};

/// The first block a fold makes of `record`.
fn block_of(record: Record) -> Blocks<BlockState> {
    let mut fold = Blocks::default();
    let at = Locus::placeholder(Seq::new(1, 0));
    let _ = fold.step(&Recorded::new(AgentId::new(0), at, 0, record));
    if let Some((kind, state)) = fold.slot_mut(0) {
        *state = BlockState::new(kind, Detail::Full);
    }
    fold
}

fn session(records: Vec<Record>) -> Scrollback {
    let mut records = records.into_iter();
    let batch = NonEmpty {
        first: records.next().expect("a record"),
        rest: records.collect(),
    };
    let mut sb = Scrollback::new(AgentSlot(0), Detail::Full, None);
    let _ = sb.commit(&Commit::placeholder(AgentId::new(0), 1, batch));
    sb
}

/// The screen at 80 columns, margin and all.
fn screen(sb: &mut Scrollback) -> String {
    sb.render_window(80, 1000, ("", ""))
        .lines
        .into_iter()
        .map(|row| text::text(&row.into_line()).trim_end().to_owned() + "\n")
        .collect()
}

/// Tabs, controls, long lines without a break and a list's wider markers alike.
#[test]
fn every_row_fits_the_pane_and_shows_all_it_holds() {
    let long = "x".repeat(200);
    let item = |n: u32| format!("{n}. {}", "y".repeat(34));
    let list = Vec::from_iter((1..=12).map(item)).join(
        "
",
    );
    let failed = ViewEvent::Change {
        change: Change {
            path: format!("/{long}"),
            outcome: ral_core::shell::runtime::WriteOutcome::Failed,
            diff: None,
        },
        deferred: false,
    };
    let mut sb = session(vec![
        answer(&format!(
            "```go\n\tif a\tb {{\n\u{1b}[2J{long}\n```\n\n{list}"
        )),
        failed.into(),
    ]);
    let rows = sb.render_window(40, 1000, ("", "")).lines;
    assert!(rows.iter().all(|row| row.width() <= 40));
    let shown: Vec<String> = rows.iter().map(Row::plain).collect();
    let whole = shown.concat().replace(' ', "");
    for held in [&format!("\\u{{1B}}[2J{long}"), &format!("/{long}failed")] {
        assert!(whole.contains(held), "{shown:#?}");
    }
    assert!(shown.contains(&"      if a    b {".into()), "{shown:#?}");
    assert_eq!(whole.matches('y').count(), 12 * 34, "{shown:#?}");
}

fn act(verb: EnquiryAction, subject: &str, outcome: Result<&str, &str>) -> Record {
    ViewEvent::HarnessCall {
        verb,
        subject: Some(subject.into()),
        outcome: outcome.map(Into::into).map_err(Into::into),
    }
    .into()
}

fn answer(text: &str) -> Record {
    crate::agent::testkit::answer_row(text).into()
}

fn card(text: &str) -> Record {
    let spans = vec![crate::card::Span::plain(text)];
    ViewEvent::Card {
        card: Card(vec![Mark::Text { spans }]),
    }
    .into()
}

/// Each record of the shared table by itself, then a run that shows how blocks join.
#[test]
fn what_the_terminal_prints() {
    let call: Record = ViewEvent::ToolCall {
        tool: "ral".into(),
        cmd: "exarch-look 'seen.png'".into(),
        summary: Some("Look".into()),
    }
    .into();
    let long = "audit every unwrap in exarch/src and report the ones that can actually fire, \
                with file and line";
    let joined = vec![
        call.clone(),
        act(EnquiryAction::Spawn, "hunter", Ok(long)),
        act(EnquiryAction::Post, "17", Ok("leave the tests\nout of it")),
        card("three tests fail"),
        call,
        card("three tests fail"),
        answer("All done."),
        act(EnquiryAction::Dismiss, "hunter", Ok("")),
        card("two\nlines"),
        act(EnquiryAction::Pin, "plan", Ok("")),
    ];
    let told: String = crate::record::event_table()
        .into_iter()
        .map(|record| vec![record])
        .chain([joined])
        .map(|records| screen(&mut session(records)))
        .collect();
    assert_eq!(told, include_str!("events.txt"));
}

/// An act's text is one row until its dial is opened, and whole in the export;
/// a failure has no dial.
#[test]
fn an_acts_text_opens_on_its_dial() {
    let long = "a word ".repeat(30);
    let dial = |outcome| {
        let mut sb = session(vec![act(EnquiryAction::Spawn, "hunter", outcome)]);
        let shut = screen(&mut sb);
        let hit = sb.block_at(RowPos { block: 0, row: 1 }).expect("the head");
        let dialled = sb.block_dialable(hit) && sb.cycle_block(hit);
        (dialled, shut, screen(&mut sb))
    };
    let (dialled, shut, open) = dial(Ok(&long));
    assert!(dialled && shut.trim_end().ends_with('…'), "{shut}");
    assert_eq!((shut.lines().count(), open.lines().count()), (3, 5));
    assert!(!dial(Err(&long)).0);

    let fold = block_of(act(EnquiryAction::Spawn, "hunter", Ok(&long)));
    let (kind, state) = (fold.blocks()[0].kind(), fold.blocks()[0].slot());
    let rows = state.log_rows(kind, AgentSlot(0)).rows;
    assert!(
        rows.iter().all(|row| !row.plain().contains('…')),
        "{rows:?}"
    );
}

/// An event after the answer leaves it to `/copy`, and a wakeup's turn is one to
/// rewind to.
#[test]
fn what_an_event_leaves_standing() {
    let wakeup = Transcript::UserPrompt {
        turn: 4,
        text: crate::record::wakeup_text("check-ci", "after 90m", "look at CI again"),
        voice: Voice::Wakeup,
    };
    let sb = session(vec![
        wakeup.into(),
        answer("All done.\n"),
        act(EnquiryAction::Dismiss, "hunter", Ok("")),
    ]);
    assert_eq!(sb.latest_reply_md(), "All done.");
    assert_eq!(sb.prompts().first().map(|(turn, _)| *turn), Some(4));
}

/// No hole in the band of a waiting prompt, and a mark where more of it waits.
#[test]
fn a_waiting_prompt_is_one_band_and_says_that_there_is_more() {
    let rows = |text: &str| -> Vec<String> {
        let rows = queued_prompt_rows(&[text.to_owned()], 20, 4);
        rows.into_iter()
            .map(|row| row.into_line().to_string())
            .collect()
    };
    let whole = rows("a\n\nb");
    assert!(
        whole[1..].iter().all(|row| text::cells(row) == 20),
        "{whole:?}"
    );
    let cut = rows(&"a\n".repeat(9));
    assert!(cut.len() == 4 && cut[3].contains("⋯ more"), "{cut:?}");
}
