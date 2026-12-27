use super::super::decode::value_to_card;
use super::super::diff::{Hunk, Row, Seg, Tag};
use super::*;
use crate::card::Role;

fn round_trip(card: &Card) -> Card {
    value_to_card(&encode_card(card)).expect("an encoded card decodes")
}

/// Every mark variant, each optional field present and then absent.
#[test]
fn round_trips_every_mark_with_optionals() {
    let full = Card(vec![
        Mark::Text {
            spans: vec![Span::new(Role::Strong, "edited "), Span::plain("x")],
        },
        Mark::Measure(Measure {
            label: "crates".into(),
            readout: Readout {
                value: 7,
                max: Some(12),
                unit: Some("kb".into()),
            },
        }),
        Mark::Fields {
            rows: vec![
                Field {
                    label: "tests".into(),
                    value: FieldVal::Inline(vec![Span::plain("42 passed")]),
                },
                Field {
                    label: "cov".into(),
                    value: FieldVal::Readout(Readout {
                        value: 3,
                        max: None,
                        unit: None,
                    }),
                },
            ],
        },
        Mark::Diff {
            path: "a.rs".into(),
            diff: Diff {
                hunks: vec![Hunk {
                    old: 7,
                    new: 9,
                    rows: vec![
                        Row {
                            tag: Tag::Del,
                            segs: vec![Seg {
                                emph: true,
                                text: "x".into(),
                            }],
                        },
                        Row {
                            tag: Tag::Add,
                            segs: vec![Seg::plain("y")],
                        },
                        Row {
                            tag: Tag::Context,
                            segs: vec![Seg::plain("z")],
                        },
                    ],
                }],
                added: 5,
                removed: 3,
            },
        },
        Mark::Raw {
            bytes: b"hi".to_vec(),
        },
    ]);
    let bare = Card(vec![
        Mark::Text {
            spans: vec![Span::plain("plain")],
        },
        Mark::Measure(Measure {
            label: "n".into(),
            readout: Readout {
                value: 1,
                max: None,
                unit: None,
            },
        }),
        Mark::Fields { rows: vec![] },
        Mark::Diff {
            path: "b.rs".into(),
            diff: Diff {
                hunks: vec![],
                added: 0,
                removed: 0,
            },
        },
        Mark::Raw { bytes: Vec::new() },
    ]);
    let value = |card: &Card| serde_json::to_value(card).unwrap();
    for card in [full, bare] {
        assert_eq!(value(&round_trip(&card)), value(&card));
    }
}

/// Sugar the decoder lifts — a bare string span, a `` `card `` whose
/// payload is one mark rather than a list, and a bare mark with no
/// `` `card `` wrapper at all — normalises on the first decode; encoding
/// and decoding again must agree with it. Covers every sugar arm in
/// `value_to_card`, not just the list-wrapped one.
#[test]
fn sugar_normalizes_through_a_round_trip() {
    let text_mark = tagged(
        "text",
        record(vec![("spans", list(vec![string("bare string span")]))]),
    );
    for sugared in [
        tagged("card", list(vec![text_mark.clone()])),
        tagged("card", text_mark.clone()),
        text_mark,
    ] {
        let first = value_to_card(&sugared).expect("sugar decodes");
        let second = round_trip(&first);
        assert_eq!(
            serde_json::to_value(&first).expect("first decode serialises"),
            serde_json::to_value(&second).expect("second decode serialises"),
        );
    }
}
