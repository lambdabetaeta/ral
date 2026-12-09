//! Hindley-Milner inference over the CBPV IR: value types on `Val`,
//! computation types on `Comp`, polymorphism by let-generalisation.
//!
//! Single-pass Algorithm J over [`Unifier`]: entry points and end-of-unit
//! site sealing live here; seeding is `Generator::seeded`.

pub mod builtins;
mod env;
mod error;
mod explain;
mod generate;
#[cfg(test)]
mod session_tests;
pub mod table;
mod unify;

pub use self::builtins::{Decl, Manifest, builtin_type_hint};
pub use self::error::{
    Collection, CycleVia, Reason, Standing, TypeError, TypeErrorKind, UnderAppliedBuiltin,
};
pub(crate) use self::explain::{hyphen_boundary, hyphen_boundary_hint, spread_into_application};
pub use self::table::{Form, Table};
pub(crate) use self::unify::Unifier;
pub use self::unify::WeakSource;
#[cfg(test)]
pub(crate) use self::unify::{RowId, TyId};

use self::builtins::Arm;
use self::generate::{Generator, LiveSchemes, sort_errors};
use crate::ir::{Comp, Phrase, SiteMap, Toplevel, Val};
use crate::source::Spanned;
use crate::ty::{Scheme, Site, UnitId};
use std::sync::Arc;

/// The seed of a run's check, read off the live session by
/// `Shell::session_schemes`.
///
/// Every session binding has a scheme. Captured block locals can still lack
/// one when a hook's closure is re-inferred; those receive fresh monomorphic
/// variables rather than the unsound scheme `∀a. a`.
#[derive(Debug, Clone)]
pub struct SessionSchemes {
    pub(crate) bindings: Vec<(String, Option<Arc<Scheme>>)>,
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

    /// Seed from the baked prelude's own schemes, against a host surface's
    /// manifest, for compile-only callers with no live shell, including tests.
    pub fn from_prelude(prelude: &Toplevel, builtins: Manifest) -> Self {
        Self {
            bindings: prelude
                .exported_schemes()
                .into_iter()
                .map(|(name, scheme)| (name, Some(scheme)))
                .collect(),
            ..Self::new(builtins)
        }
    }
}

/// What this unit is checked to produce.
#[derive(Clone, Copy)]
pub enum Unit {
    Script,
    /// A file whose tail is a table's: any value of a total table's type, or
    /// a partial table's clauses written out (SPEC §15.3).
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
/// `unit` selects a script, host options table, or closed module.
///
/// # Errors
/// Every diagnostic inference collected, whenever that list is non-empty.
/// Erroneous units are refused whole and their inferred IR is dropped without freezing.
///
/// # Panics
/// If a checked `Exec` carries a site the generator did not mint: a checker bug.
pub fn typecheck(
    phrases: &[Spanned<Phrase<()>>],
    schemes: SessionSchemes,
    unit: Unit,
) -> Result<Toplevel, Vec<TypeError>> {
    let mut generator = Generator::seeded(schemes);
    let options = match unit {
        Unit::Host(table) => Some(table),
        Unit::Script | Unit::Module => None,
    };
    let pending = generator.phrases(phrases, options);
    let solved = generator.finish()?;
    if matches!(unit, Unit::Module) {
        let mut errors = undecided_exports(&solved.u, &pending);
        if !errors.is_empty() {
            sort_errors(&mut errors);
            return Err(errors);
        }
    }
    let unit_id = UnitId::fresh();
    let seal = |site: &Arc<Site>| {
        let (_, ty) = solved
            .pending_sites
            .get(&Arc::as_ptr(site))
            .expect("every checked `Exec` site is a placeholder `Generator::pending_site` minted");
        Arc::new(solved.u.snapshot_site(*ty, unit_id))
    };
    // No placeholder means no site, so the tree is shared as is.
    let mut sites = (!solved.pending_sites.is_empty()).then(|| SiteMap::new(seal));
    let mut sealed = |comp: &Arc<Comp>| match &mut sites {
        Some(sites) => Arc::new(sites.comp(comp)),
        None => Arc::clone(comp),
    };
    let phrases = pending
        .iter()
        .map(|phrase| {
            let item = match &phrase.item {
                Phrase::Define {
                    pattern,
                    comp,
                    schemes,
                } => Phrase::Define {
                    pattern: Arc::clone(pattern),
                    comp: sealed(comp),
                    schemes: schemes
                        .iter()
                        .map(|(name, scheme)| (name.clone(), solved.u.snapshot_scheme(*scheme)))
                        .collect(),
                },
                Phrase::Run(comp) => Phrase::Run(sealed(comp)),
            };
            Spanned::with_span(phrase.span, item)
        })
        .collect();
    let admits = solved
        .residual_uses
        .into_iter()
        .map(|(name, ty)| (name, Arc::new(solved.u.snapshot_site(ty, unit_id))))
        .collect();
    Ok(Toplevel { phrases, admits })
}

fn undecided_exports(u: &Unifier, pending: &[Spanned<Phrase<LiveSchemes>>]) -> Vec<TypeError> {
    crate::ir::public_exports(pending)
        .into_iter()
        .filter_map(|(name, (&scheme, span))| {
            let source = u.undecided_source_in_scheme(scheme)?;
            Some(TypeError {
                pos: span,
                kind: TypeErrorKind::UndecidedExport {
                    name: name.into(),
                    scheme: u.snapshot_scheme(scheme),
                    source,
                },
                reason: None,
                weak: None,
                unit: None,
                committed: None,
            })
        })
        .collect()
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
    match typecheck(phrases, SessionSchemes::new(manifest.clone()), Unit::Script) {
        Ok(annotated) => annotated,
        Err(errs) => {
            let msgs: Vec<String> = errs.iter().map(ToString::to_string).collect();
            panic!("prelude type errors:\n{}", msgs.join("\n"));
        }
    }
}

/// Decide whether `comp` is a handler for `name`.
///
/// # Errors
/// The handler takes other than an argv, or produces other than `Command`.
pub(crate) fn arm_stands_in(
    name: &str,
    comp: &Arc<Comp>,
    schemes: SessionSchemes,
) -> Result<(), Vec<TypeError>> {
    let mut generator = Generator::seeded(schemes);
    generator.arm(&Val::thunk(Arc::clone(comp)), Arm::Named(name), None);
    generator.finish().map(|_| ())
}

/// The scheme for a hook's captured closure (`Shell::register_hook`):
/// the closure's comp inferred as written, closed against its own unifier.
pub(crate) fn binding_value_scheme(
    body: &Comp,
    schemes: SessionSchemes,
) -> Result<Arc<Scheme>, Vec<TypeError>> {
    let mut generator = Generator::seeded(schemes);
    let ((), schemes) = generator.generalizing(|this| {
        let (cty, _) = this.scope(|this| this.comp(body));
        ((), vec![this.u.thunk(cty)])
    });
    let solved = generator.finish()?;
    Ok(solved.u.snapshot_scheme(schemes[0]))
}

/// Whether a block of `scheme` takes `n` arguments and then produces: its
/// type is met, as an arm's is, so a type still a variable there fits.
pub(crate) fn takes(scheme: &Arc<Scheme>, n: usize) -> bool {
    let mut u = Unifier::new();
    let imported = u.import_scheme(scheme);
    let instance = u.instantiate(imported);
    let params: Vec<_> = (0..n).map(|_| u.fresh_ty()).collect();
    let grade = u.fresh_grade();
    let result = u.fresh_ty();
    let ret = u.ret(grade, result);
    let body = u.arrows(params, ret);
    let shape = u.thunk(body);
    u.unify_ty(shape, instance).is_ok()
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::compile::{CompileError, compile_and_typecheck};
    use crate::source::FileId;
    use crate::ty::{Binders, CompTy, Ty};

    fn check(source: &str) -> Result<Toplevel, CompileError> {
        compile_and_typecheck(
            source,
            crate::test_helper::core_schemes(),
            FileId::DUMMY,
            None,
            Unit::Module,
            &mut crate::compile::no_modules,
        )
    }

    #[test]
    fn modules_refuse_each_public_undecided_export_at_its_definition() {
        let source =
            "let config = echo 3 | from-json; let decode = { |s| to-string $s | from-json }";
        let Err(CompileError::Types(errors)) = check(source) else {
            panic!("undecided exports must be refused");
        };
        assert_eq!(errors.len(), 2, "{errors:?}");
        for (error, name) in errors.iter().zip(["config", "decode"]) {
            assert!(
                matches!(&error.kind, TypeErrorKind::UndecidedExport { name: found, .. } if found == name)
            );
            let pos = error.pos.expect("the definition's span");
            assert!(source[pos.start as usize..pos.end as usize].contains(name));
            let TypeErrorKind::UndecidedExport {
                scheme,
                source:
                    WeakSource::Boundary {
                        name: boundary,
                        span: Some(span),
                    },
                ..
            } = &error.kind
            else {
                panic!("the export must retain its boundary call: {error:?}");
            };
            assert!(scheme.has_weak(), "{scheme}");
            let shown = scheme.to_string();
            assert!(
                shown.contains('_'),
                "weak variables retain their marker: {shown}"
            );
            assert!(error.kind.render_message().contains(&shown), "{error}");
            assert_eq!(&**boundary, "from-json");
            assert!(source[span.start as usize..span.end as usize].contains("from-json"));
            let report = error.report();
            assert_eq!(report.at.unwrap().span, Some(pos));
            assert_eq!(report.also.unwrap().span, Some(*span));
            assert!(error.hint().unwrap().contains("export the text"));
        }
    }

    #[test]
    fn module_exports_are_judged_after_local_uses_and_private_names_are_ignored() {
        for source in [
            "let config = echo 3 | from-json; let _n = return $[$config + 1]",
            "let _config = echo 3 | from-json",
            "let id = { |x| return $x }",
            "let config = echo 3 | from-json; let config = 42",
            "let decode = { |s| to-string $s | from-json }; let decode = { |x| return $x }",
        ] {
            check(source).unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }

    #[test]
    fn only_the_final_undecided_binding_is_judged_at_its_own_span() {
        let source = "let config = echo 1 | from-json; let config = echo 2 | from-json";
        let Err(CompileError::Types(errors)) = check(source) else {
            panic!("the final undecided export must be refused");
        };
        let [error] = errors.as_slice() else {
            panic!("only the final definition is exported: {errors:?}");
        };
        let pos = error.pos.expect("the winning definition's span");
        assert!(source[pos.range()].contains("echo 2"));
        let TypeErrorKind::UndecidedExport {
            name,
            source: WeakSource::Boundary {
                span: Some(span), ..
            },
            ..
        } = &error.kind
        else {
            panic!("the final export retains its boundary: {error:?}");
        };
        assert_eq!(name, "config");
        assert!(span.start > u32::try_from(source.find(';').unwrap()).unwrap());
    }

    #[test]
    fn failed_closure_does_not_add_export_errors() {
        let Err(CompileError::Types(errors)) =
            check("let config = echo 3 | from-json; return $[1 + 'bad']")
        else {
            panic!("the arithmetic must be refused");
        };
        assert!(
            !errors
                .iter()
                .any(|error| matches!(error.kind, TypeErrorKind::UndecidedExport { .. }))
        );
    }

    #[test]
    fn admits_and_boundary_sites_share_the_units_id() {
        let mut scratch = Unifier::new();
        let weak = scratch.fresh_ty();
        scratch.mark_weak(weak, &WeakSource::Residual);
        let scheme = scratch.monomorphic(weak);
        let schemes = SessionSchemes {
            bindings: vec![("config".into(), Some(scratch.snapshot_scheme(scheme)))],
            ..crate::test_helper::core_schemes()
        };
        let checked = compile_and_typecheck(
            "let a = echo 1 | from-json; return $config",
            schemes,
            FileId::DUMMY,
            None,
            Unit::Script,
            &mut crate::compile::no_modules,
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let [(name, admit)] = checked.admits.as_slice() else {
            panic!("one readmission: {:?}", checked.admits)
        };
        assert_eq!(name, "config");
        let mut sites = Vec::new();
        {
            let mut collect = SiteMap::new(|site: &Arc<Site>| {
                sites.push(Arc::clone(site));
                Arc::clone(site)
            });
            for phrase in &checked.phrases {
                let (Phrase::Define { comp, .. } | Phrase::Run(comp)) = &phrase.item;
                collect.comp(comp);
            }
        }
        assert!(!sites.is_empty(), "`from-json` is a boundary");
        assert!(sites.iter().all(|site| site.same_unit(admit)));
    }

    #[test]
    fn takes_matches_exact_arity_and_polymorphic_thunks() {
        let unary = Binders::close(|b| {
            let a = Ty::var(b.ty(crate::ty::Kind::Any));
            Ty::thunk(CompTy::arrows([a.clone()], CompTy::pure(a)))
        });
        assert!(takes(&unary, 1));
        assert!(!takes(&unary, 0));
        assert!(!takes(&unary, 2));

        let data = Binders::close(|_| Ty::int());
        assert!(!takes(&data, 0));
    }
}
