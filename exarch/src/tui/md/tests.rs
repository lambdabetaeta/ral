use super::*;

/// A span wider than the budget breaks between characters, so no row runs
/// off the terminal and no character is clipped.
#[test]
fn over_wide_span_keeps_its_tail() {
    let src = format!("prose `{}` more", "a".repeat(200));
    let rows: Vec<String> = render_md(&src, 40, MD_INDENT)
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    for r in &rows {
        assert!(cells(r) <= 40, "no row overruns the terminal: {r:?}");
    }
    let kept: usize = rows.iter().map(|r| r.matches('a').count()).sum();
    assert_eq!(kept, 200, "every character survives: {rows:?}");
}

#[test]
fn a_formula_that_cannot_be_set_is_shown_as_its_source() {
    let [deep, deeper] = [250, 100_000].map(|n| r"\hat".repeat(n));
    for latex in [
        r"\middle x",
        r"\left(a\middle b\right)",
        r"\frac",
        &deep,
        &deeper,
    ] {
        let shown = [format!("${latex}$"), format!("$${latex}$$")].map(|src| {
            let lines = render_md(&src, 80, MD_INDENT);
            let text: String = lines.iter().map(crate::tui::text::text).collect();
            text.replace(' ', "")
        });
        assert_eq!(shown, [(); 2].map(|()| latex.replace(' ', "")));
    }
}

#[test]
fn a_link_in_a_table_shows_its_address() {
    let src = "| of | at |\n|---|---|\n| **a** b | [manual](https://a.example) |";
    let shown = render_md(src, 80, MD_INDENT);
    let shown: Vec<_> = shown.iter().map(crate::tui::text::text).collect();
    assert!(
        shown[2].contains("│ a b │ manual (https://a.example) │"),
        "{shown:?}"
    );
}
