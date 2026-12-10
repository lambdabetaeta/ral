use super::*;

/// A line's text, styling dropped.
fn text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn reassembled_text_equals_input() {
    for src in [
        "let x = 'hi'",
        "let x = 'unterminated",
        "ls | filter { |f| $f }",
        "map [1, 2, 3] { |n| $n }\nlet y = `tag",
        "echo a # trailing comment",
    ] {
        let joined: Vec<String> = highlight_ral(src).iter().map(text).collect();
        assert_eq!(joined.join("\n"), src, "round-trip differs for {src:?}");
    }
}
