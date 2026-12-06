//! Hindley-Milner inference over the CBPV IR: value types on `Val`,
//! computation types on `Comp`, polymorphism by let-generalisation.
//!
//! Single-pass Algorithm J over [`Unifier`]: seeding, entry points, and
//! end-of-unit site sealing live here.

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
    CycleVia, OptionsContext, Reason, Standing, TypeError, TypeErrorKind, UnderAppliedBuiltin,
};
pub(crate) use self::explain::{hyphen_boundary, hyphen_boundary_hint, spread_into_application};
pub use self::table::{Form, Table};
#[cfg(test)]
pub(crate) use self::unify::RowId;
pub use self::unify::WeakSource;
pub(crate) use self::unify::{TyId, Unifier};

use self::builtins::Arm;
use self::generate::{Generator, LiveSchemes, sort_errors};
use crate::ir::{
    Argv, CaseArm, Comp, CompKind, Exec, FieldsNode, GroupNode, Key, MapEntryV, Phrase, Prim,
    Toplevel, Val, ValListElem,
};
use crate::source::Spanned;
use crate::ty::{Closed, Site, UnitId};
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(any(test, feature = "test-util"))]
pub(crate) fn has_result_only_var(scheme: &crate::ty::Scheme) -> bool {
    scheme.has_result_only_var()
}

/// The seed of a run's check, read off the live session by
/// `Shell::session_schemes`.
///
/// Every session binding has a scheme. Captured block locals can still lack
/// one when a hook's closure is re-inferred; those receive fresh monomorphic
/// variables rather than the unsound scheme `∀a. a`.
#[derive(Debug, Clone)]
pub struct SessionSchemes {
    pub(crate) bindings: Vec<(String, Option<Closed>)>,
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
    generator.finish()?;
    if matches!(unit, Unit::Module) {
        let mut errors = undecided_exports(&generator.u, &pending);
        if !errors.is_empty() {
            sort_errors(&mut errors);
            return Err(errors);
        }
    }
    let unit_id = UnitId::fresh();
    let mut sealer = (!generator.pending_sites.is_empty())
        .then(|| SiteSealer::new(&generator.u, &generator.pending_sites, unit_id));
    let phrases = pending
        .iter()
        .map(|phrase| {
            let item = match &phrase.item {
                Phrase::Define {
                    pattern,
                    comp,
                    schemes,
                } => {
                    let schemes = schemes
                        .iter()
                        .map(|(name, scheme)| (name.clone(), generator.u.snapshot_closed(*scheme)))
                        .collect();
                    let comp = match &mut sealer {
                        Some(sealer) => Arc::new(sealer.comp(comp)),
                        None => Arc::clone(comp),
                    };
                    Phrase::Define {
                        pattern: Arc::clone(pattern),
                        comp,
                        schemes,
                    }
                }
                Phrase::Run(comp) => {
                    let comp = match &mut sealer {
                        Some(sealer) => Arc::new(sealer.comp(comp)),
                        None => Arc::clone(comp),
                    };
                    Phrase::Run(comp)
                }
            };
            Spanned::with_span(phrase.span, item)
        })
        .collect();
    let admits = generator
        .residual_uses
        .into_iter()
        .map(|(name, ty)| (name, Arc::new(generator.u.snapshot_site(ty, unit_id))))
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
                    scheme: u.snapshot_closed(scheme),
                    source,
                },
                reason: None,
                weak: None,
                unit: None,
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
    generator.region(|this| this.arm(&Val::thunk(Arc::clone(comp)), Arm::Named(name), None));
    generator.finish()
}

/// The scheme for a hook's captured closure (`Shell::register_hook`):
/// the closure's comp inferred as written, closed against its own unifier.
pub(crate) fn binding_value_scheme(
    body: &Comp,
    schemes: SessionSchemes,
) -> Result<Closed, Vec<TypeError>> {
    let mut generator = Generator::seeded(schemes);
    let generalized = generator.in_region_generalize(|this| {
        let (cty, _) = this.scope(|this| this.comp(body));
        this.u.thunk(cty)
    });
    generator.finish()?;
    Ok(generator.u.snapshot_closed(generalized))
}

/// Whether a block of `scheme` takes `n` arguments and then produces: its
/// type is met, as an arm's is, so a type still a variable there fits.
pub(crate) fn takes(scheme: &Closed, n: usize) -> bool {
    let mut u = Unifier::new();
    let imported = u.import_closed(scheme);
    let instance = u.instantiate(imported);
    let params: Vec<_> = (0..n).map(|_| u.fresh_ty()).collect();
    let grade = u.fresh_grade();
    let result = u.fresh_ty();
    let ret = u.ret(grade, result);
    let body = u.arrows(params, ret);
    let shape = u.thunk(body);
    u.unify_ty(shape, instance).is_ok()
}

// ── Boundary site sealing ───────────────────────────────────────────────

struct SiteSealer<'a> {
    u: &'a Unifier,
    pending: &'a [(Arc<Site>, TyId)],
    unit: UnitId,
    groups: HashMap<*const GroupNode, Arc<GroupNode>>,
}

impl<'a> SiteSealer<'a> {
    fn new(u: &'a Unifier, pending: &'a [(Arc<Site>, TyId)], unit: UnitId) -> Self {
        Self {
            u,
            pending,
            unit,
            groups: HashMap::new(),
        }
    }

    fn rec_group(&mut self, group: &Arc<GroupNode>) -> Arc<GroupNode> {
        let key = Arc::as_ptr(group);
        if let Some(sealed) = self.groups.get(&key) {
            return Arc::clone(sealed);
        }
        let sealed = GroupNode::new(
            group
                .shape()
                .iter()
                .map(|(name, m)| (name.clone(), Arc::new(self.comp(m))))
                .collect::<Vec<_>>()
                .into(),
        );
        self.groups.insert(key, Arc::clone(&sealed));
        sealed
    }

    fn comp(&mut self, comp: &Comp) -> Comp {
        let item =
            match &comp.item {
                CompKind::Bind {
                    comp: rhs,
                    pattern,
                    rest,
                } => CompKind::Bind {
                    comp: Arc::new(self.comp(rhs)),
                    pattern: Arc::clone(pattern),
                    rest: Arc::new(self.comp(rest)),
                },
                CompKind::Seq { first, rest } => CompKind::Seq {
                    first: Arc::new(self.comp(first)),
                    rest: Arc::new(self.comp(rest)),
                },
                CompKind::Pipeline { stages } => CompKind::Pipeline {
                    stages: stages.iter().map(|s| Arc::new(self.comp(s))).collect(),
                },
                CompKind::Lam { param, body } => CompKind::Lam {
                    param: param.clone(),
                    body: Arc::new(self.comp(body)),
                },
                CompKind::App { head, args } => CompKind::App {
                    head: Arc::new(self.comp(head)),
                    args: args.iter().map(|arg| self.spanned_val(arg)).collect(),
                },
                CompKind::Force(value) => CompKind::Force(self.val(value)),
                CompKind::Return(value) => CompKind::Return(self.val(value)),
                CompKind::Exec(e) => CompKind::Exec(Exec {
                    head: e.head.clone(),
                    argv: self.argv(&e.argv),
                    redirects: e.redirects.map(|v| self.val(v)),
                    site: e.site.as_ref().map(|site| {
                        match self.pending.iter().find_map(|(placeholder, ty)| {
                            Arc::ptr_eq(placeholder, site).then_some(*ty)
                        }) {
                            Some(ty) => Arc::new(self.u.snapshot_site(ty, self.unit)),
                            None => Arc::clone(site),
                        }
                    }),
                }),
                CompKind::Prim(prim) => CompKind::Prim(self.prim(prim)),
                CompKind::Rec { group, index } => CompKind::Rec {
                    group: self.rec_group(group),
                    index: *index,
                },
                CompKind::Builtin { builtin, args } => CompKind::Builtin {
                    builtin: builtin.clone(),
                    args: args.clone(),
                },
                CompKind::Tilde(path) => CompKind::Tilde(path.clone()),
                CompKind::Use(module) => CompKind::Use(Arc::clone(module)),
                CompKind::If { cond, then, else_ } => CompKind::If {
                    cond: self.spanned_val(cond),
                    then: self.spanned_val(then),
                    else_: self.spanned_val(else_),
                },
                CompKind::Case { scrutinee, arms } => CompKind::Case {
                    scrutinee: self.spanned_val(scrutinee),
                    arms: arms
                        .iter()
                        .map(|arm| CaseArm {
                            tag: arm.tag.clone(),
                            body: self.spanned_val(&arm.body),
                        })
                        .collect(),
                },
                CompKind::Try { body, handler } => CompKind::Try {
                    body: self.val(body),
                    handler: self.val(handler),
                },
                CompKind::Guard {
                    acquire,
                    body,
                    release,
                } => CompKind::Guard {
                    acquire: self.val(acquire),
                    body: self.val(body),
                    release: self.val(release),
                },
                CompKind::Within { opts, body } => CompKind::Within {
                    opts: self.fields(opts),
                    body: self.val(body),
                },
                CompKind::Grant { caps, body } => CompKind::Grant {
                    caps: self.fields(caps),
                    body: self.val(body),
                },
                CompKind::Audit { body } => CompKind::Audit {
                    body: self.val(body),
                },
                CompKind::Spawn { title, body } => CompKind::Spawn {
                    title: title.as_ref().map(|t| self.spanned_val(t)),
                    body: self.val(body),
                },
                CompKind::Gather { body } => CompKind::Gather {
                    body: self.val(body),
                },
                CompKind::Redirect { body, redirects } => CompKind::Redirect {
                    body: Arc::new(self.comp(body)),
                    redirects: redirects.map(|v| self.val(v)),
                },
                CompKind::Capture(body) => CompKind::Capture(Arc::new(self.comp(body))),
            };
        Spanned::with_span(comp.span, item)
    }

    fn val(&mut self, val: &Val) -> Val {
        match val {
            Val::Thunk(comp) => Val::thunk(Arc::new(self.comp(comp.shape()))),
            Val::List(elems) => Val::list(
                elems
                    .shape()
                    .iter()
                    .map(|v| self.spanned_val(v))
                    .collect::<Vec<_>>(),
            ),
            Val::Record(entries) => Val::Record(self.fields(entries)),
            Val::Map(entries) => Val::Map(self.fields(entries)),
            Val::Variant { label, payload } => Val::Variant {
                label: label.clone(),
                payload: Box::new(self.val(payload)),
            },
            Val::Unit => Val::Unit,
            Val::String(v) => Val::String(v.clone()),
            Val::Bytes(v) => Val::Bytes(v.clone()),
            Val::Builtin(v) => Val::Builtin(Arc::clone(v)),
            Val::Handle(v) => Val::Handle(v.clone()),
            Val::Int(v) => Val::Int(*v),
            Val::Float(v) => Val::Float(*v),
            Val::Bool(v) => Val::Bool(*v),
            Val::Variable(v) => Val::Variable(v.clone()),
        }
    }

    fn prim(&mut self, prim: &Prim) -> Prim {
        match prim {
            Prim::Binary(op, lhs, rhs) => Prim::Binary(*op, self.val(lhs), self.val(rhs)),
            Prim::Negate(v) => Prim::Negate(self.val(v)),
            Prim::Not(v) => Prim::Not(self.val(v)),
            Prim::Render(v) => Prim::Render(self.val(v)),
            Prim::Concat(parts) => Prim::Concat(parts.iter().map(|v| self.val(v)).collect()),
            Prim::Decode(v) => Prim::Decode(self.val(v)),
            Prim::Index { target, key } => Prim::Index {
                target: self.val(target),
                key: Spanned::with_span(
                    key.span,
                    match &key.item {
                        Key::Data(v) => Key::Data(self.val(v)),
                        Key::Label(label) => Key::Label(label.clone()),
                        Key::Position(index) => Key::Position(*index),
                    },
                ),
            },
            Prim::Update { base, fields } => Prim::Update {
                base: self.spanned_val(base),
                fields: fields
                    .iter()
                    .map(|(name, v)| (name.clone(), self.spanned_val(v)))
                    .collect(),
            },
            Prim::List(elems) => Prim::List(elems.iter().map(|e| self.list_elem(e)).collect()),
            Prim::Map(entries) => Prim::Map(
                entries
                    .iter()
                    .map(|entry| match entry {
                        MapEntryV::Entry(k, v) => {
                            MapEntryV::Entry(self.spanned_val(k), self.spanned_val(v))
                        }
                        MapEntryV::Spread(v) => MapEntryV::Spread(self.spanned_val(v)),
                    })
                    .collect(),
            ),
        }
    }

    fn spanned_val(&mut self, value: &Spanned<Val>) -> Spanned<Val> {
        Spanned::with_span(value.span, self.val(&value.item))
    }

    fn list_elem(&mut self, elem: &ValListElem) -> ValListElem {
        match elem {
            ValListElem::Single(v) => ValListElem::Single(self.spanned_val(v)),
            ValListElem::Spread(v) => ValListElem::Spread(self.spanned_val(v)),
        }
    }

    fn argv(&mut self, argv: &Argv) -> Argv {
        argv.iter().map(|e| self.list_elem(e)).collect()
    }

    fn fields(&mut self, fields: &FieldsNode) -> Arc<FieldsNode> {
        FieldsNode::new(
            fields
                .shape()
                .iter()
                .map(|(name, value)| (name.clone(), self.spanned_val(value)))
                .collect(),
        )
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::compile::{CompileError, compile_and_typecheck};
    use crate::ir::{CommandName, CommandWord, Redirects};
    use crate::source::{FileId, Span};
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
    fn site_sealer_seals_pending_sites_and_shares_rec_groups() {
        let mut u = Unifier::new();
        let ty = u.int();
        let span = Some(Span::new(FileId::DUMMY, 0, 1));
        let placeholder = Site::placeholder();
        let boundary = Spanned::with_span(
            span,
            CompKind::Exec(Exec {
                head: CommandWord::Name(CommandName::Bare("from-json".into())),
                argv: Argv::default(),
                redirects: Redirects::default(),
                site: Some(Arc::clone(&placeholder)),
            }),
        );
        let group = GroupNode::new(vec![("f".into(), Arc::new(boundary))].into());
        let projection = Spanned::with_span(span, CompKind::Rec { group, index: 0 });
        let unit = UnitId::fresh();
        let pending = [(Arc::clone(&placeholder), ty)];
        let mut sealer = SiteSealer::new(&u, &pending, unit);
        let first = sealer.comp(&projection);
        let second = sealer.comp(&projection);
        let (CompKind::Rec { group: a, .. }, CompKind::Rec { group: b, .. }) =
            (first.item, second.item)
        else {
            panic!("expected projections")
        };
        assert!(Arc::ptr_eq(&a, &b));
        let CompKind::Exec(Exec {
            site: Some(site), ..
        }) = &a.shape()[0].1.item
        else {
            panic!("expected sealed boundary")
        };
        assert!(!Arc::ptr_eq(site, &placeholder));
        assert_eq!(site.unit, unit);
        assert_eq!(**site, u.snapshot_site(ty, unit));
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
