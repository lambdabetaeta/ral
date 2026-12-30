//! A value as ral surface syntax: bracketed, text quote-fenced, a number
//! inside another value in its own `$[…]`.
//!
//! At the depth limit, children render shallowly; beneath them containers
//! render as counts. Long text retains both ends, and a spent byte
//! budget reports how many children were omitted.
//!
//! Two or more records with identical key order and single-line cells can
//! render as aligned rows that still parse as the same list; a cell wider than
//! the line aligns nothing.

use super::FOValue;
use crate::syntax::quote::{quote_label, quoted};
use crate::text::plural;
use crate::ty::TAG_PREFIX;
use std::cell::Cell;
use std::ops::Deref;

/// Tuning knobs for [`pretty_print`].
pub struct PrintParams {
    /// Char width above which a bracketed `List`/`Map` breaks across lines; the
    /// leading indent does not count toward it.
    pub max_width: usize,
    /// Elide the middle of a string or bytes past this many characters; `0`
    /// keeps them whole.
    pub max_string: usize,
    /// `List`/`Map` nesting depth past which a container renders its children
    /// in shallow form: keys and heads, and counts below them.
    pub max_depth: usize,
    /// Floor on the `#` fence count around a quoted string; `0` allows the
    /// minimal, possibly unfenced form.
    pub min_quote_hashes: usize,
    /// Whether to quote-fence lossy byte text.
    pub quote_bytes: bool,
    /// Byte budget for rendered children, excluding their enclosing layout.
    /// Each nonempty container still renders its first child; the rest may
    /// be replaced by `…N more`.
    pub max_bytes: usize,
}

/// What the printer reads of a value.
pub trait Printable {
    /// A child as its container hands it out, borrowed or built.
    type Child<'a>: Deref<Target = Self>
    where
        Self: 'a;

    fn shape(&self) -> Shape<'_, Self>;
}

/// A value's head, grouping consecutive tags before their nonvariant terminal.
pub enum Shape<'a, V: Printable + ?Sized + 'a> {
    String(&'a str),
    Bytes(&'a [u8]),
    List {
        len: usize,
        items: Box<dyn Iterator<Item = V::Child<'a>> + 'a>,
    },
    Map {
        len: usize,
        entries: Box<dyn Iterator<Item = (&'a str, V::Child<'a>)> + 'a>,
    },
    Variant {
        /// Nonempty consecutive tags; the payload, if any, is not a variant.
        labels: Vec<&'a str>,
        payload: Option<V::Child<'a>>,
    },
    Number(String),
    /// `()`, a Boolean, or a leaf that is not data.
    Atom(&'static str),
}

impl Printable for FOValue {
    type Child<'a> = &'a Self;

    fn shape(&self) -> Shape<'_, Self> {
        match self {
            Self::Unit => Shape::Atom("()"),
            Self::Bool { value } => Shape::Atom(if *value { "true" } else { "false" }),
            Self::Int { value } => Shape::Number(value.to_string()),
            Self::Float { value } => Shape::Number(value.to_string()),
            Self::String { value } => Shape::String(value),
            Self::Bytes { value } => Shape::Bytes(value),
            Self::List { items } => Shape::List {
                len: items.len(),
                items: Box::new(items.iter()),
            },
            Self::Map { entries } => Shape::Map {
                len: entries.len(),
                entries: Box::new(entries.iter().map(|(k, v)| (k.as_str(), v))),
            },
            Self::Variant { label, payload } => {
                let mut labels = vec![label.as_str()];
                let mut payload = payload.as_deref();
                while let Some(Self::Variant {
                    label,
                    payload: next,
                }) = payload
                {
                    labels.push(label.as_str());
                    payload = next.as_deref();
                }
                Shape::Variant {
                    labels,
                    payload: payload.filter(|payload| !matches!(payload, Self::Unit)),
                }
            }
        }
    }
}

/// Consecutive tags, space-separated: `` `a `b ``.
pub(crate) fn tag_run(labels: impl IntoIterator<Item = impl std::fmt::Display>) -> String {
    labels
        .into_iter()
        .map(|label| format!("{TAG_PREFIX}{label}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A number that stands alone is printed without its `$[…]`.
pub fn pretty_print<V: Printable + ?Sized>(val: &V, params: &PrintParams) -> String {
    match val.shape() {
        Shape::Number(text) => text,
        _ => full(val, 0, params, &Cell::new(params.max_bytes)),
    }
}

/// Expands containers. Other leaves use [`shallow`].
fn full<V: Printable + ?Sized>(
    val: &V,
    indent: usize,
    params: &PrintParams,
    budget: &Cell<usize>,
) -> String {
    match val.shape() {
        Shape::List { len, items } if len > 0 => {
            if len < 2 || indent >= params.max_depth {
                return list(len, items, indent, params, budget);
            }
            let items: Vec<_> = items.collect();
            rows::<V>(&items, indent, params, budget)
                .unwrap_or_else(|| list(len, items.iter().map(|v| &**v), indent, params, budget))
        }
        Shape::Map { len, entries } if len > 0 => {
            let (mut parts, more) = budgeted(len, entries, budget, String::len, |(k, v)| {
                format!(
                    "{}: {}",
                    quote_label(k, params.min_quote_hashes),
                    child(&*v, indent, params, budget)
                )
            });
            parts.extend(more);
            bracketed(&parts, indent, params)
        }
        Shape::Variant { labels, payload } => {
            variant(&labels, payload, |p| full(p, indent, params, budget))
        }
        _ => shallow(val, params),
    }
}

/// A list's children, bracketed, within `budget`.
fn list<V: Printable + ?Sized, C: Deref<Target = V>>(
    len: usize,
    items: impl Iterator<Item = C>,
    indent: usize,
    params: &PrintParams,
    budget: &Cell<usize>,
) -> String {
    let (mut parts, more) = budgeted(len, items, budget, String::len, |v| {
        child(&*v, indent, params, budget)
    });
    parts.extend(more);
    bracketed(&parts, indent, params)
}

/// The rows layout (see the module doc): `None` unless `items` are records
/// with one key sequence, rendered in full at this depth, and every cell stays
/// on one line.  A refused layout refunds what it charged.
fn rows<V: Printable + ?Sized>(
    items: &[V::Child<'_>],
    indent: usize,
    params: &PrintParams,
    budget: &Cell<usize>,
) -> Option<String> {
    if !matches!(items.first()?.shape(), Shape::Map { len, .. } if len > 0) {
        return None;
    }
    // Recreate entry views for comparison; retaining every row's cells here
    // would allocate for rows the rendering budget will never reach.
    if items
        .iter()
        .skip(1)
        .any(|v| match (items[0].shape(), v.shape()) {
            (Shape::Map { entries: first, .. }, Shape::Map { entries, .. }) => {
                !entries.map(|(k, _)| k).eq(first.map(|(k, _)| k))
            }
            _ => true,
        })
    {
        return None;
    }
    let before = budget.get();
    let (rows, more) = budgeted(
        items.len(),
        items.iter(),
        budget,
        |cells: &Vec<String>| cells.iter().map(String::len).sum(),
        |record| {
            let Shape::Map { entries, .. } = record.shape() else {
                unreachable!("rows have already been checked to be records");
            };
            entries
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        quote_label(k, params.min_quote_hashes),
                        child(&*v, indent + 1, params, budget)
                    )
                })
                .collect()
        },
    );
    if rows.iter().flatten().any(|cell| cell.contains('\n')) {
        budget.set(before);
        return None;
    }
    let widths: Vec<usize> = (0..rows[0].len())
        .map(|j| {
            let cells = rows.iter().map(|r| r[j].chars().count());
            cells.filter(|w| *w <= params.max_width).max().unwrap_or(0)
        })
        .collect();
    let mut lines: Vec<String> = rows
        .iter()
        .map(|cells| {
            let (last, init) = cells.split_last().expect("a record has a key");
            let padded: Vec<String> = init
                .iter()
                .zip(&widths)
                .map(|(cell, &w)| format!("{:<1$}", format!("{cell},"), w + 1))
                .chain([last.clone()])
                .collect();
            format!("[{}]", padded.join(" "))
        })
        .collect();
    lines.extend(more);
    Some(stacked(&lines, indent))
}

/// A container's child: full one level deeper, or shallow once `max_depth` is
/// reached. The summary a depth-limited container gives is therefore its
/// children's keys and heads, and only what lies beneath them collapses.
fn child<V: Printable + ?Sized>(
    val: &V,
    indent: usize,
    params: &PrintParams,
    budget: &Cell<usize>,
) -> String {
    if indent >= params.max_depth {
        shallow(val, params)
    } else {
        full(val, indent + 1, params, budget)
    }
}

/// The floor: scalars whole, a string cut to its head and tail, a container
/// to its cardinality. Grouped tags render their nonvariant terminal once.
fn shallow<V: Printable + ?Sized>(val: &V, params: &PrintParams) -> String {
    match val.shape() {
        Shape::String(s) => quoted(&elide(s, params.max_string), params.min_quote_hashes),
        Shape::Bytes(b) if params.quote_bytes => quoted(
            &elide(&String::from_utf8_lossy(b), params.max_string),
            params.min_quote_hashes,
        ),
        Shape::Bytes(b) => elide(&String::from_utf8_lossy(b), params.max_string),
        Shape::List { len: 0, .. } => "[]".into(),
        Shape::List { len, .. } => format!("[...{}]", plural(len, "item")),
        Shape::Map { len: 0, .. } => "[:]".into(),
        Shape::Map { len, .. } => format!("[:...{}]", plural(len, "pair")),
        Shape::Variant { labels, payload } => variant(&labels, payload, |p| shallow(p, params)),
        Shape::Number(text) => format!("$[{text}]"),
        Shape::Atom(text) => text.into(),
    }
}

fn variant<V: ?Sized, C: Deref<Target = V>>(
    labels: &[&str],
    payload: Option<C>,
    render: impl FnOnce(&V) -> String,
) -> String {
    let mut text = tag_run(labels);
    if let Some(p) = payload {
        text.push(' ');
        text.push_str(&render(&p));
    }
    text
}

/// Always render the first child, then stop at budget exhaustion with an
/// omission count. Charge each part against the pre-render budget to avoid
/// double-counting its descendants.
fn budgeted<T, P>(
    count: usize,
    items: impl Iterator<Item = T>,
    budget: &Cell<usize>,
    size: impl Fn(&P) -> usize,
    mut render: impl FnMut(T) -> P,
) -> (Vec<P>, Option<String>) {
    let mut parts = Vec::with_capacity(count);
    for (i, item) in items.enumerate() {
        if i > 0 && budget.get() == 0 {
            return (parts, Some(format!("…{} more", count - i)));
        }
        let before = budget.get();
        let part = render(item);
        budget.set(before.saturating_sub(size(&part)));
        parts.push(part);
    }
    (parts, None)
}

/// Split the character budget between the head and tail, stopping each at its
/// first newline, final ones aside. Keep `s` whole if `budget` is zero or holds
/// it, or the replacement with its marker would not shorten it.
fn elide(s: &str, budget: usize) -> String {
    let total = s.chars().count();
    if budget == 0 || total <= budget {
        return s.to_string();
    }
    let head_budget = budget / 2;
    let tail_budget = budget - head_budget;
    let head: String = s
        .chars()
        .take_while(|&c| c != '\n')
        .take(head_budget)
        .collect();
    let tail: String = {
        // From what the head left, so that no character shows twice.
        let rev: String = s[head.len()..]
            .trim_end_matches(['\r', '\n'])
            .chars()
            .rev()
            .take_while(|&c| c != '\n')
            .take(tail_budget)
            .collect();
        rev.chars().rev().collect()
    };
    let elided = total
        .saturating_sub(head.chars().count())
        .saturating_sub(tail.chars().count());
    let marked = format!("{head} […elided {elided} characters…] {tail}");
    if marked.chars().count() < total {
        marked
    } else {
        s.to_string()
    }
}

fn bracketed(parts: &[String], indent: usize, params: &PrintParams) -> String {
    let inline = format!("[{}]", parts.join(", "));
    if inline.chars().count() <= params.max_width && !inline.contains('\n') {
        return inline;
    }
    stacked(parts, indent)
}

/// One part per line, a level deeper than the brackets.
fn stacked(parts: &[String], indent: usize) -> String {
    let pad = "  ".repeat(indent + 1);
    let end_pad = "  ".repeat(indent);
    format!("[\n{pad}{}\n{end_pad}]", parts.join(&format!(",\n{pad}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn params() -> PrintParams {
        PrintParams {
            max_width: 80,
            max_string: 4,
            max_depth: 3,
            min_quote_hashes: 0,
            quote_bytes: false,
            max_bytes: 64 * 1024,
        }
    }

    fn int(value: i64) -> FOValue {
        FOValue::Int { value }
    }

    fn string(value: &str) -> FOValue {
        FOValue::String {
            value: value.into(),
        }
    }

    fn list(items: Vec<FOValue>) -> FOValue {
        FOValue::List {
            items: items.into(),
        }
    }

    fn map(entries: Vec<(&str, FOValue)>) -> FOValue {
        FOValue::Map {
            entries: entries.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        }
    }

    fn tag(label: &str, payload: Option<FOValue>) -> FOValue {
        FOValue::Variant {
            label: label.into(),
            payload: payload.map(FOValue::into),
        }
    }

    #[test]
    fn an_elided_string_repeats_nothing() {
        let tail_of_newlines = format!("abc{}", "\n".repeat(100));
        assert_eq!(
            elide(&tail_of_newlines, 8),
            "abc […elided 100 characters…] "
        );
    }

    #[test]
    fn a_cell_wider_than_the_line_aligns_nothing() {
        let row = |a: &str| map(vec![("a", string(a)), ("b", int(1))]);
        let long = "x".repeat(1000);
        let whole = PrintParams {
            max_string: 0,
            ..params()
        };
        let table = pretty_print(&list(vec![row(&long), row("y"), row("yyyy")]), &whole);
        let lines: Vec<_> = table.lines().collect();
        assert_eq!(lines[2].find("b:"), lines[3].find("b:"), "{table}");
        assert!(lines[2..].iter().all(|line| line.len() <= 80), "{table}");
    }

    #[test]
    fn variants_keep_optional_payloads_in_full_and_shallow_forms() {
        for (payload, full, shallow_text) in [
            (None, "`tag", "`tag"),
            (Some(FOValue::Unit), "`tag", "`tag"),
            (Some(string("a#'b")), "`tag ##'a#'b'##", "`tag ##'a#'b'##"),
            (Some(list(vec![int(7)])), "`tag [$[7]]", "`tag [...1 item]"),
        ] {
            for depth in [0, 10_000] {
                let value = tag("tag", payload.clone());
                let value = (0..depth).fold(value, |inner, _| tag("outer", Some(inner)));
                let prefix = "`outer ".repeat(depth);
                let printed = pretty_print(&value, &params());
                assert_eq!(printed, format!("{prefix}{full}"));
                let printed = shallow(&value, &params());
                assert_eq!(printed, format!("{prefix}{shallow_text}"));
            }
        }
    }

    #[test]
    fn long_text_keeps_both_ends_whatever_its_type() {
        let ends = "a".repeat(36);
        let cut = |n| format!("{ends} […elided {n} characters…] {ends}");
        let fits = format!("{}\n", "a".repeat(71));
        let (long, line) = ("a".repeat(200), format!("{}\n", "a".repeat(200)));
        for (quote_bytes, q) in [(false, ""), (true, "'")] {
            let params = PrintParams {
                max_string: 72,
                quote_bytes,
                ..params()
            };
            for (text, shown) in [(&fits, fits.clone()), (&long, cut(128)), (&line, cut(129))] {
                let bytes = FOValue::Bytes {
                    value: text.as_bytes().to_vec(),
                };
                for (value, shown) in [
                    (string(text), format!("'{shown}'")),
                    (bytes, format!("{q}{shown}{q}")),
                ] {
                    let tagged = tag("t", Some(value.clone()));
                    assert_eq!(pretty_print(&tagged, &params), format!("`t {shown}"));
                    let nested = pretty_print(&list(vec![value]), &params);
                    assert_eq!(nested, format!("[\n  {shown}\n]"));
                }
            }
        }
    }

    #[test]
    fn labels_are_quoted_not_elided_and_keep_the_layouts() {
        let long = "x y".repeat(20);
        let printed = pretty_print(&map(vec![(&long, int(1))]), &params());
        assert_eq!(printed, format!("['{long}': $[1]]"));
        let row = |n| map(vec![("x: 1, y", int(n)), ("z", int(2))]);
        assert_eq!(
            pretty_print(&row(1), &params()),
            "['x: 1, y': $[1], z: $[2]]"
        );
        assert_eq!(
            pretty_print(&list(vec![row(1), row(12)]), &params()),
            "[\n  ['x: 1, y': $[1],  z: $[2]],\n  ['x: 1, y': $[12], z: $[2]]\n]"
        );
        let floored = PrintParams {
            min_quote_hashes: 2,
            ..params()
        };
        assert_eq!(
            pretty_print(&map(vec![("a.b", int(1))]), &floored),
            "[##'a.b'##: $[1]]"
        );
    }

    /// A map of `cells` ones, or a one, that counts its living views.
    struct Counted {
        cells: usize,
        live: Rc<()>,
        peak: Rc<Cell<usize>>,
    }

    impl Printable for Counted {
        type Child<'a> = Box<Self>;

        fn shape(&self) -> Shape<'_, Self> {
            if self.cells == 0 {
                return Shape::Atom("1");
            }
            let entries = ["a", "b", "c", "d"].into_iter().map(|key| {
                let child = Self {
                    cells: 0,
                    live: Rc::clone(&self.live),
                    peak: Rc::clone(&self.peak),
                };
                let live = Rc::strong_count(&self.live);
                self.peak.set(self.peak.get().max(live));
                (key, Box::new(child))
            });
            Shape::Map {
                len: self.cells,
                entries: Box::new(entries),
            }
        }
    }

    #[test]
    fn rows_past_the_budget_hold_no_views_of_their_cells() {
        const ROWS: usize = 128;
        let (live, peak) = (Rc::new(()), Rc::new(Cell::new(0)));
        let row = |_| {
            Box::new(Counted {
                cells: 4,
                live: Rc::clone(&live),
                peak: Rc::clone(&peak),
            })
        };
        let items: Vec<_> = (0..ROWS).map(row).collect();
        let params = PrintParams {
            max_depth: 1,
            ..params()
        };
        let budget = Cell::new(1);
        assert_eq!(
            rows::<Counted>(&items, 0, &params, &budget).expect("uniform records form rows"),
            "[\n  [a: 1, b: 1, c: 1, d: 1],\n  …127 more\n]"
        );
        assert_eq!(budget.get(), 0);
        let cells = peak.get() - ROWS - 1;
        assert!(cells <= 2, "{cells} cell views lived at once");
    }

    /// Whatever text it holds as a string or a key, and in a table's rows too.
    #[test]
    fn a_printed_value_pastes_back_as_itself() {
        let mut shell = crate::test_helper::core_shell();
        let long = format!("unsafe key {} tail", "x".repeat(100));
        for text in [
            "",
            "x: 1, y",
            "a,b",
            "a.b",
            "path/to/key",
            "1",
            "-1",
            "true",
            "if",
            "a-b_c",
            "_",
            "é",
            "#comment",
            "...",
            "$key",
            "~/key",
            "~\u{202A}$x!\"",
            "\u{2066}it's\u{2069}",
            "a\u{202E}b",
            "a\u{1}b\n\t\0\u{7f}",
            "a#'b",
            "a'#b#'c",
            &long,
        ] {
            let row = |n| map(vec![(text, int(n))]);
            let value = map(vec![
                ("table", list(vec![row(1), row(12)])),
                ("tag", tag("some", Some(string(text)))),
            ]);
            for min_quote_hashes in [0, 2] {
                let params = PrintParams {
                    max_string: usize::MAX,
                    min_quote_hashes,
                    ..params()
                };
                let printed = pretty_print(&value, &params);
                let source = format!("return {printed}");
                let back = crate::shell::evaluator::run_source(&source, &mut shell)
                    .unwrap_or_else(|_| panic!("{printed:?} runs"));
                assert_eq!(FOValue::try_from(&back).unwrap(), value, "{printed:?}");
            }
        }
    }

    /// A search per candidate width would take hours.
    #[test]
    fn a_long_fence_prints_in_linear_time() {
        let value = string(&format!("'{}", "#".repeat(1 << 20)));
        let fence = "#".repeat((1 << 20) + 1);
        let whole = PrintParams {
            max_string: 0,
            ..params()
        };
        let printed = pretty_print(&tag("some", Some(value)), &whole);
        assert!(printed.ends_with(&format!("'{fence}")));
    }

    #[test]
    fn shallow_counts_agree_in_number() {
        let items = |n| list((0..n).map(int).collect());
        let pairs = |n| map(["a", "b"][..n].iter().map(|key| (*key, int(1))).collect());
        for (value, text) in [
            (items(0), "[]"),
            (items(1), "[...1 item]"),
            (items(2), "[...2 items]"),
            (pairs(0), "[:]"),
            (pairs(1), "[:...1 pair]"),
            (pairs(2), "[:...2 pairs]"),
        ] {
            assert_eq!(shallow(&value, &params()), text);
        }
    }
}
