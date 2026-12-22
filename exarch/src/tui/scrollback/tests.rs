use super::*;
use crate::card::{Card, Mark};
use crate::port::Emitter as Recorder;
use crate::record::{
    AgentId, BlockId, Display, Forensic, Locus, NonEmpty, Presentation, Record, Recorded, Seq,
    Transcript, Verdict, Voice,
};

fn scrollback() -> Scrollback {
    Scrollback::new(AgentSlot(0), Detail::Full, Recorder::none().reader(), None)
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
        let _ = self.land(sb, Record::Display(Display::Answer { text: text.into() }));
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
    sb.render_window(READ_W, 60)
        .lines
        .iter()
        .map(Row::plain)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The open line reads inside the block it will join, and the record that
/// completes it changes the text without changing the picture — the one
/// claim that says live and committed are the same rendering.
#[test]
fn the_record_that_completes_a_line_does_not_change_the_picture() {
    let mut sb = scrollback();
    let mut log = Stream::new();

    // A fence opens and a line of code streams: the fence is recorded, the
    // line is still open.
    sb.push_token("```ral\nlet x = 1");
    log.say(&mut sb, "```ral\n");
    let live = format!("{:?}", sb.render_window(READ_W, 24).lines);
    assert!(
        sb.render_window(READ_W, 24)
            .lines
            .last()
            .expect("a row")
            .plain()
            .contains("let x = 1"),
        "the open line reads where its block will hold it"
    );

    // Its record lands and the printer's own newline rule closes it.
    sb.push_token("\n");
    log.say(&mut sb, "let x = 1\n");
    assert_eq!(
        format!("{:?}", sb.render_window(READ_W, 24).lines),
        live,
        "the record changed the text and not the picture"
    );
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
    let _ = sb.render_window(READ_W, 10);
    let row = sb.before(sb.laid.len()).0 / 2;
    let hit = sb.block_at(row).expect("the row is on screen");
    let head = sb.block_head(hit);
    fill(&mut sb, &mut log, 3);
    let _ = sb.render_window(READ_W, 10);
    assert!(
        sb.block_at(row) == Some(hit),
        "the same row names the same block"
    );
    assert_eq!(sb.block_head(hit), head, "and the block keeps its head row");
    assert!(sb.block_at(0).is_none(), "a retired row names nothing");
    assert!(
        sb.block_head(Hit { block: 0, ..hit }).is_none(),
        "nor does a retired block"
    );
}

/// A drag whose start has left the head still copies the interior that
/// stands.
#[test]
fn a_selection_keeps_its_interior_when_its_start_is_retired() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    fill(&mut sb, &mut log, record::BLOCKS_WINDOW);
    let _ = sb.render_window(READ_W, 10);
    fill(&mut sb, &mut log, 3);
    let _ = sb.render_window(READ_W, 10);
    let (lo, hi) = (sb.head_rows - 1, sb.head_rows + 4);
    // The end cell's column 0 selects none of its row.
    let standing: Vec<String> = (sb.head_rows..hi)
        .map(|row| sb.row(row).expect("a standing row").plain())
        .chain([String::new()])
        .collect();
    let copied = sb.selection_text(Cell { row: lo, col: 0 }, Cell { row: hi, col: 0 });
    assert_eq!(copied, standing.join("\n"));
}

/// While an open line redraws the tail burst, a row reads as the part the
/// screen draws there, not the part its committed rows held.
#[test]
fn a_hit_on_the_open_line_names_the_part_drawn_there() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    let _ = log.land(
        &mut sb,
        Record::Display(Display::Thinking {
            text: "first thought\n".into(),
        }),
    );
    let _ = log.call(&mut sb, "look", "ls");
    sb.push_thinking("second thought");
    let window = sb.render_window(READ_W, 60);
    let at = window
        .lines
        .iter()
        .position(|row| row.plain().contains("second thought"))
        .expect("the open line is drawn");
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
    log.say(&mut sb, "second\n");
    assert_eq!(sb.latest_reply_md(), "first\nsecond");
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
    sb.push_thinking("considering the shape");
    let _ = log.land(
        &mut sb,
        Record::Display(Display::Thinking {
            text: "considering the shape\n".into(),
        }),
    );
    let committed: Vec<String> = sb
        .render_window(READ_W, 8)
        .lines
        .iter()
        .map(Row::plain)
        .collect();
    assert!(
        committed
            .iter()
            .any(|row| row.contains("considering the shape")),
        "committed thinking stays visible in a sticky scrollback: {committed:?}"
    );
}

/// A session's worth of records touching blocks behind the tail as well as
/// at it: a verdict and an effect for a call a change run has closed, prose
/// growing, a turn rule inside a burst.
fn session() -> Vec<Record> {
    use ral_core::data::datum::Datum as _;
    let read = |path: &str| {
        Record::Display(Display::Observation {
            value: ral_core::shell::runtime::Observation::instant(
                ral_core::test_helper::site(),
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
        Record::Display(Display::Answer {
            text: "so it is\n".into(),
        }),
        Record::Display(Display::Answer {
            text: "and more\n".into(),
        }),
    ]
}

fn land_all(sb: &mut Scrollback, records: Vec<Record>, render: bool) {
    let mut log = Stream::new();
    for record in records {
        let _ = log.land(sb, record);
        if render {
            let _ = sb.render_window(READ_W, 7);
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
        sb.render_window(READ_W, 1000)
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
    let _ = sb.render_window(READ_W, 10);
    assert_eq!(sb.laid.len(), 51);
    log.say(&mut sb, "more\n");
    assert_eq!(
        sb.laid.len(),
        51,
        "a block opened at the tail unlays nothing"
    );
    let _ = sb.render_window(READ_W, 10);
    log.say(&mut sb, "and more\n");
    assert_eq!(sb.laid.len(), 51, "prose grown unlays itself alone");
    let _ = sb.render_window(READ_W, 10);
    let _ = log.land(
        &mut sb,
        Record::Display(Display::Verdict {
            call: BlockId::new(call),
            verdict: Verdict::of("a line\n", false),
        }),
    );
    assert_eq!(
        sb.laid.len(),
        0,
        "a verdict unlays from its call's block on"
    );
}

// ── the log ─────────────────────────────────────────────────────────────

fn prompt(text: &str) -> Transcript {
    Transcript::UserPrompt {
        turn: 1,
        text: text.into(),
        voice: Voice::Human,
        preface: None,
    }
}

/// A presentation row: the writer admits it on any open agent, with no
/// transcript pre-state.
fn answer(text: &str) -> Presentation {
    Display::Answer {
        text: format!("{text}\n"),
    }
    .into()
}

fn at(commit: &Commit) -> Cursor {
    Cursor::start().past(commit)
}

/// A mirror born after its log began reads what it missed, folds what it
/// then hears again only once, and reads past a gap rather than skip it.
#[test]
fn a_late_mirror_catches_up_hears_nothing_twice_and_reads_past_a_gap() {
    let recorder = Recorder::none();
    let emit = |text| recorder.commit(NonEmpty::one(answer(text))).unwrap();
    let _alpha = emit("alpha");
    let bravo = emit("bravo");
    let _charlie = emit("charlie");
    let delta = emit("delta");
    let later = emit("later");
    let mut sb = Scrollback::new(AgentSlot(0), Detail::Full, recorder.reader(), None);
    sb.catch_up(at(&bravo));
    assert!(
        !text(&mut sb).contains("charlie"),
        "welcome stops at attachment"
    );
    sb.commit(&bravo);
    sb.commit(&delta);
    assert!(
        !text(&mut sb).contains("later"),
        "gap repair stops at its trigger"
    );
    sb.commit(&later);

    let all = text(&mut sb);
    for word in ["alpha", "bravo", "charlie", "delta"] {
        assert_eq!(all.matches(word).count(), 1, "{word} once: {all:?}");
    }
}

#[test]
fn a_late_mirror_catches_up_across_multi_record_commits() {
    let recorder = Recorder::none();
    let emit = |first, rest: &[&str]| {
        recorder
            .commit(NonEmpty {
                first: answer(first),
                rest: rest.iter().map(|text| answer(text)).collect(),
            })
            .expect("the log appends")
    };
    let first = emit("alpha", &["bravo"]);
    let second = emit("charlie", &["delta", "echo"]);
    let mut sb = Scrollback::new(AgentSlot(0), Detail::Full, recorder.reader(), None);
    sb.catch_up(at(&second));
    sb.commit(&first);
    sb.commit(&second);
    let _third = emit("foxtrot", &["golf"]);
    let fourth = emit("hotel", &["india"]);
    sb.commit(&fourth);

    let all = text(&mut sb);
    let words = [
        "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india",
    ];
    let positions = words.map(|word| {
        assert_eq!(all.matches(word).count(), 1, "{word} once: {all:?}");
        all.find(word).expect("the word is drawn")
    });
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{all:?}"
    );
    assert_eq!(sb.cursor, at(&fourth));

    let mut recalled = Scrollback::new(AgentSlot(0), Detail::Full, recorder.reader(), None);
    recalled.recall(first.bytes().end);
    let prefix = text(&mut recalled);
    assert!(
        prefix.contains("alpha") && prefix.contains("bravo"),
        "{prefix:?}"
    );
    assert!(!prefix.contains("charlie"), "{prefix:?}");
}

#[test]
fn recall_crosses_sibling_only_lines_without_waiting_for_their_watermark() {
    use crate::agent::testkit::{human_child, trunk};
    use crate::record::Memory;

    let mut root = trunk(false);
    let sibling = human_child(&mut root, Memory::Amnemon, Some("sibling".into())).unwrap();
    let root_slice = root.seam().commit(NonEmpty::one(answer("own"))).unwrap();
    let sibling_tail = sibling
        .seam()
        .commit(NonEmpty::one(answer("sibling-only")))
        .unwrap();
    let mut sb = Scrollback::new(AgentSlot(0), Detail::Full, root.seam().reader(), None);
    sb.recall(sibling_tail.bytes().end);
    assert_eq!(sb.cursor, at(&sibling_tail));
    assert_eq!(sb.last_agent(), root_slice.number());
    assert!(!text(&mut sb).contains("sibling-only"));
    assert!(!sb.copy_ready());
    sb.synced(root_slice.number());
    assert!(sb.copy_ready());
}

/// A `/clear` drops what the mirror held, draws the opening again, and
/// reads on from where it was.
#[test]
fn a_cleared_record_starts_the_mirror_over_and_keeps_the_cursor() {
    let recorder = Recorder::none();
    let before = recorder.commit(NonEmpty::one(answer("before"))).unwrap();
    let opening = Card(vec![Mark::heading("the session card")]);
    let mut sb = Scrollback::new(AgentSlot(0), Detail::Full, recorder.reader(), Some(opening));
    sb.catch_up(at(&before));
    assert!(text(&mut sb).contains("before"));
    sb.push_token("provisional");
    let id = AgentId::new(0);
    let cleared = Commit::placeholder(
        id,
        before.number(),
        before.number() + 1,
        NonEmpty {
            first: Record::Control(Control::Cleared),
            rest: vec![Transcript::Cleared.into()],
        },
    );
    let after = Commit::placeholder(
        id,
        cleared.number(),
        cleared.number() + 1,
        NonEmpty::one(prompt("after").into()),
    );

    assert_eq!(sb.commit(&cleared), Update::Epoch);
    assert_eq!(sb.commit(&after), Update::Quiet);

    let all = text(&mut sb);
    assert!(all.contains("the session card"), "{all:?}");
    assert!(all.contains("after"), "{all:?}");
    assert!(!all.contains("before"), "{all:?}");
    assert!(!all.contains("provisional"), "{all:?}");
    assert_eq!(sb.cursor, at(&after), "the cursor stayed on the log");
}
