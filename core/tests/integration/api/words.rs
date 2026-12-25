//! A plain word is its own text, and what the printer writes reads back.

use crate::common::top_level;
use fastrand::Rng;
use ral_core::Value;
use ral_core::data::Finite;
use ral_core::data::print::{PrintParams, pretty_print};
use ral_core::test_helper::fresh_shell;

/// `W` reaches a program as `'W'` does, written in place, bound or in a list.
#[cfg(unix)]
#[test]
fn a_plain_word_is_its_quoted_text() {
    let mut shell = fresh_shell();
    for word in [
        "007",
        "3.10",
        "-0",
        "+5",
        "+2",
        "-5",
        "2.",
        ".5",
        "1.50e+300",
        "99999999999999999999",
        "1.0e999",
        "1e6",
        "0x1F",
        "1+1",
        "-n+2",
        "--depth=3",
        "8080:80",
        "a,b",
        "unit",
        "NaN",
        "1_000",
        "foo~bar",
        "2025-12-25",
    ] {
        let source = format!(
            "let written = /bin/echo {word}\n\
             let v = '{word}'\n\
             let named = /bin/echo $v\n\
             let bound = {{ |w| /bin/echo $w }}\n\
             return [$written, $named, !{{bound {word}}}, $v]"
        );
        let texts = Value::list(vec![Value::string(word); 4]);
        assert_eq!(top_level(&mut shell, &source).unwrap(), texts, "{word}");
    }
}

/// A type of printed data; a value of it is drawn by [`draw`].
enum Shape {
    Unit,
    Bool,
    Int,
    Float,
    Text,
    List(Box<Self>),
    Record(Vec<(&'static str, Self)>),
    Tag(Vec<(&'static str, Self)>),
}

const TEXTS: [&str; 16] = [
    "",
    "5",
    "-0.0",
    "true",
    "()",
    "~/x",
    "a b",
    "it's",
    "#'",
    "$x",
    "!{ls}",
    "$[1]",
    "a\nb",
    "\u{1b}[0m",
    "日本",
    "`ok",
];

const LABELS: [&str; 6] = ["5", "a b", "host", "if", "it's", "true"];

fn shape(rng: &mut Rng, depth: usize) -> Shape {
    let fields = |rng: &mut Rng, names: &[&'static str]| {
        (names.iter().filter(|_| rng.bool()).copied())
            .collect::<Vec<_>>()
            .into_iter()
            .map(|name| (name, shape(rng, depth - 1)))
            .collect::<Vec<_>>()
    };
    match rng.usize(if depth == 0 { 0..5 } else { 0..8 }) {
        0 => Shape::Unit,
        1 => Shape::Bool,
        2 => Shape::Int,
        3 => Shape::Float,
        4 => Shape::Text,
        5 => Shape::List(Box::new(shape(rng, depth - 1))),
        6 => Shape::Record(fields(rng, &LABELS)),
        _ => Shape::Tag({
            let mut tags = fields(rng, &["err", "ok"]);
            tags.push(("none", Shape::Unit));
            tags
        }),
    }
}

fn draw(rng: &mut Rng, shape: &Shape) -> Value {
    match shape {
        Shape::Unit => Value::UNIT,
        Shape::Bool => Value::bool(rng.bool()),
        Shape::Int => Value::int(match rng.u8(0..4) {
            0 => i64::MIN,
            1 => rng.i64(-9..10),
            _ => rng.i64(..),
        }),
        Shape::Float => Value::float(match rng.u8(0..4) {
            0 => Finite::new(-0.0).unwrap(),
            1 => Finite::new(1e-7).unwrap(),
            2 => Finite::from(rng.i64(-9..10)),
            _ => std::iter::repeat_with(|| Finite::new(f64::from_bits(rng.u64(..))))
                .find_map(|drawn| drawn)
                .unwrap(),
        }),
        Shape::Text => Value::string(*rng.choice(&TEXTS).unwrap()),
        Shape::List(elem) => Value::list((0..rng.usize(0..4)).map(|_| draw(rng, elem)).collect()),
        Shape::Record(fields) => {
            Value::map(fields.iter().map(|(k, v)| ((*k).to_owned(), draw(rng, v))))
        }
        Shape::Tag(tags) => {
            let (label, payload) = rng.choice(tags).unwrap();
            Value::variant(*label, Some(draw(rng, payload)))
        }
    }
}

/// Printed whole, a list, record or tag is one word that evaluates to itself:
/// the texts agree too, so each float is the same to the bit.
#[test]
fn a_printed_value_reads_back_as_itself() {
    let params = PrintParams {
        max_width: 40,
        max_string: 0,
        max_depth: usize::MAX,
        min_quote_hashes: 0,
        quote_bytes: false,
        max_bytes: usize::MAX,
    };
    let mut shell = fresh_shell();
    let mut rng = Rng::with_seed(7);
    for _ in 0..300 {
        let shape = Shape::List(Box::new(shape(&mut rng, 3)));
        let value = draw(&mut rng, &shape);
        let printed = pretty_print(&value, &params);
        let read = top_level(&mut shell, &format!("return {printed}"))
            .unwrap_or_else(|error| panic!("{printed}: {error:?}"));
        assert_eq!(read, value, "{printed}");
        assert_eq!(pretty_print(&read, &params), printed);
    }
}
