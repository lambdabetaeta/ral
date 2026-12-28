//! Hindley-Milner inference over the CBPV IR: value types on `Val`,
//! computation types on `Comp`, polymorphism by let-generalisation.
//!
//! Single-pass Algorithm J over `Unifier`, with boundary sites sealed per unit.

pub mod builtins;
mod env;
mod error;
mod explain;
mod generate;
pub mod table;
mod unify;

pub use self::builtins::{Decl, Manifest, builtin_type_hint};
pub use self::error::{ArmTarget, Collection, CycleVia, Reason, TypeError, TypeErrorKind};
pub use self::table::Table;
#[cfg(any(test, feature = "test-util"))]
pub(crate) use self::unify::Unifier;
pub use self::unify::WeakSource;
#[cfg(test)]
pub(crate) use self::unify::{RowId, TyId};

use self::generate::Generator;
use crate::ir::{Phrase, Toplevel};
use crate::process::{Scope, SessionScope};
use crate::source::Spanned;
use crate::syntax::Name;
use crate::ty::Scheme;
use std::sync::Arc;

/// The seed of a run's check, read off the live session by
/// `Shell::session_schemes`.
///
/// Every session binding has a scheme: `Phrase::Define` and `Shell::set_var`
/// write one beside each value, and the prelude its exported ones.
#[derive(Debug, Clone)]
pub struct SessionSchemes {
    pub(crate) bindings: Vec<(Name, Arc<Scheme>)>,
    /// Installed handler names, used only to word diagnostics.
    pub(crate) handled: Vec<String>,
    pub(crate) builtins: Manifest,
}

impl SessionSchemes {
    /// No bindings or handled names: only Σ.
    pub fn new(builtins: Manifest) -> Self {
        Self {
            bindings: Vec::new(),
            handled: Vec::new(),
            builtins,
        }
    }

    /// Seed from the baked prelude's own schemes, against the host's builtin
    /// manifest, for compile-only callers with no live shell, including tests.
    pub fn from_prelude(prelude: &Toplevel, builtins: Manifest) -> Self {
        Self {
            bindings: prelude.exported_schemes(),
            ..Self::new(builtins)
        }
    }
}

/// Expected result of the unit.
#[derive(Clone, Copy)]
pub enum Unit {
    /// A program or command line, whose later statements may still decide what
    /// a definition leaves open.
    Script,
    /// A file a host loads, its definitions kept for later units.
    File,
    /// A file whose tail is a table's: any value of a total table's type, or
    /// a partial table's clauses written out (SPEC §10.1).
    Host(&'static Table),
    Module,
}

/// Type-check `phrases`, seeding from the live session.
///
/// Infer each phrase in order, building its checked IR beside its type and
/// extending `TyEnv` at each `Define`. After the unit finishes cleanly,
/// snapshot `Define` schemes, seal any pending boundary sites, and build
/// readmissions under one fresh unit.
///
/// # Errors
/// A unit with inference errors is refused before freezing. A module is also
/// refused if any final public scheme still contains an undecided type, and a
/// loaded or options file if one does beneath a thunk or handle. A stop on
/// `scope` refuses the unit too, with the errors found by then, perhaps none.
///
/// # Panics
/// If a checked `Exec` carries a site the generator did not mint: a checker bug.
pub fn typecheck(
    phrases: &[Spanned<Phrase<()>>],
    schemes: SessionSchemes,
    unit: Unit,
    scope: &Scope,
) -> Result<Toplevel, Vec<TypeError>> {
    let mut generator = Generator::seeded(schemes, scope.clone());
    let options = match unit {
        Unit::Host(table) => Some(table),
        Unit::Script | Unit::File | Unit::Module => None,
    };
    let pending = generator.phrases(phrases, options);
    if scope.is_cancelled() {
        return Err(generator.errors);
    }
    generator.finish(pending, unit)
}

/// Type-check the prelude IR against `manifest`, returning the annotated
/// [`Toplevel`].
///
/// Callers (`boot::bake_prelude`, from each host's build script)
/// serialise the annotated prelude, so running it installs each binding's
/// scheme beside its value, and [`SessionSchemes::from_prelude`] reads the
/// same schemes back off it.  A prelude binding named after a native seeds and
/// shadows like any other.
///
/// # Panics
/// If the prelude fails to type-check, reporting the errors.
pub fn bake_prelude(phrases: &[Spanned<Phrase<()>>], manifest: &Manifest) -> Toplevel {
    let scope = SessionScope::default().child();
    match typecheck(
        phrases,
        SessionSchemes::new(manifest.clone()),
        Unit::Script,
        &scope,
    ) {
        Ok(annotated) => annotated,
        Err(errs) => {
            let msgs: Vec<String> = errs.iter().map(ToString::to_string).collect();
            panic!("prelude type errors:\n{}", msgs.join("\n"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::{CompileError, compile_and_typecheck, no_modules};
    use crate::ir::{Part, test_sites};
    use crate::source::{FileId, Span};
    use crate::test_helper::core_schemes;

    pub(super) fn check(
        unit: Unit,
        schemes: SessionSchemes,
        src: &str,
    ) -> Result<Toplevel, Vec<TypeError>> {
        match compile_and_typecheck(
            src,
            schemes,
            FileId::DUMMY,
            None,
            unit,
            &SessionScope::default().child(),
            &mut no_modules,
        ) {
            Ok(top) => {
                // Every site is filled.
                test_sites(Part::Unit(&top));
                Ok(top)
            }
            Err(CompileError::Types(errors)) => Err(errors),
            Err(other) => panic!("{src}: {other:?}"),
        }
    }

    /// Assert that each source checks as `unit`.
    #[track_caller]
    pub(super) fn accepts(unit: Unit, sources: &[&str]) {
        for src in sources {
            if let Err(errors) = check(unit, core_schemes(), src) {
                let said: Vec<_> = errors.iter().map(TypeError::message).collect();
                panic!("{src}: {said:#?}");
            }
        }
    }

    /// A source; and its one error's code, words of its message or hint, and
    /// the text it blames.
    pub(super) type Refused<'a> = (&'a str, &'a str, &'a str, &'a str);

    #[track_caller]
    pub(super) fn refuses(unit: Unit, cases: &[Refused<'_>]) {
        for (src, code, says, at) in cases {
            let errors = check(unit, core_schemes(), src).expect_err(src);
            let [error] = &errors[..] else {
                let said: Vec<_> = errors.iter().map(TypeError::message).collect();
                panic!("{src}: one error expected: {said:#?}");
            };
            assert_eq!(error.kind.code(), *code, "{src}: {}", error.message());
            let blamed = &src[error.pos.expect("a located error").range()];
            assert_eq!(blamed, *at, "{src}: {}", error.message());
            let said = format!("{}\n{}", error.message(), error.hint().unwrap_or_default());
            assert!(said.contains(says), "{src}: {said}");
        }
    }

    /// Text where a number is wanted is told how to write one, and where the
    /// number is wanted for an order, also how text is sorted.
    #[test]
    fn text_for_a_number_is_told_how_a_number_is_written() {
        let (number, order) = (
            crate::syntax::BARE_WORD_IS_TEXT,
            "`sort-text` sorts a list of text",
        );
        refuses(
            Unit::Script,
            &[
                ("nth 2 [a]", "T0010", number, "2"),
                ("let n = 5; $[$n + 1]", "T0074", number, "$n"),
                ("let n = 5; $[$n == 5]", "T0010", number, "5"),
                ("let n = 5; $[$n % 2]", "T0010", number, "$n"),
                ("[$[1], 2]", "T0010", number, "2"),
                (
                    "[:, a: 1, b: $[2]]",
                    "T0010",
                    "a map's values share one type",
                    "$[2]",
                ),
                ("upper $[5]", "T0010", number, "$[5]"),
                (
                    "let f = { |x| let _ = !{f $[1]}; let _ = !{f s}; return $x }",
                    "T0010",
                    "`f` is not generic",
                    "s",
                ),
                ("sort-indices [2, 10]", "T0074", order, "[2, 10]"),
                ("let n = 5; $[$n < 10]", "T0074", order, "$n"),
                ("[$[1]: a]", "T0010", "map keys must be Strings", "$[1]"),
            ],
        );
    }

    /// Only a result that anything can be is one that no value answers.
    #[test]
    fn only_a_call_that_cannot_return_is_said_never_to() {
        for (src, never) in [
            ("env HOME", false),
            ("fail [status: 1, message: no] no", true),
        ] {
            let errors = check(Unit::Script, core_schemes(), src).expect_err(src);
            let said = format!(
                "{}\n{}",
                errors[0].message(),
                errors[0].hint().unwrap_or_default()
            );
            assert_eq!(said.contains("never returns"), never, "{src}: {said}");
        }
    }

    /// Each rule of the type system, by a program it admits and the nearest one
    /// it refuses, with the refusal's code and place.
    #[test]
    fn each_rule_admits_one_program_and_refuses_its_neighbour() {
        for (rule, admitted, refused, code, at) in [
            (
                "a let generalises, a parameter does not",
                "let id = { |x| $x }; let n = $[!{id $[1]} + 1]; upper !{id a}",
                "{ |id| let n = $[!{id $[1]} + 1]; upper !{id a} }",
                "T0010",
                "a",
            ),
            (
                "a let of a parameter does not generalise",
                "{ |x| let y = $x; let n = $[$y + 1]; $[$y + 2] }",
                "{ |x| let y = $x; let n = $[$y + 1]; upper $y }",
                "T0010",
                "$y",
            ),
            (
                "nor a pattern on one",
                "{ |xs| let [x] = $xs; let n = $[$x + 1]; $[$x + 2] }",
                "{ |xs| let [x] = $xs; let n = $[$x + 1]; upper $x }",
                "T0010",
                "$x",
            ),
            (
                "a decoder's result has one type per unit, under its own name",
                "let d = from-json < f; let n = $[$d + 1]; $[$d + 2]",
                "let d = from-json < f; let n = $[$d + 1]; upper $d",
                "T0010",
                "$d",
            ),
            (
                "or a function's",
                "let f = { |p| from-json < $p }; let a = $[!{f a} + 1]; $[!{f b} + 1]",
                "let f = { |p| from-json < $p }; let a = $[!{f a} + 1]; upper !{f b}",
                "T0010",
                "!{f b}",
            ),
            (
                "or a held builtin's",
                "let f = $from-json; let a = $[!{echo 1 | f} + 1]; $[!{echo 1 | f} + 1]",
                "let f = $from-json; let a = $[!{echo 1 | f} + 1]; upper !{echo 1 | f}",
                "T0010",
                "!{echo 1 | f}",
            ),
            (
                "or an under-applied one's",
                "let f = from-json-at; let a = $[!{f []} + 1]; $[!{f []} + 1]",
                "let f = from-json-at; let a = $[!{f []} + 1]; upper !{f []}",
                "T0010",
                "!{f []}",
            ),
            (
                "recursion is monomorphic",
                "let f = { |x| let _ = !{f $[1]}; $[$x + 1] }",
                "let f = { |x| let _ = !{f $[1]}; let _ = !{f a}; $x }",
                "T0010",
                "a",
            ),
            (
                "a cycle passes through data",
                "{ |x| let l = [$x, [$x]]; $l }",
                "{ |x| $x $x }",
                "T0073",
                "$x",
            ),
            (
                "a number is added",
                "let sum = { |a b| $[$a + $b] }; let i = sum $[1] $[2]; sum $[1.5] $[2.5]",
                "let sum = { |a b| $[$a + $b] }; sum a b",
                "T0074",
                "a",
            ),
            (
                "a remainder is of integers",
                "let odd = { |n| $[$n % 2 == 1] }; odd $[3]",
                "$[5.0 % 2.0]",
                "T0010",
                "5.0",
            ),
            (
                "a list is spread",
                "echo ...[a] ...[$[1]]",
                "let n = $[1]; echo ...$n",
                "T0010",
                "...$n",
            ),
            (
                "a number is ordered",
                "let less = { |a b| $[$a < $b] }; let i = less $[1] $[2]; less $[1.5] $[2.5]",
                "let less = { |a b| $[$a < $b] }; less a b",
                "T0074",
                "a",
            ),
            (
                "a scalar is interpolated",
                "let show = { |x| \"$x\" }; let b = show true; show $[1.5]",
                "let show = { |x| \"$x\" }; show [1]",
                "T0074",
                "[1]",
            ),
            (
                "data is compared, however deep",
                "let same = { |a| $[$a == $a] }; let l = same $[[1]]; same $[[a: `t 1]]",
                "let same = { |a| $[$a == $a] }; same [a: [{ 1 }]]",
                "T0074",
                "[a: [{ 1 }]]",
            ),
            (
                "a read leaves a record open, a literal closes it",
                "let get = { |r| $r[a] }; let n = get $[[a: 1]]; get $[[a: 1, b: 2]]",
                "let get = { |r| $r[a] }; get [b: 2]",
                "T0021",
                "[b: 2]",
            ),
            (
                "a tag leaves a variant open, its arms close it",
                "let f = { |v| case $v [`a: { |_| $[1] }, `b: { |_| $[2] }] }; let x = f `a; f `b",
                "let f = { |v| case $v [`a: { |_| $[1] }, `b: { |_| $[2] }] }; f `c",
                "T0020",
                "`c",
            ),
            (
                "a scoped label is read outermost first",
                "let r = $[[...[a: 1], a: 'x']]; upper $r[a]",
                "let r = $[[...[a: 1], a: 'x']]; $[$r[a] + 1]",
                "T0074",
                "$r[a]",
            ),
            (
                "the output grade carries unit alone",
                "{ |f| if true { !$f } else { echo a }; if true { !$f } else { () } }",
                "{ |f| if true { !$f } else { echo a }; if true { !$f } else { $[1] } }",
                "T0011",
                "$[1]",
            ),
            (
                "a function is not a computation that is ready",
                "let f = { |x| $x }; let g = $f; g $[1]",
                "if true { upper } else { $[1] }",
                "T0011",
                "upper",
            ),
        ] {
            let checked = check(Unit::Script, core_schemes(), admitted);
            assert!(checked.is_ok(), "{rule}: {admitted}: {checked:?}");
            let first = &check(Unit::Script, core_schemes(), refused).expect_err(rule)[0];
            let blamed = &refused[first.pos.expect("a location").range()];
            assert_eq!(
                (first.kind.code(), blamed),
                (code, at),
                "{rule}: {refused}: {first:?}"
            );
        }
    }

    fn undecided(errors: &[TypeError]) -> Vec<(&str, Span)> {
        errors
            .iter()
            .map(|error| match &error.kind {
                TypeErrorKind::UndecidedExport {
                    name,
                    source:
                        WeakSource::Boundary {
                            name: boundary,
                            span: Some(span),
                        },
                    ..
                } if &**boundary == "from-json" => (name.as_str(), *span),
                other => panic!("expected an undecided export: {other:?}"),
            })
            .collect()
    }

    /// Each public export left undecided is refused at the definition that
    /// wins its name, showing the weak type and the decoder's call.
    #[test]
    fn modules_refuse_each_public_undecided_export_at_its_definition() {
        let src = "let config = echo 1 | from-json; let config = echo 3 | from-json; \
                   let decode = { |s| to-string $s | from-json }";
        let errors = check(Unit::Module, core_schemes(), src).unwrap_err();
        let undecided = undecided(&errors);
        assert_eq!(undecided.len(), 2);
        for ((error, (name, call)), (want, at)) in errors
            .iter()
            .zip(undecided)
            .zip([("config", "echo 3"), ("decode", "decode")])
        {
            assert_eq!(name, want);
            let report = error.report();
            let pos = error.pos.expect("the definition's span");
            assert!(src[pos.range()].contains(at), "{error:?}");
            assert_eq!(report.at.unwrap().span, Some(pos));
            assert_eq!(report.also.unwrap().span, Some(call));
            assert!(pos.start <= call.start && call.end <= pos.end);
            assert!(report.message.contains('_'), "{}", report.message);
            assert!(error.hint().unwrap().contains("give the text"));
        }
    }

    /// A loaded file refuses the definitions no later unit could use, naming
    /// the decoder beneath the thunk and not the one beside it.
    #[test]
    fn loaded_files_refuse_each_public_definition_no_later_unit_could_use() {
        for (src, name) in [
            ("let load = { |p| from-json < $p }", "load"),
            (
                "let p = [d: !{from-json < a}, load: { |f| from-json < $f }]",
                "p",
            ),
        ] {
            for unit in [Unit::File, Unit::Module] {
                let errors = check(unit, core_schemes(), src).expect_err(src);
                let [(refused, call)] = undecided(&errors)[..] else {
                    panic!("{src}: one refusal: {errors:?}");
                };
                assert_eq!(refused, name);
                assert_eq!(call.start as usize, src.rfind("from-json").unwrap());
                assert_eq!(errors[0].pos.map(|pos| pos.start), Some(0));
            }
        }
        accepts(
            Unit::File,
            &[
                "let _load = { |p| from-json < $p }",
                "let load = { |p| from-json < $p }; let n = $[!{load f} + 1]",
                "let d = from-json < f",
            ],
        );
        accepts(
            Unit::Script,
            &["let get = { |p| from-json < $p }; to-json !{get x}"],
        );
    }

    #[test]
    fn module_exports_are_judged_after_local_uses_and_private_names_are_ignored() {
        accepts(
            Unit::Module,
            &[
                "let config = echo 3 | from-json; let _n = return $[$config + 1]",
                "let _config = echo 3 | from-json",
                "let id = { |x| return $x }",
                "let config = echo 3 | from-json; let config = $[42]",
                "let decode = { |s| to-string $s | from-json }; let decode = { |x| return $x }",
            ],
        );
        // A unit refused for another reason is not told of its exports too.
        let src = "let config = echo 3 | from-json; return $[1 + 'bad']";
        refuses(Unit::Module, &[(src, "T0074", "", "'bad'")]);
    }

    /// The scheme a session stores for a value of `ty`, left undecided.
    fn stored(ty: impl FnOnce(&mut Unifier, TyId) -> TyId) -> Arc<Scheme> {
        let mut u = Unifier::new();
        let weak = u.fresh_ty();
        u.mark_weak(weak, &WeakSource::Residual);
        let ty = ty(&mut u, weak);
        let scheme = u.monomorphic(ty);
        u.snapshot_scheme(scheme)
    }

    fn seeded(names: &[&str], scheme: &Arc<Scheme>) -> SessionSchemes {
        SessionSchemes {
            bindings: names
                .iter()
                .map(|name| ((*name).into(), scheme.clone()))
                .collect(),
            ..core_schemes()
        }
    }

    /// Two names stored by different units carry the same residual number, and
    /// are re-seeded as weak variables of their own; one name has one type.
    #[test]
    fn stored_residuals_do_not_alias_across_names() {
        let lists = seeded(&["xs", "ys"], &stored(Unifier::list));
        let used = "let [a] = $xs; let n = $[$a + 1]; let [b] = $ys; let m = $[not $b]";
        assert!(check(Unit::Script, lists.clone(), used).is_ok());
        let errors = check(Unit::Script, lists, &used.replace("$ys", "$xs")).unwrap_err();
        let hint = errors[0].hint().unwrap();
        assert!(hint.contains("another use fixed it"), "{hint}");
    }
}
