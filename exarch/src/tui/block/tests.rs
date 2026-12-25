use super::*;
use crate::card::Mark;
use crate::record::{AgentId, Blocks, Display, EnquiryAction, Locus, Record, Recorded, Seq};

#[test]
fn notification_text_shares_one_wrap_boundary() {
    let message = "A long notification whose final words must remain visible.";
    for chrome in [
        Chrome::Note(message.into()),
        Chrome::Error(message.into()),
        Chrome::Settled(vec![CardSpan::new(crate::card::Role::Muted, message)]),
        Chrome::Spawned(vec![CardSpan::new(crate::card::Role::Muted, message)]),
    ] {
        let lines = chrome.render(24);
        assert!(lines.iter().all(|line| line.width() <= 24));
        let text = lines.iter().map(text::text).collect::<Vec<_>>().join(" ");
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words(&text).ends_with(message), "{text}");
    }
}

#[test]
fn subagent_failure_wraps_at_each_width_without_losing_its_reason() {
    let detail = "The ChatGPT user has reached their Subscription Sharing usage limit. \
                  Try again after the limit resets or use an API key instead.";
    let failure = crate::provider::ProviderError::Api {
        model: "test-model".into(),
        cause: crate::agent::testkit::service_response(429, detail),
    }
    .to_cause();
    let reason = failure.to_string();
    let face = Face::aside(Chrome::Subagent {
        name: "credential-diagnostics".into(),
        outcome: Status::Failed(failure),
        elapsed: std::time::Duration::from_secs(161),
    });
    for width in [24, 48, 100, 160] {
        let (rows, _) = face.live(&BlockKind::Aside, width, AgentSlot(0), "");
        assert!(
            rows.iter()
                .all(|row| row.clone().into_line().width() <= usize::from(width))
        );
        let text: String = rows.iter().map(Row::plain).collect();
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert!(compact(&text).ends_with(&compact(&reason)), "{text}");
    }
}

/// The first block a fold makes of `records`, faced with `gloss`.
struct Shown(Blocks<Face>);

impl Shown {
    fn of(records: Vec<Display>, gloss: Gloss) -> Self {
        let mut fold = Blocks::new();
        for (i, record) in (1..).zip(records) {
            let _ = fold.step(&Recorded::new(
                AgentId::new(0),
                Locus::placeholder(Seq::new(i, 0)),
                0,
                Record::from(record),
            ));
        }
        if let Some((kind, face)) = fold.slot_mut(0) {
            *face = Face::new(kind, gloss, Detail::Full);
        }
        Self(fold)
    }

    fn kind(&self) -> &BlockKind {
        self.0.blocks()[0].kind()
    }

    fn face(&self) -> &Face {
        self.0.blocks()[0].slot()
    }
}

/// A payload cut to its column stays reachable whole through the dial.
#[test]
fn a_long_payload_returns_whole_on_the_dial() {
    let payload = "audit every unwrap() in exarch/src and report the ones that can \
        actually fire, with the file and line and a one-sentence argument for each";
    let block = Shown::of(
        vec![Display::HarnessCall {
            verb: EnquiryAction::Spawn,
            subject: Some("hunter".into()),
            payload: payload.into(),
            failed: false,
        }],
        Gloss::Bare,
    );
    assert!(block.face().dialable(block.kind(), Part::Run));
    let shape = Shape::of(block.kind(), &block.face().gloss);
    let full: String = (shape.body(READ_W, Detail::Full, "").iter())
        .map(text::text)
        .collect();
    let words: Vec<_> = full.split_whitespace().collect();
    assert!(words.ends_with(&["argument", "for", "each"]), "{full:?}");
}

#[test]
fn a_look_is_what_it_saw_then_the_whole_path_beneath() {
    let path = "/home/someone/.cache/exarch/scratch/run-c5353fce9c939630964047275be3cac8/tmp/a.jpg";
    for (failed, payload) in [
        (false, "image/jpeg, 619×495"),
        (true, "refused: grant does not allow read access"),
    ] {
        let block = Shown::of(
            vec![Display::HarnessCall {
                verb: EnquiryAction::Look,
                subject: Some(path.into()),
                payload: payload.into(),
                failed,
            }],
            Gloss::Bare,
        );
        let shape = Shape::of(block.kind(), &block.face().gloss);
        let rows = |width, at| -> Vec<String> {
            shape.body(width, at, "").iter().map(text::text).collect()
        };
        let head = format!("look [{payload}]");
        for at in [Detail::Summary, Detail::Full] {
            assert_eq!(rows(120, at), ["", &head, path]);
            let narrow = rows(60, at);
            assert_eq!((&narrow[1], narrow[2..].concat()), (&head, path.into()));
        }
    }
}

#[test]
fn a_refused_act_wears_the_error_mark() {
    for (failed, mark) in [(false, "↗ "), (true, "╳ ")] {
        let block = Shown::of(
            vec![Display::HarnessCall {
                verb: EnquiryAction::Stop,
                subject: Some("hunter".into()),
                payload: String::new(),
                failed,
            }],
            Gloss::Bare,
        );
        let (rows, _) = (block.face()).live(block.kind(), READ_W, AgentSlot(0), "");
        assert!(rows.iter().any(|row| row.gutter() == mark), "{rows:?}");
    }
}

#[test]
fn a_card_of_one_line_is_that_line_whole_and_unframed() {
    let line = "look refused: grant does not allow read access to a path past the width";
    let rows = |text: &str| -> String {
        let card = Card(vec![Mark::Text {
            spans: vec![CardSpan::new(crate::card::Role::Muted, text)],
        }]);
        let block = Shown::of(vec![Display::Card { card }], Gloss::Bare);
        let shape = Shape::of(block.kind(), &block.face().gloss);
        let body = shape.body(30, Detail::Full, "");
        body.iter().map(text::text).collect::<Vec<_>>().join(" ")
    };
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(words(&rows(line)), line);
    assert!(rows("two\nlines").contains('╭'));
}

/// An open line reads inside the part that will absorb it, and never
/// touches the memo — the record that completes it changes the text and
/// not the picture.
#[test]
fn an_open_line_reads_inside_the_part_it_joins() {
    let mut group = Shown::of(
        vec![Display::Thinking {
            text: "first thought\n".into(),
        }],
        Gloss::Burst {
            answer_chars: 0,
            floors: HashMap::new(),
        },
    );
    for (kind, rev, face) in group.0.slots_mut(0) {
        face.fill(kind, rev, READ_W, AgentSlot(0));
    }
    let committed = group.face().rendered().len();
    let (live, _) = group
        .face()
        .live(group.kind(), READ_W, AgentSlot(0), "and a second");
    assert_eq!(group.face().rendered().len(), committed);
    assert!(live.iter().any(|row| row.plain().contains("and a second")));
}
