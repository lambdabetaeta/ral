use super::*;
use crate::card::{Card, Mark};
use crate::record::{
    AgentId, BlockId, Display, Forensic, Locus, NonEmpty, Record, Recorded, Seq, Transcript,
    Verdict, Voice,
};

fn scrollback() -> Scrollback {
    Scrollback::new(AgentSlot(0), Detail::Full, None)
}

/// A running counter's worth of facts, so a test can interleave chrome
/// between records without two calls colliding on the same `Seq`.
struct Stream(u64);

impl Stream {
    fn new() -> Self {
        Self(0)
    }

    fn land(&mut self, sb: &mut Scrollback, record: Record) -> Seq {
        self.0 += 1;
        let seq = Seq::new(self.0, 0);
        sb.absorb(&Recorded::new(
            AgentId::new(0),
            Locus::placeholder(seq),
            0,
            record,
        ))
        .unwrap();
        seq
    }

    fn say(&mut self, sb: &mut Scrollback, text: &str) {
        let _ = self.land(sb, crate::agent::testkit::answer_row(text).into());
    }

    fn call(&mut self, sb: &mut Scrollback, intent: &str, cmd: &str) -> Seq {
        self.land(
            sb,
            Record::Display(Display::ToolCall {
                tool: "ral".into(),
                cmd: cmd.into(),
                summary: Some(intent.into()),
            }),
        )
    }
}

fn text(sb: &mut Scrollback) -> String {
    sb.render_window(READ_W, 60, ("", ""))
        .lines
        .iter()
        .map(Row::plain)
        .collect::<Vec<_>>()
        .join("\n")
}

/// An unfinished thought and prose are both drawn, thought first, and the
/// message that completes them does not change the picture.
#[test]
fn the_message_that_completes_an_answer_does_not_change_the_picture() {
    use genai::chat::{ChatMessage, ContentPart};
    let (thought, prose) = ("weighing it", "```ral\nlet x = 1");
    for after_a_call in [false, true] {
        let mut sb = scrollback();
        let mut log = Stream::new();
        if after_a_call {
            let _ = log.call(&mut sb, "look", "ls");
        }
        let live = sb.render_window(READ_W, 60, (prose, thought));
        let rows: Vec<String> = live.lines.iter().map(Row::plain).collect();
        let at = |what| rows.iter().position(|row| row.contains(what)).expect(what);
        assert!(at(thought) < at("let x = 1"), "{rows:?}");
        assert!(sb.block_at(live.offset + at("let x = 1")).is_none());

        let message = ChatMessage::assistant(vec![
            ContentPart::ReasoningContent(thought.into()),
            ContentPart::Text(prose.into()),
        ]);
        let _ = log.land(
            &mut sb,
            Record::Transcript(Transcript::AssistantMessage {
                turn: 1,
                message,
                stop_reason: None,
                thinker: None,
            }),
        );
        let recorded = sb.render_window(READ_W, 60, ("", "")).lines;
        assert_eq!(format!("{recorded:?}"), format!("{:?}", live.lines));
    }
}

/// `n` system notes, one block each.
fn fill(sb: &mut Scrollback, log: &mut Stream, n: usize) {
    for i in 0..n {
        let _ = log.land(
            sb,
            Record::Forensic(Forensic::SystemNote {
                text: format!("marker {i}"),
            }),
        );
    }
}

/// Rows and blocks count from the mirror's origin, so a click held across a
/// head trim still names the block it landed on.
#[test]
fn a_hit_survives_the_head_being_trimmed() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    fill(&mut sb, &mut log, record::BLOCKS_WINDOW);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    let row = sb.before(sb.laid.len()).0 / 2;
    let hit = sb.block_at(row).expect("the row is on screen");
    let head = sb.block_head(hit);
    fill(&mut sb, &mut log, 3);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    assert!(sb.block_at(row) == Some(hit));
    assert_eq!(sb.block_head(hit), head);
    assert!(sb.block_at(0).is_none(), "a retired row");
    assert_eq!(sb.block_head(Hit { block: 0, ..hit }), None);
}

/// A drag whose start has left the head still copies the interior that
/// stands.
#[test]
fn a_selection_keeps_its_interior_when_its_start_is_retired() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    fill(&mut sb, &mut log, record::BLOCKS_WINDOW);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    fill(&mut sb, &mut log, 3);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    let (lo, hi) = (sb.head_rows - 1, sb.head_rows + 4);
    // The end cell's column 0 selects none of its row.
    let standing: Vec<String> = (sb.head_rows..hi)
        .map(|row| sb.row(row).expect("a standing row").plain())
        .chain([String::new()])
        .collect();
    let copied = sb.selection_text(Cell { row: lo, col: 0 }, Cell { row: hi, col: 0 });
    assert_eq!(copied, standing.join("\n"));
}

/// While an unfinished thought redraws the tail burst, a row reads as the part the
/// screen draws there, not the part its committed rows held.
#[test]
fn a_hit_on_the_unfinished_thought_names_the_part_drawn_there() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    let _ = log.land(
        &mut sb,
        Record::Display(Display::Thinking {
            text: "first thought\n".into(),
        }),
    );
    let _ = log.call(&mut sb, "look", "ls");
    let window = sb.render_window(READ_W, 60, ("", "second thought"));
    let at = window
        .lines
        .iter()
        .position(|row| row.plain().contains("second thought"))
        .expect("the unfinished thought is drawn");
    let hit = sb.block_at(window.offset + at).expect("a part");
    assert_eq!(hit.part, Part::Thinking);
}

/// `/copy` reads prose across an unparsed call, which draws nothing.
#[test]
fn the_reply_reads_across_an_unparsed_call() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    log.say(&mut sb, "first\n");
    let _ = log.land(
        &mut sb,
        Record::Display(Display::ToolCall {
            tool: "ral".into(),
            cmd: crate::record::INVALID_INPUT.into(),
            summary: None,
        }),
    );
    assert_eq!(sb.latest_reply_md(), "first");
}

/// The committed deliberation renders in a sticky scrollback too, once its
/// record lands past a full window of chrome.
#[test]
fn committed_thinking_stays_visible_in_sticky_scrollback() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    sb.push_chrome(Chrome::Prompt("hello cutie".into()));
    for i in 0..8 {
        sb.push_chrome(Chrome::Prompt(format!(
            "block {i} line a\nblock {i} line b"
        )));
    }
    let _ = log.land(
        &mut sb,
        Record::Display(Display::Thinking {
            text: "considering the shape\n".into(),
        }),
    );
    let shown = sb.render_window(READ_W, 8, ("", "")).lines;
    let thinking = |row: &Row| row.plain().contains("considering the shape");
    assert!(shown.iter().any(thinking), "{shown:?}");
}

/// A session's worth of records touching blocks behind the tail as well as
/// at it: a verdict and an effect for a call a change run has closed, a turn
/// rule inside a burst.
fn session() -> Vec<Record> {
    use ral_core::data::datum::Datum as _;
    let read = |path: &str| {
        Record::Display(Display::Observation {
            value: ral_core::shell::runtime::Observation::instant(
                ral_core::test_helper::site(),
                "/work".into(),
                None,
                ral_core::shell::runtime::Observed::Read(ral_core::fact::Read {
                    path: path.into(),
                }),
            )
            .encode(),
            deferred: false,
        })
    };
    let call = |intent: &str| {
        Record::Display(Display::ToolCall {
            tool: "ral".into(),
            cmd: format!("read '{intent}'"),
            summary: Some(intent.into()),
        })
    };
    vec![
        Record::Transcript(prompt("go")),
        Record::Display(Display::Thinking {
            text: "weighing it\n".into(),
        }),
        call("first"),
        read("a.rs"),
        Record::Display(Display::Change {
            change: crate::card::Change {
                path: "b.rs".into(),
                outcome: ral_core::shell::runtime::WriteOutcome::Committed,
                diff: None,
            },
            deferred: false,
        }),
        read("c.rs"),
        Record::Display(Display::Verdict {
            call: BlockId::new(Seq::new(3, 0)),
            verdict: Verdict::of(&"a line\n".repeat(9), false),
        }),
        Record::Forensic(Forensic::TurnStarted {
            turn: 2,
            tuning: crate::provider::Tuning::initial(),
            via: None,
        }),
        call("second"),
        crate::agent::testkit::answer_row("so it is\n").into(),
        crate::agent::testkit::answer_row("and more\n").into(),
    ]
}

fn land_all(sb: &mut Scrollback, records: Vec<Record>, render: bool) {
    let mut log = Stream::new();
    for record in records {
        let _ = log.land(sb, record);
        if render {
            let _ = sb.render_window(READ_W, 7, ("", ""));
        }
    }
}

/// The screen laid out a record at a time is the screen laid out once.
#[test]
fn an_incremental_layout_is_the_whole_one() {
    let (mut stepped, mut whole) = (scrollback(), scrollback());
    land_all(&mut stepped, session(), true);
    land_all(&mut whole, session(), false);
    let rows = |sb: &mut Scrollback| {
        sb.render_window(READ_W, 1000, ("", ""))
            .lines
            .iter()
            .map(Row::plain)
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&mut stepped), rows(&mut whole));
    assert_eq!(stepped.laid, whole.laid);
}

/// A record unlays the blocks it changed and nothing before them, so a
/// frame's layout costs what changed rather than the window.
#[test]
fn a_record_unlays_only_what_it_changed() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    let call = log.call(&mut sb, "read", "read 'a'");
    fill(&mut sb, &mut log, 50);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    assert_eq!(sb.laid.len(), 51);
    // An answer opens a block, and unlays the one before it for its grain.
    log.say(&mut sb, "more\n");
    assert_eq!(sb.laid.len(), 50);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    log.say(&mut sb, "and more\n");
    assert_eq!(sb.laid.len(), 51);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    let _ = log.land(
        &mut sb,
        Record::Display(Display::Verdict {
            call: BlockId::new(call),
            verdict: Verdict::of("a line\n", false),
        }),
    );
    assert_eq!(sb.laid.len(), 0, "a verdict, from its call's block on");
}

fn prompt(text: &str) -> Transcript {
    Transcript::UserPrompt {
        turn: 1,
        text: text.into(),
        voice: Voice::Human,
    }
}

fn answer(text: &str) -> Record {
    crate::agent::testkit::answer_row(&format!("{text}\n")).into()
}

/// A `/clear` drops what the mirror held and draws the opening again.
#[test]
fn a_cleared_record_starts_the_mirror_over() {
    let opening = Card(vec![Mark::heading("the session card")]);
    let mut sb = Scrollback::new(AgentSlot(0), Detail::Full, Some(opening));
    let id = AgentId::new(0);
    let commit = |number: u64, first: Record, rest: Vec<Record>| {
        Commit::placeholder(id, number, NonEmpty { first, rest })
    };
    assert_eq!(
        sb.commit(&commit(1, answer("before"), vec![])),
        Update::Quiet
    );
    assert!(text(&mut sb).contains("before"));
    let cleared = commit(
        2,
        Record::Control(Control::Cleared),
        vec![Transcript::Cleared.into()],
    );

    assert_eq!(sb.commit(&cleared), Update::Epoch);
    assert_eq!(
        sb.commit(&commit(3, prompt("after").into(), vec![])),
        Update::Quiet
    );

    let all = text(&mut sb);
    let drawn = ["the session card", "after", "before"].map(|part| all.contains(part));
    assert_eq!(drawn, [true, true, false], "{all:?}");
    assert_eq!(sb.last_line(), 3);
}
