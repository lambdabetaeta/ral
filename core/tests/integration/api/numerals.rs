//! Numeric words denote numbers wherever words are accepted. Canonical
//! spellings preserve round-trips through both classification and rendering;
//! `tests/run/lang/numerals.ral` covers shell positions and quoting.

use ral_core::Value;
use ral_core::data::Finite;
use ral_core::data::print::{PrintParams, pretty_print};
use ral_core::ir::Val;
use ral_core::protocol::Run;
use ral_core::shell::run::RunReport;
use ral_core::source::SourceOrigin;
use ral_core::test_helper::fresh_shell;

const PARAMS: PrintParams = PrintParams {
    max_width: 80,
    max_string: 72,
    max_depth: 3,
    min_quote_hashes: 0,
    quote_bytes: false,
    max_bytes: 64 * 1024,
};

/// What `src` writes to stdout, the run having succeeded.
fn printed(src: &str) -> String {
    match fresh_shell().run(Run::captured(
        src,
        SourceOrigin::named("<numeral-doctrine>"),
    )) {
        RunReport::Ran {
            ending, captured, ..
        } => {
            ending
                .into_settled()
                .unwrap_or_else(|e| panic!("{src:?} must run: {e:?}"));
            String::from_utf8(captured.map_or_default(|c| c.stdout.bytes))
                .expect("captured stdout is UTF-8")
        }
        RunReport::Checked { .. } => panic!("source fixture must run, not only check: {src:?}"),
        RunReport::Static { diagnostics, .. } => panic!(
            "{src:?} must reach the evaluator, got {}",
            diagnostics
                .render(&ral_core::shell::runtime::ExitHints::default())
                .0
        ),
    }
}

/// The floats both round-trip properties run over: zero and its sign, halves,
/// integral values, the magnitudes at either end that print in exponent form,
/// the representable extremes, and two irrationals whose shortest spelling
/// uses every digit it is allowed.
const FLOAT_PROBES: [f64; 16] = [
    0.0,
    -0.0,
    0.5,
    -0.5,
    1.5,
    3.0,
    3.1,
    100.0,
    1e-7,
    1e16,
    1e300,
    -1e300,
    f64::MIN_POSITIVE,
    f64::MAX,
    1.0 / 3.0,
    std::f64::consts::SQRT_2,
];

fn finite(f: f64) -> Finite {
    Finite::new(f).expect("a probe is finite")
}

// ── Numeral round-trips ───────────────────────────────────────────────────

/// A canonical numeral passes through a bare-word argument unchanged.
#[test]
fn a_canonical_spelling_is_a_fixed_point() {
    let ints = [0_i64, 7, -7, 42, 1_000_000, i64::MAX, i64::MIN];
    for spelling in ints
        .iter()
        .map(i64::to_string)
        .chain(FLOAT_PROBES.into_iter().map(|f| finite(f).to_string()))
    {
        assert_eq!(
            printed(&format!("echo {spelling}")),
            format!("{spelling}\n"),
            "the canonical spelling {spelling:?} must print itself"
        );
    }
}

/// A printed `Float` classifies as a `Float` with identical bits, including
/// the sign of zero.
#[test]
fn printing_a_float_then_classifying_returns_the_same_float() {
    for f in FLOAT_PROBES {
        let spelling = Value::float(finite(f)).to_string();
        match ral_core::test_access::val_from_word(&spelling) {
            Val::Float(g) => assert_eq!(
                g.get().to_bits(),
                f.to_bits(),
                "{spelling:?} must read back as the float it was printed from"
            ),
            other => panic!("{spelling:?} must read back as a Float, got {other:?}"),
        }
    }
}

// ── Literal rendering ────────────────────────────────────────────────────

/// The interactive renderer keeps the float's decimal point, even in an
/// exponent mantissa. `unit` remains text; `()` denotes Unit.
#[test]
fn the_renderer_and_the_classifier_agree_with_the_text_form() {
    assert_eq!(pretty_print(&Value::float(finite(3.0)), 0, &PARAMS), "3.0");
    assert_eq!(finite(f64::MAX).to_string(), "1.7976931348623157e308");
    assert_eq!(
        ral_core::test_access::val_from_word("unit"),
        Val::String("unit".into())
    );
    assert_eq!(pretty_print(&Value::UNIT, 0, &PARAMS), "()");
}
