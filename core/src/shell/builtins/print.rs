//! Runtime value rendering with [`data::print`](crate::data::print).

use crate::data::print::{Printable, Shape};
use crate::shell::runtime::{Value, View};

impl Printable for Value {
    type Child<'a> = &'a Self;

    fn shape(&self) -> Shape<'_, Self> {
        let (labels, terminal) = self.peel_variants();
        if !labels.is_empty() {
            return Shape::Variant {
                labels: labels.into_iter().map(AsRef::as_ref).collect(),
                payload: (!terminal.is_unit()).then_some(terminal),
            };
        }
        match self.view() {
            View::Unit => Shape::Atom("()"),
            View::Bool(b) => Shape::Atom(if b { "true" } else { "false" }),
            View::Int(n) => Shape::Number(n.to_string()),
            View::Float(x) => Shape::Number(x.to_string()),
            View::String(s) => Shape::String(s.as_str()),
            View::Bytes(b) => Shape::Bytes(b),
            View::List(items) => Shape::List {
                len: items.len(),
                items: Box::new(items.iter()),
            },
            View::Map(pairs) => Shape::Map {
                len: pairs.len(),
                entries: Box::new(pairs.iter()),
            },
            View::Variant { .. } => unreachable!("consecutive tags were peeled above"),
            View::Thunk { .. } | View::Builtin(_) => Shape::Atom("<block>"),
            View::Handle(_) => Shape::Atom("<handle>"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::print::{PrintParams, pretty_print};

    const PARAMS: PrintParams = PrintParams {
        max_width: 80,
        max_string: 72,
        max_depth: 3,
        min_quote_hashes: 0,
        quote_bytes: false,
        max_bytes: 64 * 1024,
    };

    fn record(fields: &[(&str, Value)]) -> Value {
        Value::map(fields.iter().map(|(k, v)| ((*k).to_string(), v.clone())))
    }

    fn print(items: Vec<Value>) -> String {
        pretty_print(&Value::list(items), &PARAMS)
    }

    /// Records of one shape print as rows; keys that differ, a lone record
    /// and a cell that breaks a line keep the ordinary layout.
    #[test]
    fn only_uniform_records_print_as_rows() {
        let row =
            |id, title: &str| record(&[("id", Value::int(id)), ("title", Value::string(title))]);
        assert_eq!(
            print(vec![row(7, "build"), row(12, "lint the tree")]),
            "[\n  [id: $[7],  title: 'build'],\n  [id: $[12], title: 'lint the tree']\n]"
        );
        let one = |key, value| record(&[(key, value)]);
        let a = one("a", Value::int(1));
        assert_eq!(
            print(vec![a.clone(), one("b", Value::int(2))]),
            "[[a: $[1]], [b: $[2]]]"
        );
        assert_eq!(print(vec![a]), "[[a: $[1]]]");
        let s = |text: &str| one("s", Value::string(text));
        assert_eq!(
            print(vec![s("a\nb"), s("c")]),
            "[\n  [\n    s: 'a\nb'\n  ],\n  [s: 'c']\n]"
        );
        let tagged = || Value::variant("row", Some(row(7, "x")));
        let narrow = PrintParams {
            max_width: 24,
            ..PARAMS
        };
        assert_eq!(
            pretty_print(&Value::list(vec![tagged(), tagged()]), &narrow),
            "[\n  `row [id: $[7], title: 'x'],\n  `row [id: $[7], title: 'x']\n]"
        );
    }

    /// Tags cost no depth: a payload under many prints as it does under one.
    #[test]
    fn a_tag_prints_its_payload_and_a_unit_payload_not_at_all() {
        let seven = || Value::list(vec![Value::int(7)]);
        for (payload, full, shallow) in [
            (None, "`some", "`some"),
            (Some(Value::UNIT), "`some", "`some"),
            (Some(Value::int(7)), "`some $[7]", "`some $[7]"),
            (
                Some(Value::string("a#'b")),
                "`some ##'a#'b'##",
                "`some ##'a#'b'##",
            ),
            (Some(seven()), "`some [$[7]]", "`some [...1 item]"),
        ] {
            const TAGS: usize = 1_000;
            let some = Value::variant("some", payload);
            let deep = (0..TAGS).fold(some, |inner, _| Value::variant("outer", Some(inner)));
            let prefix = "`outer ".repeat(TAGS);
            assert_eq!(pretty_print(&deep, &PARAMS), format!("{prefix}{full}"));
            let shallowest = PrintParams {
                max_depth: 0,
                ..PARAMS
            };
            assert_eq!(
                pretty_print(&Value::list(vec![deep]), &shallowest),
                format!("[\n  {prefix}{shallow}\n]")
            );
        }
    }
}
