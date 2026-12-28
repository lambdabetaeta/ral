use super::super::scrollback::{RowPos, Scrollback};
use super::*;
use crate::card::Mark;
use crate::record::{
    AgentId, Blocks, Commit, EnquiryAction, Locus, NonEmpty, Record, Recorded, Seq, Transcript,
    ViewEvent, Voice,
};

/// The first block a fold makes of `record`, with `note` beside it.
fn noted(record: Record, note: BlockNote) -> Blocks<BlockState> {
    let mut fold = Blocks::new();
    let at = Locus::placeholder(Seq::new(1, 0));
    let _ = fold.step(&Recorded::new(AgentId::new(0), at, 0, record));
    if let Some((kind, state)) = fold.slot_mut(0) {
        *state = BlockState::new(kind, note, Detail::Full);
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
        act(
            EnquiryAction::Message,
            "hunter",
            Ok("leave the tests\nout of it"),
        ),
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

    let fold = noted(
        act(EnquiryAction::Spawn, "hunter", Ok(&long)),
        BlockNote::Bare,
    );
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

/// An unfinished thought reads inside the burst that will take it, and never
/// touches the memo.
#[test]
fn an_unfinished_thought_reads_inside_the_burst_it_joins() {
    let thinking = ViewEvent::Thinking {
        text: "first thought\n".into(),
    };
    let note = BlockNote::Burst {
        answer_chars: 0,
        floors: HashMap::new(),
    };
    let group = noted(thinking.into(), note);
    let (kind, state) = (group.blocks()[0].kind(), group.blocks()[0].slot());
    let rows = |open| state.draw(kind, READ_W, AgentSlot(0), (open, 0)).rows;
    let committed = rows("").len();
    let live = rows("and a second");
    assert_eq!(rows("").len(), committed);
    assert!(live.iter().any(|row| row.plain().contains("and a second")));
}
