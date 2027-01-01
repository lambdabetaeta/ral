//! The types the prelude and the builtins are published at.

use crate::common::no_modules;
use ral_core::ir::{DefineSchemes, Phrase};

/// The schemes of `src`'s top-level lets, baked as a prelude.
fn bake(src: &str) -> DefineSchemes {
    let ast = ral_core::syntax::parser::parse(src).expect("parse");
    let top = ral_core::elaborator::elaborate(&ast, [], None, &mut no_modules).expect("elaborate");
    ral_core::bake_prelude(&top, &ral_core::Builtins::default().manifest())
        .phrases
        .into_iter()
        .flat_map(|phrase| match phrase.item {
            Phrase::Define { schemes, .. } => schemes,
            Phrase::Run(_) => Vec::new(),
        })
        .collect()
}

/// A prelude binding shadows a same-named native during checking and evaluation.
#[test]
fn a_prelude_binding_colliding_with_a_native_survives_the_harvest() {
    let schemes = bake("let upper = { |x| return $x }");
    assert_eq!(schemes[0].0.as_ref(), "upper");
}

/// A wrapper that runs a block produces what the block produces; a combinator
/// that collects values requires its callback to return one.  Fresh grades
/// print only where unit is possible (SPEC §4.2).
#[test]
fn prelude_schemes_carry_their_grades() {
    let schemes = bake(include_str!("../../../../src/shell/prelude.ral"));
    for (name, want) in [
        ("retry", "∀α ν. Int → {Returns[ν] α} → Returns[ν] α"),
        ("attempt", "∀α ν ξ. {Returns[ν] α} → Returns[ξ] Unit"),
        (
            "tolerate",
            "∀α:numeric ν. [α] → {Returns[ν] Unit} → Returns[ν] Unit",
        ),
        ("passes", "∀ν. {Returns[ν] Unit} → Returns Bool"),
        ("is-empty", "∀α. [α] → Returns Bool"),
        (
            "each",
            "∀α β ν ξ. {α → Returns[ν] β} → [α] → Returns[ξ] Unit",
        ),
        (
            "for",
            "∀α β ν ξ. [α] → {α → Returns[ν] β} → Returns[ξ] Unit",
        ),
        ("map", "∀α β. {α → Returns β} → [α] → Returns [β]"),
        (
            "fold",
            "∀α β ν. {α → β → Returns α} → α → [β] → Returns[ν] α",
        ),
        ("filter", "∀α. {α → Returns Bool} → [α] → Returns [α]"),
        (
            "sort-list-by",
            "∀α β:number. {α → Returns β} → [α] → Returns [α]",
        ),
        (
            "sort-text-by",
            "∀α. {α → Returns String} → [α] → Returns [α]",
        ),
        ("map-lines", "∀α ν. {String → Returns α} → Returns[ν] Unit"),
        (
            "filter-lines",
            "∀ν. {String → Returns Bool} → Returns[ν] Unit",
        ),
        (
            "each-line",
            "∀α ν ξ. {String → Returns[ν] α} → Returns[ξ] Unit",
        ),
        ("par", "∀α β. {α → Returns β} → [α] → Int → Returns [β]"),
        (
            "both",
            "∀α β. {Returns α} → {Returns β} → Returns [fst: α, snd: β]",
        ),
        ("first-success", "∀α ν. [{Returns[ν] α}] → Returns[ν] α"),
    ] {
        let (_, scheme) = (schemes.iter().find(|(n, _)| n.as_ref() == name))
            .unwrap_or_else(|| panic!("the prelude binds {name}"));
        assert_eq!(scheme.to_string(), want, "{name}");
    }
}

/// Writers are commands, `await` returns its handle's producer, `fold-lines`
/// requires a value step, and `fail` inhabits every producer type.
#[test]
fn builtin_schemes_carry_their_grades() {
    let table = ral_core::Builtins::default().manifest();
    for (name, want) in [
        ("echo", "[String] → Command"),
        ("to-json", "∀α:data. α → Command"),
        ("await", "∀α ν. Handle (Returns[ν] α) → Returns[ν] α"),
        ("is-done", "∀α ν. Handle (Returns[ν] α) → Returns Bool"),
        (
            "fold-lines",
            "∀α ν. {α → String → Returns α} → α → Returns[ν] α",
        ),
        (
            "fail",
            "∀α:numeric β ν. [message: String, status: α] → Returns[ν] β",
        ),
        ("cd", "∀ν. String → Returns[ν] Unit"),
        ("length", "∀α. [α] → Returns Int"),
        ("chars", "String → Returns [String]"),
        ("bytes-to-string", "Bytes → Returns String"),
    ] {
        let hint = ral_core::typecheck::builtin_type_hint(&table, name);
        assert_eq!(hint.as_deref(), Some(want), "{name}");
    }
}
