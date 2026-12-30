use super::*;
use ratatui::{buffer::Buffer, layout::Rect};

#[test]
fn the_active_span_survives_a_width_too_small_for_it() {
    let spans: Vec<_> = ["[a]", "[b]", "[c]", "[d]", "[e]"].map(Span::raw).into();
    let shown: String = window_around(&spans, 2, 2, Style::default())
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(shown.contains("[c]"), "{shown:?}");
}

/// The leading blanks of a line are its indentation, whichever span holds them.
#[test]
fn a_folded_line_keeps_its_indentation() {
    let folded = |spans: &[&str]| -> Vec<String> {
        let line = spans.iter().map(|s| Span::raw(s.to_string())).collect();
        wrap_line(&line, 10).iter().map(text).collect()
    };
    let rows = ["  return a", "  + 👩‍💻👩‍💻 b"];
    assert_eq!(folded(&["  return a + 👩‍💻👩‍💻 b"]), rows);
    assert_eq!(folded(&["  ", "return a + 👩‍💻👩‍💻 b"]), rows);
    assert_eq!(folded(&["      ab cdef"]), ["      ab", "     cdef"]);
}

#[test]
fn a_control_is_spelled_out_but_for_a_line_ending() {
    let laid = |held: &'static str| text(&wrap_line(&Line::raw(held), 40)[0]);
    assert_eq!(laid("a\u{1b}b\r"), "a\\u{1B}b");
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

/// The painter's own count, which a string's width is not where letters join.
#[test]
fn a_text_measures_what_is_painted() {
    for held in ["abc de", "لا إله إلا", "ｶﾞｷﾞ ﾊﾟ", "🇬🇷 界", "e\u{301} x"]
    {
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        let (end, _) = buf.set_line(0, 0, &Line::raw(held), 40);
        assert_eq!(cells(held), usize::from(end), "{held}");
        for width in 4..12 {
            for row in wrap_line(&Line::raw(held), width) {
                assert!(span_run_width(&row.spans) <= width, "{held} at {width}");
            }
        }
    }
}
