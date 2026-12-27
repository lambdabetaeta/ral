use super::*;

#[test]
fn the_active_span_survives_a_width_too_small_for_it() {
    let spans: Vec<_> = ["[a]", "[b]", "[c]", "[d]", "[e]"].map(Span::raw).into();
    let shown: String = window_around(&spans, 2, 2, Style::default())
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(shown.contains("[c]"), "{shown:?}");
}

/// What is cut is a prefix and an `…`, at every width, to nothing at none.
#[test]
fn a_truncation_is_a_prefix_that_fits() {
    let spans = ["a界", "b"].map(Span::raw);
    let shown = |width| -> String {
        let cut = truncate_spans(&spans, width);
        cut.into_iter().map(|s| s.content).collect()
    };
    assert_eq!([0, 1, 2, 3, 4].map(shown), ["", "…", "a…", "a…", "a界b"]);
}
