use super::BlockId;
use super::*;
use crate::agent::testkit::answer_row;
use crate::provider::Tuning;
use crate::record::{AgentId, Locus};
use genai::chat::{ChatMessage, ContentPart};
use ral_core::fact::{Observed, Read};

/// Fold `record` in as the log's `seq`th, as a live printer would.
fn step(memo: &mut Blocks, seq: u64, record: impl Into<Record>) -> (Delta, Vec<Block>) {
    memo.step(&Recorded::new(
        AgentId::new(0),
        Locus::placeholder(Seq::new(seq, 0)),
        0,
        record.into(),
    ))
}

fn delta(memo: &mut Blocks, seq: u64, record: impl Into<Record>) -> Delta {
    step(memo, seq, record).0
}

fn call(intent: &str) -> ViewEvent {
    ViewEvent::ToolCall {
        tool: "ral".into(),
        cmd: "read 'x'".into(),
        summary: Some(intent.into()),
    }
}

fn observation(what: Observed) -> ViewEvent {
    use ral_core::data::datum::Datum as _;
    ViewEvent::Observation {
        value: ral_core::shell::runtime::Observation::instant(
            ral_core::test_helper::site(),
            "/work".into(),
            None,
            what,
        )
        .encode(),
        deferred: false,
    }
}

fn read(path: &str) -> ViewEvent {
    observation(Observed::Read(Read { path: path.into() }))
}

fn verdict(call: BlockId) -> ViewEvent {
    ViewEvent::Verdict {
        call,
        verdict: Verdict::of("a\nb\n", false),
    }
}

fn started(turn: u64) -> Forensic {
    Forensic::TurnStarted {
        turn,
        tuning: Tuning::default(),
        via: None,
    }
}

fn note(text: &str) -> Forensic {
    Forensic::SystemNote { text: text.into() }
}

fn head(block: &Block) -> String {
    let BlockKind::Event(event) = block.kind() else {
        panic!("an event: {:?}", block.kind());
    };
    event.head.iter().map(|span| span.text.as_str()).collect()
}

fn burst(block: &Block) -> &Burst {
    let BlockKind::Burst(burst) = block.kind() else {
        panic!("expected a burst, got {:?}", block.kind());
    };
    burst
}

fn reads(call: &Call) -> Vec<&str> {
    call.effects()
        .iter()
        .map(|e| {
            let Effect::Read(r) = e else {
                panic!("expected a read, got {e:?}");
            };
            r.path.as_str()
        })
        .collect()
}

/// A person's own words: a prompt where they open `turn`, else a steering line.
fn prompt(text: &str, turn: Option<u64>) -> Transcript {
    let (text, voice) = (text.into(), Voice::Human);
    match turn {
        Some(turn) => Transcript::UserPrompt { turn, text, voice },
        None => Transcript::Steering { text, voice },
    }
}

/// A rewind cuts the view back to the first block that is a turn at or
/// past the anchor; a steering line opens no turn and never anchors one.
#[test]
fn a_rewind_cuts_from_the_anchors_first_block() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, prompt("one", Some(1)));
    let _ = step(&mut memo, 2, started(2));
    let _ = step(&mut memo, 3, answer_row("two"));
    let _ = step(&mut memo, 4, prompt("three", Some(3)));
    let _ = step(&mut memo, 5, started(4));
    let _ = step(&mut memo, 6, prompt("steer", None));
    let _ = step(&mut memo, 7, started(5));
    let _ = step(&mut memo, 8, answer_row("four"));
    let _ = step(&mut memo, 9, prompt("five", Some(6)));
    assert_eq!(
        memo.prompts().collect::<Vec<_>>(),
        [(1, "one"), (3, "three"), (6, "five")],
        "only turn-opening prompts are offered"
    );
    assert_eq!(memo.rewind_point(3), Some(3), "the prompt of turn 3 goes");
    assert_eq!(memo.rewind_point(4), Some(4), "turn 3's prompt stays");
    assert_eq!(
        memo.rewind_point(5),
        Some(6),
        "turn 5's breadcrumb, the steering line before it kept"
    );
    assert_eq!(memo.rewind_point(6), Some(8), "a trailing prompt");
    assert_eq!(
        memo.rewind_point(7),
        None,
        "no block is a turn past the last"
    );
    assert_eq!(memo.rewind_point(2), Some(1), "turn 2's own breadcrumb");
    assert_eq!(
        delta(&mut memo, 10, Transcript::Rewound { anchor: 3 }),
        Delta::Rewound
    );
    assert_eq!(memo.blocks().len(), 4);
    assert_eq!(head(&memo.blocks()[3]), "rewind [turn 3]");
    let _ = step(&mut memo, 11, Transcript::Rewound { anchor: 1 });
    assert_eq!(memo.blocks().len(), 1);
}

#[test]
fn blank_words_are_held_blank_and_offered_as_a_picture() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, prompt(" ", Some(1)));
    assert!(matches!(memo.blocks()[0].kind(), BlockKind::Prompt { text, .. } if text == " "));
    assert_eq!(memo.prompts().collect::<Vec<_>>(), [(1, "(a picture)")]);
}

/// A stopped request leaves a turn rule of the next prompt's number; the cut
/// is made at the prompt.
#[test]
fn a_rewind_to_a_prompt_keeps_what_stood_before_it() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, prompt("one", Some(1)));
    let _ = step(&mut memo, 2, started(2));
    let _ = step(&mut memo, 3, Forensic::Cancelled);
    let _ = step(&mut memo, 4, prompt("two", Some(2)));
    let _ = step(&mut memo, 5, answer_row("yes"));
    let _ = step(&mut memo, 6, Transcript::Rewound { anchor: 2 });
    assert_eq!(memo.blocks().len(), 4);
    assert_eq!(head(&memo.blocks()[2]), "turn cancelled");
}

/// A turn rule interior to a burst is a member of it, so a rewind to that
/// turn cuts the burst there rather than leaving the cut turn's calls drawn.
#[test]
fn a_rewind_cuts_inside_a_burst() {
    let mut memo = Blocks::default();
    let _ = step(
        &mut memo,
        1,
        ViewEvent::Thinking {
            text: "plan\n".into(),
        },
    );
    let _ = step(&mut memo, 2, call("first"));
    let _ = step(&mut memo, 3, started(5));
    let _ = step(&mut memo, 4, call("second"));
    assert_eq!(memo.blocks().len(), 1, "one burst holds the whole run");
    assert_eq!(memo.rewind_point(5), Some(0));

    let _ = step(&mut memo, 5, Transcript::Rewound { anchor: 5 });
    let [kept, marker] = &memo.blocks().iter().collect::<Vec<_>>()[..] else {
        panic!("the cut burst and the rewind's marker");
    };
    assert_eq!(head(marker), "rewind [turn 5]");
    let intents: Vec<_> = burst(kept).calls().map(Call::intent).collect();
    assert_eq!(intents, ["first"], "the calls from turn 5 on are gone");

    let _ = step(&mut memo, 6, call("third"));
    assert_eq!(memo.blocks().len(), 3, "the marker closed the cut burst");
}

/// A clear hands back every earlier block and leaves only its own marker,
/// but the totals the context gauge reads off usage survive it.
#[test]
fn a_clear_hands_back_what_it_dropped() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, answer_row("old"));
    let _ = step(
        &mut memo,
        2,
        Forensic::UsageDelta {
            usage: Usage {
                input: 100,
                ..Usage::default()
            },
            generation: None,
            provider: None,
        },
    );
    let (delta, dropped) = step(&mut memo, 3, Transcript::Cleared);
    assert_eq!(delta, Delta::Cleared);
    assert_eq!(dropped.len(), 1, "the answer before the clear");
    assert_eq!(memo.blocks().len(), 1);
    assert_eq!(head(&memo.blocks()[0]), "clear");
    assert_eq!(memo.usage().input, 100, "usage persists");
    assert_eq!(memo.last_input(), 0, "the gauge numerator restarts");
}

/// A verdict addresses its call wherever that call sits, and a patch whose
/// target the window has let go moves nothing.
#[test]
fn a_verdict_patches_the_call_it_names() {
    let mut memo = Blocks::default();
    let id = BlockId::new(Seq::new(1, 0));
    let _ = step(&mut memo, 1, call("look at x"));
    let _ = step(
        &mut memo,
        2,
        Transcript::UserPrompt {
            turn: 1,
            text: "on".into(),
            voice: Voice::Human,
        },
    );
    assert_eq!(delta(&mut memo, 3, verdict(id)), Delta::Patched(0));
    let patched = burst(&memo.blocks()[0]).calls().next().unwrap().verdict();
    assert_eq!(
        patched,
        Some(Verdict {
            lines: 2,
            failed: false
        })
    );
    assert_eq!(
        delta(&mut memo, 4, verdict(BlockId::new(Seq::new(99, 0)))),
        Delta::Quiet,
        "a patch naming no resident call moves nothing"
    );
}

/// No block leaves the fold for the number that follow it; a clear hands back
/// every one.
#[test]
fn only_a_clear_drops_blocks() {
    let mut memo = Blocks::default();
    for i in 1..=10_050 {
        assert!(step(&mut memo, i, note(&format!("block {i}"))).1.is_empty());
    }
    assert_eq!(head(&memo.blocks()[0]), "note block 1");
    let (_, gone) = step(&mut memo, 10_051, Transcript::Cleared);
    assert_eq!(gone.len(), 10_050);
    assert_eq!(memo.blocks().len(), 1);
}

/// An effect belongs to the call it was made under, past whatever landed
/// since: `read a · write b · read c` is one call's, beside one run of
/// changes.
#[test]
fn an_effect_joins_its_call_across_a_run_of_changes() {
    let change = |path: &str| ViewEvent::Change {
        change: crate::card::Change {
            path: path.into(),
            outcome: ral_core::shell::runtime::WriteOutcome::Committed,
            diff: None,
        },
        deferred: false,
    };
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, call("edit"));
    assert_eq!(delta(&mut memo, 2, read("a")), Delta::Observed(0));
    assert_eq!(delta(&mut memo, 3, change("b")), Delta::Opened(1));
    assert_eq!(delta(&mut memo, 4, read("c")), Delta::Observed(0));
    assert_eq!(delta(&mut memo, 5, change("d")), Delta::Joined);
    let [work, changes] = &memo.blocks().iter().collect::<Vec<_>>()[..] else {
        panic!("one burst and one run of changes");
    };
    assert_eq!(reads(burst(work).calls().next().unwrap()), ["a", "c"]);
    assert!(matches!(
        changes.kind(),
        BlockKind::Changes { changes, deferred: false } if changes.len() == 2
    ));
}

/// A call that read one file twice did one thing, so the second read moves
/// nothing.
#[test]
fn a_repeated_effect_moves_nothing() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, call("look"));
    let _ = step(&mut memo, 2, read("a"));
    assert_eq!(delta(&mut memo, 3, read("a")), Delta::Quiet);
    assert_eq!(
        reads(burst(&memo.blocks()[0]).calls().next().unwrap()),
        ["a"]
    );
}

/// A settled call no longer accepts effects.
#[test]
fn an_effect_after_the_last_calls_verdict_stands_alone() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, call("spawn"));
    let _ = step(&mut memo, 2, verdict(BlockId::new(Seq::new(1, 0))));
    assert_eq!(delta(&mut memo, 3, read("a")), Delta::Opened(1));
    assert!(
        burst(&memo.blocks()[0])
            .calls()
            .next()
            .unwrap()
            .effects()
            .is_empty()
    );
}

/// One argv that exits differently is two facts: dropping the failure as a
/// repeat of the success would hide it.
#[test]
fn a_command_repeated_to_another_status_is_kept() {
    use ral_core::fact::{AuditIo, Command, CommandOrigin};
    let run = |status| {
        observation(Observed::Command(Command::new(
            "make",
            [],
            status,
            CommandOrigin::External,
            AuditIo::default(),
            None,
        )))
    };
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, call("build"));
    assert_eq!(delta(&mut memo, 2, run(0)), Delta::Observed(0));
    assert_eq!(delta(&mut memo, 3, run(1)), Delta::Observed(0));
    assert_eq!(delta(&mut memo, 4, run(1)), Delta::Quiet);
}

/// A bare call owns nothing, so an effect after it stands alone rather than
/// joining a call before it.
#[test]
fn an_effect_after_a_bare_call_stands_alone() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, call("look"));
    let _ = step(
        &mut memo,
        2,
        ViewEvent::ToolCall {
            tool: "ral".into(),
            cmd: crate::record::INVALID_INPUT.into(),
            summary: None,
        },
    );
    assert_eq!(delta(&mut memo, 3, read("a")), Delta::Opened(1));
    assert_eq!(
        reads(burst(&memo.blocks()[0]).calls().next().unwrap()),
        Vec::<&str>::new()
    );
}

#[test]
fn a_failure_stands_until_a_record_grows_the_view_again() {
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, call("look at x"));
    let _ = step(&mut memo, 2, Forensic::Error { text: "e".into() });
    let _ = step(&mut memo, 3, verdict(BlockId::new(Seq::new(1, 0))));
    assert!(memo.failing(), "a verdict does not change it");
    let refused = ViewEvent::HarnessCall {
        verb: crate::record::EnquiryAction::Stop,
        subject: Some("bob".into()),
        outcome: Err("it has quiesced".into()),
    };
    let _ = step(&mut memo, 4, refused);
    assert!(!memo.failing(), "a refused act is not a failure");
    let _ = step(&mut memo, 5, Forensic::Error { text: "e".into() });
    let _ = step(&mut memo, 6, Forensic::Cancelled);
    assert!(!memo.failing(), "nor is a cancelled turn");
}

/// Its thoughts join the burst in hand; its prose and a notable stop open blocks.
#[test]
fn a_message_gives_its_thoughts_its_prose_and_its_stop() {
    let message = |parts: Vec<ContentPart>, reason: Option<&str>| Transcript::AssistantMessage {
        turn: 1,
        message: ChatMessage::assistant(parts),
        stop_reason: reason.map(Into::into),
        reply_author: None,
    };
    let thought = |text: &str| ContentPart::ReasoningContent(text.into());
    let prose = |text: &str| ContentPart::Text(text.into());
    let mut memo = Blocks::default();
    let _ = step(&mut memo, 1, call("look"));
    let said = message(
        vec![thought("one"), thought(" "), thought("two"), prose("so")],
        Some("refusal"),
    );
    assert_eq!(delta(&mut memo, 2, said), Delta::Opened(2));
    assert_eq!(
        burst(&memo.blocks()[0]).thinking().collect::<Vec<_>>(),
        ["one\n\ntwo"]
    );
    assert!(matches!(memo.blocks()[1].kind(), BlockKind::Answer { text } if text == "so"));
    assert_eq!(head(&memo.blocks()[2]), "turn stopped: refusal");
    let next = message(vec![thought("hm")], None);
    assert_eq!(delta(&mut memo, 3, next), Delta::Opened(1));
    let again = message(vec![thought("hm"), prose(" ")], None);
    assert_eq!(delta(&mut memo, 4, again), Delta::Joined);
    assert_eq!(delta(&mut memo, 5, message(Vec::new(), None)), Delta::Quiet);
}
