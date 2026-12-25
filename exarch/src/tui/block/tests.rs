use super::super::scrollback::Scrollback;
use super::*;
use crate::card::Mark;
use crate::record::{
    AgentId, Blocks, Commit, Display, EnquiryAction, Forensic, Locus, NonEmpty, Record, Recorded,
    Seq, Transcript, Voice,
};

/// The first block a fold makes of `record`, faced with `gloss`.
fn faced(record: Record, gloss: Gloss) -> Blocks<Face> {
    let mut fold = Blocks::new();
    let at = Locus::placeholder(Seq::new(1, 0));
    let _ = fold.step(&Recorded::new(AgentId::new(0), at, 0, record));
    if let Some((kind, face)) = fold.slot_mut(0) {
        *face = Face::new(kind, gloss, Detail::Full);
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
    Display::HarnessCall {
        verb,
        subject: Some(subject.into()),
        outcome: outcome.map(Into::into).map_err(Into::into),
    }
    .into()
}

fn answer(text: &str) -> Record {
    Display::Answer { text: text.into() }.into()
}

fn card(text: &str) -> Record {
    let spans = vec![crate::card::Span::plain(text)];
    Display::Card {
        card: Card(vec![Mark::Text { spans }]),
    }
    .into()
}

/// Each record of the shared table by itself, then a run that shows the seams.
#[test]
fn what_the_terminal_prints() {
    let call: Record = Display::ToolCall {
        tool: "ral".into(),
        cmd: "exarch-look 'seen.png'".into(),
        summary: Some("Look".into()),
    }
    .into();
    let long = "audit every unwrap in exarch/src and report the ones that can actually fire, \
                with file and line";
    let seams = vec![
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
        .chain([seams])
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
        let hit = sb.block_at(1).expect("the head");
        let dialled = sb.block_dialable(hit) && sb.cycle_block(hit);
        (dialled, shut, screen(&mut sb))
    };
    let (dialled, shut, open) = dial(Ok(&long));
    assert!(dialled && shut.trim_end().ends_with('…'), "{shut}");
    assert_eq!((shut.lines().count(), open.lines().count()), (3, 5));
    assert!(!dial(Err(&long)).0);

    let fold = faced(act(EnquiryAction::Spawn, "hunter", Ok(&long)), Gloss::Bare);
    let (kind, face) = (fold.blocks()[0].kind(), fold.blocks()[0].slot());
    let (rows, _) = face.log_rows(kind, AgentSlot(0));
    assert!(
        rows.iter().all(|row| !row.plain().contains('…')),
        "{rows:?}"
    );
}

/// An event after the answer leaves it to `/copy`; a wakeup's turn is one to
/// rewind to; only a failure makes the session read as dying.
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
    for (last, dying) in [
        (Forensic::Error { text: "no".into() }.into(), true),
        (Forensic::Cancelled.into(), false),
        (act(EnquiryAction::Stop, "bob", Err("gone")), false),
    ] {
        assert_eq!(session(vec![last]).last_is_error(), dying);
    }
}

/// An open line reads inside the part that will absorb it, and never
/// touches the memo — the record that completes it changes the text and
/// not the picture.
#[test]
fn an_open_line_reads_inside_the_part_it_joins() {
    let thinking = Display::Thinking {
        text: "first thought\n".into(),
    };
    let gloss = Gloss::Burst {
        answer_chars: 0,
        floors: HashMap::new(),
    };
    let mut group = faced(thinking.into(), gloss);
    for (kind, rev, face) in group.slots_mut(0) {
        face.fill(kind, rev, READ_W, AgentSlot(0));
    }
    let (kind, face) = (group.blocks()[0].kind(), group.blocks()[0].slot());
    let committed = face.rendered().len();
    let (live, ..) = face.live(kind, READ_W, AgentSlot(0), "and a second");
    assert_eq!(face.rendered().len(), committed);
    assert!(live.iter().any(|row| row.plain().contains("and a second")));
}
