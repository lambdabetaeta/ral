use super::*;

/// A span wider than the budget breaks between characters, so no row runs
/// off the terminal and no character is clipped.
#[test]
fn over_wide_span_keeps_its_tail() {
    let src = format!("prose `{}` more", "a".repeat(200));
    let rows: Vec<String> = render_md(&src, 40, MD_INDENT, Fidelity::default())
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    for r in &rows {
        assert!(
            UnicodeWidthStr::width(r.as_str()) <= 40,
            "no row overruns the terminal: {r:?}"
        );
    }
    let kept: usize = rows.iter().map(|r| r.matches('a').count()).sum();
    assert_eq!(kept, 200, "every character survives: {rows:?}");
}
