use super::super::testkit::{card_value, int, list, map_value, s, variant};
use super::*;
use crate::card::{Field, FieldVal, Hunk, Role, Row, Seg, Tag};

fn mark(label: &str, fields: Vec<(&str, FOValue)>) -> FOValue {
    variant(label, map_value(fields))
}

fn refusal(v: &FOValue) -> String {
    fault(v).expect("a refusal").to_string()
}

fn every_mark(max: Option<i64>, unit: Option<&str>) -> Card {
    let readout = Readout {
        value: 7,
        max,
        unit: unit.map(str::to_owned),
    };
    let row = |label: &str, value| Field {
        label: label.into(),
        value,
    };
    let rows = [Tag::Del, Tag::Add, Tag::Context].map(|tag| Row {
        tag,
        segs: vec![Seg::plain("x")],
    });
    Card(vec![
        Mark::Text {
            spans: vec![Span::new(Role::Strong, "edited "), Span::plain("x")],
        },
        Mark::Measure(Measure {
            label: "crates".into(),
            readout: readout.clone(),
        }),
        Mark::Fields {
            rows: vec![
                row("tests", FieldVal::inline(vec![Span::plain("42 passed")])),
                row("cov", FieldVal::Readout(readout)),
            ],
        },
        Mark::Diff(FileDiff {
            path: "a.rs".into(),
            diff: Diff {
                hunks: vec![Hunk {
                    old: 7,
                    new: 9,
                    rows: rows.into(),
                }],
                added: 5,
                removed: 3,
            },
        }),
        Mark::Raw {
            bytes: RawBytes(b"hi".to_vec()),
        },
    ])
}

#[test]
fn every_mark_reads_back_as_written() {
    for card in [
        every_mark(Some(5_000_000_000), Some("bytes")),
        every_mark(None, None),
    ] {
        assert_eq!(Card::decode(&card.clone().encode()), Ok(card));
    }
}

#[test]
fn one_mark_alone_is_a_card() {
    let text = Mark::Text {
        spans: vec![Span::plain("x")],
    };
    let bare = text.clone().encode();
    for sugared in [variant("card", bare.clone()), bare] {
        assert_eq!(Card::decode(&sugared), Ok(Card(vec![text.clone()])));
    }
}

#[test]
fn a_value_that_claims_no_card_is_not_read() {
    for v in [s("nope"), variant("bogus", map_value(vec![])), int(1)] {
        assert_eq!(Card::read(&v), None);
        assert_eq!(fault(&v), None);
    }
}

#[test]
fn a_wrong_part_is_refused_by_name() {
    let span = |fields| mark("text", vec![("spans", list(vec![map_value(fields)]))]);
    let strong = variant("chartreuse", FOValue::Unit);
    let nested = map_value(vec![("label", s("n")), ("value", int(1))]);
    let row = map_value(vec![
        ("label", s("r")),
        ("value", variant("measure", nested)),
    ]);
    for (wrong, names) in [
        (card_value(vec![mark("wormhole", vec![])]), "wormhole"),
        (span(vec![("text", s("x"))]), "role"),
        (span(vec![("role", strong), ("text", s("x"))]), "chartreuse"),
        (mark("fields", vec![("rows", list(vec![row]))]), "label"),
        (mark("measure", vec![("label", s("n"))]), "value"),
        (mark("measure", vec![("lable", s("n"))]), "label"),
        (mark("raw", vec![("bytes", list(vec![int(256)]))]), "bytes"),
        (variant("measure", int(1)), "label"),
        (variant("diff", int(1)), "path"),
        (mark("edit", vec![("path", s("a"))]), "hunks"),
    ] {
        let said = refusal(&wrong);
        assert!(said.contains(names), "{names}: {said}");
    }
}

#[test]
fn text_where_a_number_belongs_has_its_own_words() {
    let readout = variant("measure", map_value(vec![("value", s("2"))]));
    let row = map_value(vec![("label", s("r")), ("value", readout)]);
    let measure = mark("measure", vec![("label", s("n")), ("value", s("7"))]);
    for v in [
        measure,
        card_value(vec![mark("fields", vec![("rows", list(vec![row]))])]),
    ] {
        assert_eq!(
            fault(&v),
            Some(refused(CardFailure::TextForNumber("value".into())))
        );
    }
}

#[test]
fn an_empty_card_is_surfaced_but_is_no_pin() {
    let empty = card_value(vec![]);
    assert_eq!(fault(&empty), None);
    assert_eq!(Card::decode(&empty), Err(refused(CardFailure::Empty)));
}

#[test]
fn raw_bytes_read_from_bytes_a_string_or_a_list() {
    let value = vec![0xff, 1];
    let read = |v| RawBytes::decode(&v).map(|b| b.0);
    assert_eq!(read(FOValue::Bytes { value }), Ok(vec![0xff, 1]));
    assert_eq!(read(s("hi")), Ok(b"hi".to_vec()));
    assert_eq!(read(list(vec![int(1), int(255)])), Ok(vec![1, 255]));
}

#[test]
fn a_diff_counts_at_least_the_rows_it_keeps() {
    let Mark::Diff(mut file) = every_mark(None, None).0.swap_remove(3) else {
        panic!("a diff mark");
    };
    let hunks = file.diff.hunks.clone().encode();
    let uncounted = map_value(vec![("path", s("a.rs")), ("hunks", hunks)]);
    (file.diff.added, file.diff.removed) = (40, 0);
    for (written, counts) in [(file.encode(), (40, 1)), (uncounted, (1, 1))] {
        let read = FileDiff::decode(&written).expect("a diff").diff;
        assert_eq!((read.added, read.removed), counts);
    }
}
