//! Stored schemes are re-seeded without sharing foreign unifier ids.

use std::sync::Arc;

use super::{SessionSchemes, Unit, WeakSource};
use crate::compile::{CompileError, compile_and_typecheck};
use crate::source::FileId;
use crate::ty::{Scheme, Ty, Var};

fn check_with_stored(names: &[&str], src: &str) -> Vec<super::TypeError> {
    let mut u = super::Unifier::new();
    let elem = u.fresh_ty();
    u.mark_weak(elem, &WeakSource::Residual);
    let list = u.list(elem);
    let list_scheme = u.monomorphic(list);
    let stored = u.snapshot_scheme(list_scheme);
    let schemes = SessionSchemes {
        bindings: names
            .iter()
            .map(|name| ((*name).to_string(), Some(stored.clone())))
            .collect(),
        ..crate::test_helper::core_schemes()
    };
    match compile_and_typecheck(
        src,
        schemes,
        FileId::DUMMY,
        None,
        Unit::Script,
        &mut crate::compile::no_modules,
    ) {
        Ok(_) => Vec::new(),
        Err(error @ (CompileError::Parse(_) | CompileError::Use { .. })) => {
            panic!("front end: {src:?}: {error}")
        }
        Err(CompileError::Types(errs)) => errs,
    }
}

const ELEMENT_AS_INT_THEN_BOOL: &str = "
let [a] = $xs
let n = $[$a + 1]
let [b] = $ys
let m = $[not $b]";

/// Two names stored by different units carry the same residual number. Each
/// is re-seeded as its own fresh weak variable.
#[test]
fn stored_residuals_do_not_alias_across_names() {
    let errs = check_with_stored(&["xs", "ys"], ELEMENT_AS_INT_THEN_BOOL);
    assert!(
        errs.is_empty(),
        "residuals of two units must stay apart, got: {:?}",
        errs.iter()
            .map(|e| e.kind.render_message())
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_stored_residual_has_one_type_per_unit() {
    let errs = check_with_stored(&["xs"], &ELEMENT_AS_INT_THEN_BOOL.replace("$ys", "$xs"));
    assert!(
        errs.iter()
            .any(|e| e.hint().is_some_and(|h| h.contains("another use fixed it"))),
        "a weak residual must not be instantiated at a number and at a Bool, and the \
         refusal says why: {errs:?}"
    );
}

fn quantified_tys(scheme: &Scheme) -> usize {
    scheme
        .quantified()
        .into_iter()
        .filter(|var| matches!(var, Var::Ty(_)))
        .count()
}

fn identity_body() -> Arc<crate::ir::Comp> {
    use crate::ir::{CompKind, Val};
    use crate::source::Spanned;
    Arc::new(Spanned::synthetic(CompKind::Lam {
        param: "x".into(),
        body: Arc::new(Spanned::synthetic(CompKind::Return(Val::Variable(
            "x".into(),
        )))),
    }))
}

fn identity_ty(param: Ty) -> Ty {
    Ty::thunk(crate::ty::CompTy::arrows(
        [param.clone()],
        crate::ty::CompTy::pure(param),
    ))
}

#[test]
fn binding_value_scheme_quantifies_its_identity_parameter() {
    let scheme =
        super::binding_value_scheme(&identity_body(), crate::test_helper::core_schemes()).unwrap();
    assert_eq!(quantified_tys(&scheme), 1);
    assert!(!scheme.has_weak());
    let mut u = super::Unifier::new();
    let imported = u.import_scheme(&scheme);
    for param in [Ty::int(), Ty::bool()] {
        let instance = u.instantiate(imported);
        let expected = u.embed_ty(&identity_ty(param));
        u.unify_ty(instance, expected).unwrap();
    }
}

#[test]
fn an_installed_external_name_still_requires_a_command_arm() {
    use crate::ir::{CompKind, Val};
    use crate::source::Spanned;
    let schemes = SessionSchemes {
        handled: vec!["identity-arm".into()],
        ..crate::test_helper::core_schemes()
    };
    let arm = Arc::new(Spanned::synthetic(CompKind::Lam {
        param: "args".into(),
        body: Arc::new(Spanned::synthetic(CompKind::Return(Val::thunk(
            identity_body(),
        )))),
    }));
    let errors = super::arm_stands_in("identity-arm", &arm, schemes)
        .expect_err("handled names carry no result scheme");
    assert!(errors.iter().any(|error| matches!(
        error.reason,
        Some(super::Reason::StandsIn(super::Standing::Command(ref name))) if name == "identity-arm"
    )));
}

fn command_with_unit_argument(params: &[&str]) -> Arc<crate::ir::Comp> {
    use crate::ir::{CommandName, CommandWord, CompKind, Exec, Val, ValListElem};
    use crate::source::Spanned;
    let mut body = Arc::new(Spanned::synthetic(CompKind::Exec(Exec {
        head: CommandWord::External(CommandName::Bare("echo".into())),
        argv: vec![ValListElem::Single(Spanned::synthetic(Val::Unit))].into(),
        redirects: crate::ir::Redirects::default(),
        site: None,
    })));
    for param in params.iter().rev() {
        body = Arc::new(Spanned::synthetic(CompKind::Lam {
            param: (*param).into(),
            body,
        }));
    }
    body
}

#[test]
fn closure_only_gate_refusal_exports_no_one_shot_scheme_or_checked_tree() {
    use crate::ir::{Pattern, Phrase};
    use crate::source::Spanned;
    let body = command_with_unit_argument(&["args"]);
    let binding = super::binding_value_scheme(&body, crate::test_helper::core_schemes())
        .expect_err("the late argv gate must prevent scheme export");
    let named = super::arm_stands_in("echo", &body, crate::test_helper::core_schemes())
        .expect_err("the late argv gate must refuse a named arm");
    for errors in [binding, named] {
        assert!(errors.iter().any(|error| error.kind.code() == "T0057"));
    }
    let errors = super::typecheck(
        &[Spanned::synthetic(Phrase::Define {
            pattern: Arc::new(Pattern::Name("f".into())),
            comp: body,
            schemes: (),
        })],
        crate::test_helper::core_schemes(),
        Unit::Script,
    )
    .expect_err("the late argv gate must refuse the definition");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].kind.code(), "T0057");
}

#[test]
fn takes_counts_the_parameters_of_a_stored_scheme_with_a_weak_payload() {
    let mut u = super::Unifier::new();
    let residual = u.fresh_ty();
    u.mark_weak(residual, &WeakSource::Residual);
    let list = u.list(residual);
    let grade = u.fresh_grade();
    let int = u.int();
    let body = u.ret(grade, list);
    let fun = u.fun(int, body);
    let thunk = u.thunk(fun);
    let thunk_scheme = u.monomorphic(thunk);
    let scheme = u.snapshot_scheme(thunk_scheme);
    assert!(super::takes(&scheme, 1));
    assert!(!super::takes(&scheme, 0));
    assert!(!super::takes(&scheme, 2));
}
