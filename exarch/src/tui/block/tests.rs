use super::*;
use crate::record::{Blocks, Display, Locus, Record, Recorded, Seq};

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
    let failure = crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Provider(
        crate::provider::ProviderError::Api {
            model: "test-model".into(),
            cause: crate::agent::testkit::service_response(429, detail),
        }
        .failure(),
    ));
    let reason = failure.to_string();
    let face = Face::aside(Chrome::Subagent {
        name: "credential-diagnostics".into(),
        outcome: Settlement::Failed { reason: failure },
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

    fn shape(&self) -> Shape<'_> {
        Shape::of(self.kind(), &self.face().gloss)
    }

    fn body(&self, width: u16, at: Detail, open: &str) -> Vec<Line<'static>> {
        self.shape().body(width, at, open)
    }

    fn dialable(&self, part: Part) -> bool {
        self.face().dialable(self.kind(), part)
    }
}

/// A payload cut to its column stays reachable whole through the dial.
#[test]
fn a_long_payload_returns_whole_on_the_dial() {
    let payload = "audit every unwrap() in exarch/src and report the ones that can \
        actually fire, with the file and line and a one-sentence argument for each";
    let block = Shown::of(
        vec![Display::HarnessCall {
            verb: "spawn".into(),
            subject: Some("hunter".into()),
            payload: payload.into(),
            failed: false,
        }],
        Gloss::Bare,
    );
    assert!(
        block.dialable(Part::Run),
        "the dial is what keeps the rest reachable"
    );

    let full: String = block
        .body(READ_W, Detail::Full, "")
        .iter()
        .map(|l| text::text(l).trim_start().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    for word in ["one-sentence", "argument", "for", "each"] {
        assert!(
            full.contains(word),
            "the whole payload returns on the dial: {full:?}"
        );
    }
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
    assert_eq!(
        group.face().rendered().len(),
        committed,
        "drawing the open line left the memo alone"
    );
    assert!(
        live.iter().any(|r| r.plain().contains("and a second")),
        "the open line reads where its part will hold it"
    );
}
