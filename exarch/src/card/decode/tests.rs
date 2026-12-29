use super::super::encode::encode_edit;
use super::super::testkit::{card_value, int, list, map_value, s, variant};
use super::super::value::text_for_number;
use super::*;

fn mark(label: &str, fields: Vec<(&str, FOValue)>) -> FOValue {
    variant(label, map_value(fields))
}
/// The record shape [`decode_row`] lifts back into a [`Row`].
fn seg_row(tag: &str, text: &str) -> FOValue {
    map_value(vec![
        ("tag", s(tag)),
        ("segs", list(vec![map_value(vec![("text", s(text))])])),
    ])
}

#[test]
fn drops_non_card_but_lifts_bare_mark() {
    assert!(value_to_card(&s("nope")).is_none());
    assert!(
        value_to_card(&variant("bogus", map_value(vec![]))).is_none(),
        "an unknown top-level variant is not a card"
    );
    let bare = mark("diff", vec![("path", s("a.rs"))]);
    let Card(marks) = value_to_card(&bare).expect("a bare diff lifts");
    assert_eq!(marks.len(), 1);
    assert!(matches!(&marks[0], Mark::Diff { .. }));
}

/// The sibling marks of an unknown one still render.
#[test]
fn unknown_mark_degrades_to_plain_text() {
    let v = card_value(vec![
        mark("text", vec![("spans", list(vec![]))]),
        mark("wormhole", vec![("x", int(1))]),
    ]);
    let Card(marks) = value_to_card(&v).expect("card decodes");
    assert_eq!(marks.len(), 2);
    assert!(matches!(&marks[1], Mark::Text { .. }), "unknown → text");
}

/// The one mark of a decoded one-mark card.
fn only(mark: FOValue) -> Mark {
    let Card(mut marks) = value_to_card(&card_value(vec![mark])).expect("a card decodes");
    assert_eq!(marks.len(), 1);
    marks.remove(0)
}

fn bytes_of(bytes: FOValue) -> Vec<u8> {
    match only(mark("raw", vec![("bytes", bytes)])) {
        Mark::Raw { bytes } => bytes,
        other => panic!("not a raw mark: {other:?}"),
    }
}

/// A list entry that is no byte is dropped, not wrapped.
#[test]
fn raw_bytes_read_from_bytes_a_string_or_a_list_of_bytes() {
    let value = vec![0xff, 1];
    assert_eq!(bytes_of(FOValue::Bytes { value }), [0xff, 1]);
    assert_eq!(bytes_of(s("hi")), b"hi");
    let items = vec![int(1), int(256), int(-1), s("x"), int(255)];
    assert_eq!(bytes_of(list(items)), [1, 255]);
    assert_eq!(bytes_of(int(7)), b"");
}

/// A text that is no string is printed, not left blank.
#[test]
fn a_text_of_another_shape_is_shown() {
    let span = map_value(vec![("text", int(7))]);
    let Mark::Text { spans } = only(mark("text", vec![("spans", list(vec![span]))])) else {
        panic!("a text mark");
    };
    assert!(matches!(spans.as_slice(), [Span { text, .. }] if text == "7"));
}

fn measure_of(fields: Vec<(&str, FOValue)>) -> Mark {
    only(mark("measure", fields))
}

#[test]
fn a_measure_without_a_value_degrades_to_plain_text() {
    let Mark::Text { spans } = measure_of(vec![("label", s("n"))]) else {
        panic!("a readout needs its value");
    };
    assert!(matches!(spans.as_slice(), [Span { role: None, text }] if text == "measure"));
}

#[test]
fn a_magnitude_clamps_into_u32() {
    let value = |n| match measure_of(vec![("value", int(n))]) {
        Mark::Measure(m) => m.readout.value,
        other => panic!("not a measure: {other:?}"),
    };
    assert_eq!(value(-5), 0);
    assert_eq!(value(i64::from(u32::MAX) + 1), u32::MAX);
}

fn row_value(fields: Vec<(&str, FOValue)>) -> FieldVal {
    let row = map_value(fields);
    match only(mark("fields", vec![("rows", list(vec![row]))])) {
        Mark::Fields { mut rows } => rows.remove(0).value,
        other => panic!("not a fields mark: {other:?}"),
    }
}

#[test]
fn a_nested_measure_is_a_readout_only_with_its_value() {
    let nested = |fields| row_value(vec![("value", variant("measure", map_value(fields)))]);
    let FieldVal::Readout(readout) = nested(vec![("value", int(3)), ("max", int(5))]) else {
        panic!("a nested measure is a readout");
    };
    assert_eq!((readout.value, readout.max), (3, Some(5)));
    let bare = nested(vec![("max", int(5))]);
    assert!(matches!(bare, FieldVal::Inline(spans) if spans.is_empty()));
}

/// Only a number field refuses text; a row's plain-string `value` is a span.
#[test]
fn text_is_refused_only_where_a_number_is_wanted() {
    let measure = mark("measure", vec![("value", s("7"))]);
    assert_eq!(text_for_number(&measure), Some("value"));
    let readout = variant("measure", map_value(vec![("max", s("2"))]));
    let row = |value| {
        mark(
            "fields",
            vec![("rows", list(vec![map_value(vec![("value", value)])]))],
        )
    };
    assert_eq!(
        text_for_number(&card_value(vec![row(readout)])),
        Some("max")
    );
    assert_eq!(text_for_number(&row(s("7"))), None);
    let hunk = map_value(vec![("old", s("1"))]);
    let edit = mark("edit", vec![("hunks", list(vec![hunk]))]);
    assert_eq!(text_for_number(&edit), Some("old"));
}

#[test]
fn a_string_span_is_plain_and_an_unknown_role_is_dropped() {
    let spans = list(vec![
        s("bare"),
        map_value(vec![("role", s("chartreuse")), ("text", s("odd"))]),
    ]);
    let Mark::Text { spans } = only(mark("text", vec![("spans", spans)])) else {
        panic!("a text mark");
    };
    let read: Vec<_> = spans.iter().map(|span| (span.role, &*span.text)).collect();
    assert_eq!(read, [(None, "bare"), (None, "odd")]);
}

#[test]
fn an_unknown_row_tag_degrades_to_context() {
    let hunk = map_value(vec![(
        "rows",
        list(vec![
            seg_row("bogus", "a"),
            map_value(vec![]),
            seg_row("add", "b"),
        ]),
    )]);
    let Mark::Diff { diff, .. } = only(mark(
        "diff",
        vec![("path", s("a.rs")), ("hunks", list(vec![hunk]))],
    )) else {
        panic!("a diff mark");
    };
    let tags: Vec<Tag> = diff.hunks[0].rows.iter().map(|row| row.tag).collect();
    assert_eq!(tags, [Tag::Context, Tag::Context, Tag::Add]);
}

fn an_edit() -> Diff {
    Diff::between("a\nb\n", "a\nc\nd\n")
}

#[test]
fn an_edit_round_trips_as_a_committed_change() {
    let diff = an_edit();
    let change = value_to_edit(&encode_edit("a.rs", &diff)).expect("an edit decodes");
    let got = change.diff.expect("an edit carries its diff");
    assert_eq!(change.path, "a.rs");
    assert_eq!(change.outcome, WriteOutcome::Committed);
    assert_eq!((got.added, got.removed), (diff.added, diff.removed));
    assert_eq!(got.hunks.len(), diff.hunks.len());
    let rows = |d: &Diff| {
        d.hunks
            .iter()
            .flat_map(|h| h.rows.iter().map(Row::text))
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&got), rows(&diff));
}

/// A count is at least the changed rows a diff keeps; absent, it is exactly them.
#[test]
fn a_diff_counts_at_least_the_rows_it_keeps() {
    let counted = |counts: Vec<(&str, FOValue)>| {
        let rows = list(vec![
            seg_row("add", "a"),
            seg_row("del", "b"),
            seg_row("context", "c"),
        ]);
        let hunks = list(vec![map_value(vec![("rows", rows)])]);
        let fields = [vec![("path", s("a.rs")), ("hunks", hunks)], counts].concat();
        let Mark::Diff { diff, .. } = only(mark("diff", fields)) else {
            panic!("a diff mark");
        };
        (diff.added, diff.removed)
    };
    assert_eq!(counted(vec![]), (1, 1));
    assert_eq!(
        counted(vec![("added", int(40)), ("removed", int(0))]),
        (40, 1)
    );
}

#[test]
fn an_edit_needs_its_path_alone() {
    let diff = an_edit();
    let FOValue::Variant { payload, .. } = encode_edit("a.rs", &diff) else {
        unreachable!("an edit is a variant")
    };
    let record = *payload.expect("an edit carries a record").into_inner();
    assert!(value_to_edit(&variant("card", record.clone())).is_none());
    assert!(value_to_edit(&s("edit")).is_none());
    let without = |missing: &str| {
        let FOValue::Map { entries } = record.clone() else {
            unreachable!("an edit's payload is a record")
        };
        let entries = entries.into_iter().filter(|(k, _)| k != missing).collect();
        value_to_edit(&variant("edit", FOValue::Map { entries }))
    };
    assert!(without("path").is_none(), "an edit without its path");
    let uncounted = without("added")
        .and_then(|change| change.diff)
        .expect("an edit without its counts");
    assert_eq!((uncounted.added, uncounted.removed), (2, diff.removed));
}
