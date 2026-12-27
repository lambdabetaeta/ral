//! Stored binding schemes keep undecided boundary result variables weak:
//! one type per unit, represented by an unquantified residual.

use super::{blamed, checked, refused};
use ral_core::ir::Phrase;
use ral_core::test_access::{
    boundary_result_is_data, builtin_scheme, has_result_only_var, has_weak_residuals,
};
use ral_core::ty::Kind;
use ral_core::typecheck::TypeErrorKind;

#[test]
fn every_boundary_in_the_core_manifest_returns_data() {
    let shell = ral_core::test_helper::fresh_shell();
    for name in shell.builtin_names() {
        let entry = shell.lookup_builtin(name).expect("a manifest name");
        if entry.decl.is_boundary() {
            assert!(boundary_result_is_data(builtin_scheme(&entry)), "{name}");
        }
    }
}

#[test]
fn decoded_data_cannot_be_a_function_or_handle_in_its_unit() {
    for (decoder, value) in [
        ("from-json", "$decoded"),
        ("from-json-at []", "$decoded[delayed]"),
        ("from-jsonl", "$decoded[0]"),
        ("from-csv", "$decoded[rows][0][delayed]"),
        ("env", "$decoded"),
    ] {
        for usage in [format!("{value} 1"), format!("await {value}")] {
            let src = format!("let decoded = {decoder}\n{usage}");
            let err = refused(&src, "T0074");
            assert!(
                matches!(
                    err.kind,
                    TypeErrorKind::KindMismatch {
                        kind: Kind::Data | Kind::Nonunit,
                        ..
                    }
                ),
                "{src}: {err:?}"
            );
            assert!(usage.contains(blamed(&src, &err)), "{src}: {err:?}");
        }
    }
}

#[test]
fn a_table_used_as_rows_and_rows_without_columns_say_what_to_write() {
    for (src, write) in [
        (
            "for !{from-csv} { |r| echo $r[a] }",
            "its rows are `$t[rows]`",
        ),
        (
            "let rows = from-csv\nto-csv $rows []",
            "`to-csv $t[columns] $t[rows]`",
        ),
        ("to-csv [[a: x]] []", "`to-csv [name, size] $rows`"),
    ] {
        let err = refused(src, "T0010");
        let hint = err.hint().expect("a hint");
        assert!(hint.contains(write), "{src}: {hint}");
    }
}

/// No stored scheme quantifies a variable only a boundary decides, and each
/// that a boundary's result reaches says so with a residual.
#[test]
fn a_boundary_result_is_a_residual_and_never_quantified() {
    for (src, residual) in [
        ("let f = { |p| from-json < $p }", true),
        ("let g = { from-json }", true),
        ("let at = { |t| from-json-at $t }", true),
        ("let i = { |p| let d = from-json < $p; $d[a] }", true),
        ("let v = $from-json", true),
        ("let w = from-json-at", true),
        ("let doc = from-json < data.json", true),
        ("let lines = from-jsonl < data.jsonl", true),
        (
            "let go = { |p n| if $[$n == 0] { from-json < $p } else { go $p $[$n - 1] } }",
            true,
        ),
        (
            "let sum = { |p| let d = from-json < $p; return $[$d[n] + 1] }",
            false,
        ),
    ] {
        for phrase in checked(src).phrases {
            let Phrase::Define { schemes, .. } = phrase.item else {
                continue;
            };
            for (_, scheme) in schemes {
                assert!(!has_result_only_var(&scheme), "{src}");
                assert_eq!(has_weak_residuals(&scheme), residual, "{src}: {scheme}");
            }
        }
    }
}
