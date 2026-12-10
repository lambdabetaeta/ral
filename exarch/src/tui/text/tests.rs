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
