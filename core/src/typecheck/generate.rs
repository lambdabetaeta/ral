//! Single-pass Algorithm J inference and IR elaboration over [`Unifier`].

pub(super) mod call;
mod control;
mod data;
mod scope;

use super::SessionSchemes;
use super::env::TyEnv;
use super::error::{
    Clash, Reason, TypeError, TypeErrorKind, UnderAppliedBuiltin, UnitCall, Unwritten,
};
use super::table::{self, Key, Table};
use super::unify::{
    CompHead, CompId, GradeHead, GradeId, RowId, SchemeId, TyId, Unifier, WeakSource,
};
use crate::ir::{
    Argv, CommandName, CommandWord, Comp, CompKind, Exec, Fields, FieldsNode, GroupNode, Name,
    Pattern, Phrase, Prim, Redirects, Val, ValListElem, is_synthetic, synthetic,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::ty::{Closed, Head, Label, RefusedArg, Site};
use std::collections::HashMap;
use std::sync::Arc;

/// A `Define`'s bindings before snapshotting: live schemes in the unit's unifier.
pub(super) type LiveSchemes = Vec<(String, SchemeId)>;

/// A recursive group checked once: its members' generalized schemes and its checked node.
type RecGroup = (Box<[SchemeId]>, Arc<GroupNode>);

/// Owned because an argv obligation is checked when the unit finishes.
#[derive(Clone)]
pub(super) enum ArgvBoundary {
    InShell(String),
    Exec { command: String, handled: bool },
}

pub(super) fn sort_errors(errors: &mut [TypeError]) {
    errors.sort_by_key(|error| error.pos.map(|span| (span.file, span.start, span.end)));
}

// ── Shared CBPV node builders ───────────────────────────────────────────

fn fresh_name(counter: &mut usize, purpose: &str) -> Name {
    *counter += 1;
    synthetic(purpose, *counter)
}

pub(super) fn captured_string(body: Comp, counter: &mut usize) -> CompKind {
    let span = body.span;
    let name = fresh_name(counter, "decode");
    CompKind::bind(
        Pattern::Name(name.clone()),
        Spanned::with_span(span, CompKind::Capture(Arc::new(body))),
        Spanned::with_span(span, CompKind::Prim(Prim::Decode(Val::Variable(name)))),
    )
}

pub(super) fn eta(counter: &mut usize, n: usize) -> (Vec<Name>, Vec<Spanned<Val>>) {
    let params: Vec<Name> = (0..n).map(|_| fresh_name(counter, "eta")).collect();
    let args = params
        .iter()
        .map(|param| Spanned::synthetic(Val::Variable(param.clone())))
        .collect();
    (params, args)
}

pub(super) fn exec_node(
    head: &CommandWord,
    argv: Argv,
    redirects: Redirects<Val>,
    site: Option<Arc<Site>>,
) -> CompKind {
    CompKind::Exec(Exec {
        head: head.clone(),
        argv,
        redirects,
        site,
    })
}

fn lambda(span: Option<Span>, params: Vec<Name>, body: CompKind) -> Val {
    Val::thunk(Arc::new(lambda_comp(span, params, body)))
}

pub(super) fn lambda_comp(span: Option<Span>, params: Vec<Name>, body: CompKind) -> Comp {
    params
        .into_iter()
        .rev()
        .fold(Spanned::with_span(span, body), |body, param| {
            Spanned::with_span(
                span,
                CompKind::Lam {
                    param,
                    body: Arc::new(body),
                },
            )
        })
}

pub(super) fn boundary_block(
    name: &str,
    arity: usize,
    site: Arc<Site>,
    span: Option<Span>,
    counter: &mut usize,
) -> Val {
    let (params, args) = eta(counter, arity);
    let call = exec_node(
        &CommandWord::Name(CommandName::Bare(name.into())),
        args.into_iter().map(ValListElem::Single).collect(),
        Redirects::default(),
        Some(site),
    );
    lambda(span, params, call)
}

// ── Single-pass inferencer ──────────────────────────────────────────────

pub(super) struct Generator {
    pub(super) u: Unifier,
    pub(super) env: TyEnv,
    errors: Vec<TypeError>,
    gates: Vec<(Option<Span>, TyId, ArgvBoundary)>,
    unit_reads: Vec<(Option<Span>, TyId, UnitCall)>,
    pub(super) pending_sites: Vec<(Arc<Site>, TyId)>,
    rec_groups: HashMap<*const GroupNode, RecGroup>,
    pub(super) residual_uses: Vec<(String, TyId)>,
    pub(super) synth_counter: usize,
}

impl WithSpan for Generator {
    fn span_slot(&mut self) -> &mut Option<Span> {
        &mut self.u.at
    }
}

impl Generator {
    /// Seed at rank zero; imported residuals retain one type throughout this unit.
    pub(super) fn seeded(schemes: SessionSchemes) -> Self {
        let mut u = Unifier::new();
        assert_eq!(u.rank(), 0, "environment seeded inside a region");
        let mut env = TyEnv::new();
        env.builtins = schemes.builtins;
        for (name, scheme) in schemes.bindings {
            if let Some(closed) = scheme {
                let scheme = u.import_closed(&closed);
                let residual = closed.has_weak().then_some(closed);
                env.bind_seeded(name, scheme, residual);
            } else {
                let ty = u.fresh_ty();
                u.mark_weak(ty, &WeakSource::Host(name.as_str().into()));
                let scheme = u.monomorphic(ty);
                env.bind(name, scheme);
            }
        }
        for name in schemes.handled {
            env.bind_handler(name);
        }
        Self {
            u,
            env,
            errors: Vec::new(),
            gates: Vec::new(),
            unit_reads: Vec::new(),
            pending_sites: Vec::new(),
            rec_groups: HashMap::new(),
            residual_uses: Vec::new(),
            synth_counter: 0,
        }
    }

    pub(super) fn bind_mono(&mut self, name: String, ty: TyId) {
        let scheme = self.u.monomorphic(ty);
        self.env.bind(name, scheme);
    }

    pub(super) fn in_region_generalize(&mut self, f: impl FnOnce(&mut Self) -> TyId) -> SchemeId {
        let root = self.region(f);
        self.u.generalize(root)
    }

    pub(super) fn pending_site(&mut self, ty: TyId) -> Arc<Site> {
        let placeholder = Site::placeholder();
        self.pending_sites.push((Arc::clone(&placeholder), ty));
        placeholder
    }

    #[cfg(test)]
    pub(super) fn pending_site_ty(&self, site: &Arc<Site>) -> Option<TyId> {
        self.pending_sites
            .iter()
            .find_map(|(placeholder, ty)| Arc::ptr_eq(placeholder, site).then_some(*ty))
    }

    // ── Constraints & diagnostics ───────────────────────────────────────

    pub(super) fn equate(&mut self, a: TyId, b: TyId, why: Reason) -> bool {
        let outcome = self.u.unify_ty(a, b);
        self.held(outcome.map_err(|kind| Box::new((kind, why))), |u| {
            u.weak_source_in_ty(a).or_else(|| u.weak_source_in_ty(b))
        })
    }

    pub(super) fn equate_comp(&mut self, a: CompId, b: CompId, why: Reason) -> bool {
        let outcome = self.u.unify_comp(a, b);
        self.held(outcome.map_err(|kind| Box::new((kind, why))), |u| {
            u.weak_source_in_comp(a)
                .or_else(|| u.weak_source_in_comp(b))
        })
    }

    pub(super) fn equate_row(
        &mut self,
        a: RowId,
        b: RowId,
        why: impl FnOnce(&Unifier) -> Reason,
    ) -> bool {
        let outcome = self.u.unify_row(a, b);
        self.held(
            outcome.map_err(|kind| Box::new((kind, why(&self.u)))),
            |u| u.weak_source_in_row(a).or_else(|| u.weak_source_in_row(b)),
        )
    }

    pub(super) fn equate_held(
        &mut self,
        declared: TyId,
        found: TyId,
        table: &'static Table,
        key: &'static Key,
    ) -> bool {
        let outcome = table::unify_held(&mut self.u, table, key, declared, found);
        self.held(outcome, |u| {
            u.weak_source_in_ty(declared)
                .or_else(|| u.weak_source_in_ty(found))
        })
    }

    fn held(
        &mut self,
        outcome: Result<(), Clash>,
        weak: impl FnOnce(&Unifier) -> Option<WeakSource>,
    ) -> bool {
        let Err(clash) = outcome else {
            return true;
        };
        let (kind, why) = *clash;
        let weak = weak(&self.u);
        self.raise(TypeError {
            pos: self.u.at,
            kind: kind.reported(&why),
            reason: Some(why),
            weak,
            unit: None,
        });
        false
    }

    pub(super) fn gate(&mut self, ty: TyId, boundary: ArgvBoundary) {
        self.gates.push((self.u.at, ty, boundary));
    }

    pub(super) fn unit_read(&mut self, call: UnitCall, ty: TyId) {
        self.unit_reads.push((self.u.at, ty, call));
    }

    pub(super) fn diagnose(&mut self, kind: TypeErrorKind) {
        self.raise(TypeError {
            pos: self.u.at,
            kind,
            reason: None,
            weak: None,
            unit: None,
        });
    }

    fn raise(&mut self, error: TypeError) {
        let said = self.errors.iter().any(|previous| {
            previous.pos == error.pos
                && previous.kind.render_message() == error.kind.render_message()
        });
        if !said {
            self.errors.push(error);
        }
    }

    /// Check deferred argv gates and return any collected errors sorted by span.
    pub(super) fn finish(&mut self) -> Result<(), Vec<TypeError>> {
        assert_eq!(self.u.rank(), 0, "unit closed inside a region");
        for (pos, ty, boundary) in std::mem::take(&mut self.gates) {
            let Some(refused) = self.u.inspect_ty_head(ty).and_then(RefusedArg::of_head) else {
                continue;
            };
            let (command, handled) = match boundary {
                ArgvBoundary::Exec { command, handled } => (command, handled),
                ArgvBoundary::InShell(command) if refused == RefusedArg::Unit => (command, false),
                ArgvBoundary::InShell(_) => continue,
            };
            self.u.at = pos;
            let quoted = self.u.quote_ty(ty);
            self.diagnose(TypeErrorKind::ExecArgNotText {
                command,
                ty: quoted,
                refused,
                handled,
            });
        }
        if !self.errors.is_empty() {
            for error in &mut self.errors {
                error.unit = self.unit_reads.iter().find_map(|(pos, ty, call)| {
                    (pos.is_some()
                        && *pos == error.pos
                        && self.u.inspect_ty_head(*ty) == Some(Head::Unit))
                    .then(|| call.clone())
                });
            }
            sort_errors(&mut self.errors);
            return Err(std::mem::take(&mut self.errors));
        }
        Ok(())
    }

    // ── Computations & bindings ─────────────────────────────────────────

    pub(super) fn comp(&mut self, comp: &Comp) -> (CompId, Comp) {
        if let Some(span) = comp.span {
            *self.span_slot() = Some(span);
        }
        let (cty, item) = match &comp.item {
            CompKind::Return(value) => {
                let (ty, value) = self.val(value, None);
                (self.produces(ty), CompKind::Return(value))
            }
            CompKind::Lam { param, body } => {
                let (param_ty, body_ty, item) = self.lam(param, |this| this.comp(body));
                (self.u.fun(param_ty, body_ty), item)
            }
            CompKind::Force(value) => {
                let (ty, node) = self.val(value, None);
                (
                    self.forced(value, ty, Reason::ForceOperand),
                    CompKind::Force(node),
                )
            }
            CompKind::Bind {
                comp: rhs,
                pattern,
                rest,
            } => self.bind(pattern, rhs, |this| this.comp(rest)),
            CompKind::Seq { first, rest } => self.seq(first, |this| this.comp(rest)),
            CompKind::App { head, args } => self.app(head, args),
            CompKind::Exec(exec) => self.exec(comp, exec),
            CompKind::Pipeline { stages } => self.pipeline(stages),
            CompKind::Prim(prim) => {
                let (ty, prim) = self.prim(prim);
                (self.produces(ty), CompKind::Prim(prim))
            }
            CompKind::Rec { group, index } => self.rec(group, *index),
            CompKind::Builtin { .. } => unreachable!(
                "δ never reaches the checker: the elaborator writes none, and the doors that check a runtime body take it through `ValClos::block`, which excludes η residuals"
            ),
            CompKind::Tilde(path) => {
                let string = self.u.string();
                (self.produces(string), CompKind::Tilde(path.clone()))
            }
            CompKind::Use(module) => {
                let mut row = self.u.empty_row();
                for (name, (scheme, _)) in crate::ir::public_exports(&module.top.phrases)
                    .into_iter()
                    .rev()
                {
                    let imported = self.u.import_closed(scheme);
                    let ty = self.u.instantiate(imported);
                    row = self.u.extend_row(Label::Field(name.into()), ty, row);
                }
                let rec = self.u.record(row);
                (self.produces(rec), CompKind::Use(Arc::clone(module)))
            }
            CompKind::If { cond, then, else_ } => self.if_(cond, then, else_),
            CompKind::Case { scrutinee, arms } => self.case(scrutinee, arms),
            CompKind::Within { opts, body } => self.within(opts, body),
            CompKind::Grant { caps, body } => self.grant(caps, body),
            CompKind::Try { body, handler } => self.try_(body, handler),
            CompKind::Guard {
                acquire,
                body,
                release,
            } => self.guard(comp.span, acquire, body, release),
            CompKind::Audit { body } => self.audit(body),
            CompKind::Spawn { title, body } => self.spawn(title.as_ref(), body),
            CompKind::Gather { body } => self.gather(body),
            CompKind::Redirect { body, redirects } => self.redirect(body, redirects),
            CompKind::Capture(body) => self.capture(body),
        };
        (cty, Spanned::with_span(comp.span, item))
    }

    fn lam<T>(
        &mut self,
        param: &Name,
        body: impl FnOnce(&mut Self) -> (T, Comp),
    ) -> (TyId, T, CompKind) {
        let param_ty = self.u.fresh_ty();
        let (metadata, body) = self.scope(|this| {
            this.bind_mono(param.to_string(), param_ty);
            body(this)
        });
        (
            param_ty,
            metadata,
            CompKind::Lam {
                param: param.clone(),
                body: Arc::new(body),
            },
        )
    }

    fn bind<T>(
        &mut self,
        pattern: &Arc<Pattern>,
        rhs: &Comp,
        rest: impl FnOnce(&mut Self) -> (T, Comp),
    ) -> (T, CompKind) {
        let rhs = self.let_(pattern, rhs);
        let (metadata, rest) = rest(self);
        (
            metadata,
            CompKind::Bind {
                comp: rhs,
                pattern: Arc::clone(pattern),
                rest: Arc::new(rest),
            },
        )
    }

    fn seq<T>(&mut self, first: &Comp, rest: impl FnOnce(&mut Self) -> (T, Comp)) -> (T, CompKind) {
        let (_, first) = self.statement(first);
        let (metadata, rest) = rest(self);
        (
            metadata,
            CompKind::Seq {
                first: Arc::new(first),
                rest: Arc::new(rest),
            },
        )
    }

    pub(super) fn check(&mut self, comp: &Comp, expected: CompId, why: Reason) -> Comp {
        self.with_span(comp.span, |this| {
            if let CompKind::Lam { param, body } = &comp.item {
                let param_ty = this.u.fresh_ty();
                let result = this.u.fresh_comp();
                let shape = this.u.fun(param_ty, result);
                this.equate_comp(expected, shape, why.clone());
                let body = this.scope(|this| {
                    this.bind_mono(param.to_string(), param_ty);
                    this.check(body, result, why)
                });
                Spanned::with_span(
                    comp.span,
                    CompKind::Lam {
                        param: param.clone(),
                        body: Arc::new(body),
                    },
                )
            } else {
                let (found, node) = this.comp(comp);
                this.with_span(Self::result_span(comp), |this| {
                    this.equate_comp(expected, found, why);
                });
                node
            }
        })
    }

    pub(super) fn phrases(
        &mut self,
        phrases: &[Spanned<Phrase<()>>],
        options: Option<&'static Table>,
    ) -> Vec<Spanned<Phrase<LiveSchemes>>> {
        let Some((last, prefix)) = phrases.split_last() else {
            if let Some(table) = options {
                self.check_options(&FieldsNode::new(Fields::new()), table);
            }
            return Vec::new();
        };
        prefix
            .iter()
            .map(|phrase| (phrase, None))
            .chain(std::iter::once((last, options)))
            .map(|(phrase, options)| {
                let node = self.with_span(phrase.span, |this| match (&phrase.item, options) {
                    (Phrase::Run(comp), Some(table)) => {
                        Phrase::Run(Arc::new(this.file_options(comp, table, table.factory)))
                    }
                    (Phrase::Define { .. }, Some(table)) => {
                        let node = this.phrase(&phrase.item);
                        this.diagnose_unwritten(table, table.factory, Unwritten::Let);
                        node
                    }
                    (_, None) => this.phrase(&phrase.item),
                });
                Spanned::with_span(phrase.span, node)
            })
            .collect()
    }

    fn phrase(&mut self, phrase: &Phrase<()>) -> Phrase<LiveSchemes> {
        match phrase {
            Phrase::Define { pattern, comp, .. } => {
                let comp = self.let_(pattern, comp);
                let schemes = pattern
                    .names()
                    .into_iter()
                    .map(|name| {
                        let scheme = self
                            .env
                            .lookup_binding(name)
                            .expect("bind_pattern just bound every collected name")
                            .0;
                        (name.to_string(), scheme)
                    })
                    .collect();
                Phrase::Define {
                    pattern: Arc::clone(pattern),
                    comp,
                    schemes,
                }
            }
            Phrase::Run(comp) => {
                let (_, comp) = self.statement(comp);
                Phrase::Run(Arc::new(comp))
            }
        }
    }

    /// Decide what value a `let` or `guard` binder receives from `cty`, and
    /// whether the rhs output must be captured into a `String`.
    pub(super) fn bind_rhs(&mut self, cty: CompId) -> (TyId, bool) {
        match self.u.inspect_comp(cty) {
            CompHead::Fun(..) => (self.u.thunk(cty), false),
            CompHead::Return(GradeHead::Output, _) => (self.u.string(), true),
            CompHead::Return(GradeHead::Value, ty) => (ty, false),
            CompHead::Return(GradeHead::Free(g), ty) => {
                self.u.bind_grade_value(g);
                (ty, false)
            }
            CompHead::Free => {
                let ty = self.u.fresh_ty();
                let pure = self.u.pure(ty);
                self.equate_comp(cty, pure, Reason::Binding);
                (ty, false)
            }
        }
    }

    fn let_(&mut self, pattern: &Pattern, rhs: &Comp) -> Arc<Comp> {
        let (node, bindings) = self.with_span(rhs.span, |this| {
            this.region(|this| {
                let (cty, node) = this.comp(rhs);
                let (capture, bindings) = this.with_span(rhs.span, |this| {
                    let (bound_ty, capture) = this.bind_rhs(cty);
                    let mut bindings = Vec::new();
                    this.collect_pattern(pattern, bound_ty, &mut bindings);
                    (capture, bindings)
                });
                let node = if capture {
                    Spanned::with_span(node.span, captured_string(node, &mut this.synth_counter))
                } else {
                    node
                };
                (node, bindings)
            })
        });
        self.bind_pattern(bindings);
        self.note_called(pattern, rhs);
        Arc::new(node)
    }

    pub(super) fn statement(&mut self, comp: &Comp) -> (CompId, Comp) {
        let (cty, node) = self.comp(comp);
        self.force_discarded_shape(comp, cty);
        (cty, node)
    }

    fn bind_pattern(&mut self, bindings: Vec<(&Name, TyId)>) {
        for (name, ty) in bindings {
            let generalized = self.u.generalize(ty);
            self.env.bind(name.to_string(), generalized);
        }
    }

    fn collect_pattern<'p>(
        &mut self,
        pattern: &'p Pattern,
        ty: TyId,
        bindings: &mut Vec<(&'p Name, TyId)>,
    ) {
        match pattern {
            Pattern::Wildcard => {}
            Pattern::Name(name) => bindings.push((name, ty)),
            Pattern::List { elems, rest } => {
                let elem = self.u.fresh_ty();
                let list = self.u.list(elem);
                self.equate(ty, list, Reason::ListPattern);
                for pattern in elems {
                    self.collect_pattern(pattern, elem, bindings);
                }
                if let Some(name) = rest {
                    let rest_list = self.u.list(elem);
                    bindings.push((name, rest_list));
                }
            }
            Pattern::Record(entries) => {
                let tail = self.u.fresh_row();
                let fields: Vec<_> = entries.iter().map(|_| self.u.fresh_ty()).collect();
                let row =
                    entries
                        .iter()
                        .zip(&fields)
                        .rev()
                        .fold(tail, |row, (entry, &field_ty)| {
                            self.u
                                .extend_row(Label::Field(entry.key.clone()), field_ty, row)
                        });
                let record = self.u.record(row);
                self.equate(ty, record, Reason::RecordPattern);
                for (entry, &field_ty) in entries.iter().zip(&fields) {
                    self.collect_pattern(&entry.pattern, field_ty, bindings);
                }
            }
        }
    }

    fn rec(&mut self, group: &Arc<GroupNode>, index: usize) -> (CompId, CompKind) {
        let key = Arc::as_ptr(group);
        if !self.rec_groups.contains_key(&key) {
            let checked = self.rec_group(group);
            self.rec_groups.insert(key, checked);
        }
        let (schemes, node) = &self.rec_groups[&key];
        let (scheme, node) = (schemes[index], Arc::clone(node));
        let cty = self.instantiate_comp(&group.shape()[index].0, scheme);
        (cty, CompKind::Rec { group: node, index })
    }

    /// Every projection instantiates these schemes, so the group's own
    /// variables never reach a sibling region.
    fn rec_group(&mut self, group: &GroupNode) -> RecGroup {
        let members = group.shape();
        let (thunks, nodes) = self.region(|this| {
            let types: Vec<_> = members.iter().map(|_| this.u.fresh_comp()).collect();
            let thunks: Vec<_> = types.iter().map(|&ty| this.u.thunk(ty)).collect();
            let nodes = this.scope(|this| {
                for ((name, _), &thunk) in members.iter().zip(&thunks) {
                    let mono = this.u.monomorphic(thunk);
                    this.env.bind_recursive(name.to_string(), mono);
                }
                members
                    .iter()
                    .zip(&types)
                    .map(|((name, member), &ty)| {
                        let node = this.check(member, ty, Reason::LetRecSelf);
                        (name.clone(), Arc::new(node))
                    })
                    .collect::<Vec<_>>()
            });
            (thunks, nodes)
        });
        let schemes = thunks
            .into_iter()
            .map(|thunk| self.u.generalize(thunk))
            .collect();
        (schemes, GroupNode::new(nodes.into()))
    }

    pub(super) fn produces(&mut self, ty: TyId) -> CompId {
        let grade = self.u.fresh_grade();
        self.u.ret(grade, ty)
    }

    pub(super) fn forced(&mut self, value: &Val, ty: TyId, why: Reason) -> CompId {
        let why = match value {
            Val::Variable(name) if !is_synthetic(name) => Reason::Head {
                name: Some(name.to_string()),
            },
            _ => why,
        };
        let body = self.u.fresh_comp();
        let thunk = self.u.thunk(body);
        self.equate(ty, thunk, why);
        body
    }

    pub(super) fn extract_return(&mut self, cty: CompId) -> TyId {
        self.force_return_shape(cty, Reason::ReturnShape).1
    }

    pub(super) fn force_return_shape(&mut self, cty: CompId, why: Reason) -> (GradeId, TyId) {
        let grade = self.u.fresh_grade();
        let ty = self.u.fresh_ty();
        let ret = self.u.ret(grade, ty);
        self.equate_comp(cty, ret, why);
        (grade, ty)
    }

    pub(super) fn force_ready_shape(
        &mut self,
        comp: &Comp,
        cty: CompId,
        why: Reason,
    ) -> (GradeId, TyId) {
        let tail = Self::discard_tail(comp);
        let builtin = self.discarded_builtin_arity(tail);
        let why = match why {
            Reason::DiscardedValueShape { .. } => Reason::DiscardedValueShape { builtin },
            Reason::PipelineStageShape { .. } => Reason::PipelineStageShape { builtin },
            other => other,
        };
        self.with_span(tail.span, |this| this.force_return_shape(cty, why))
    }

    pub(super) fn force_discarded_shape(&mut self, comp: &Comp, cty: CompId) {
        self.force_ready_shape(comp, cty, Reason::DiscardedValueShape { builtin: None });
    }

    fn discard_tail(mut comp: &Comp) -> &Comp {
        while let CompKind::Bind { rest, .. } | CompKind::Seq { rest, .. } = &comp.item {
            comp = rest;
        }
        comp
    }

    fn discarded_builtin_arity(&self, comp: &Comp) -> Option<UnderAppliedBuiltin> {
        let CompKind::Exec(exec) = &comp.item else {
            return None;
        };
        let CommandWord::Name(CommandName::Bare(name)) = &exec.head else {
            return None;
        };
        if self.env.lookup_binding(name).is_some() {
            return None;
        }
        let entry = self.env.builtins.value(name)?;
        Some(UnderAppliedBuiltin {
            name: name.to_string(),
            expected: entry.fixed_arity(),
            got: exec.argv.arity().unwrap_or(0),
        })
    }

    pub(super) fn result_span(comp: &Comp) -> Option<Span> {
        let comp = Self::discard_tail(comp);
        match &comp.item {
            CompKind::Lam { body, .. } => Self::result_span(body),
            _ => comp.span,
        }
    }

    fn note_called(&mut self, pattern: &Pattern, rhs: &Comp) {
        if let Pattern::Name(name) = pattern
            && !is_synthetic(name)
            && let Some(callee) = Self::called_head(rhs)
        {
            self.env.note_called(name.to_string(), callee);
        }
    }

    /// The variable `comp` forces, when it is `!$x` (or a bare call of `x`).
    pub(super) fn forced_variable(comp: &Comp) -> Option<&str> {
        match &comp.item {
            CompKind::Force(Val::Variable(name)) if !is_synthetic(name) => Some(name),
            _ => None,
        }
    }

    fn called_head(rhs: &Comp) -> Option<String> {
        match &Self::discard_tail(rhs).item {
            CompKind::Pipeline { stages } => {
                stages.last().and_then(|stage| Self::called_head(stage))
            }
            CompKind::Force(Val::Variable(name)) if !is_synthetic(name) => Some(name.to_string()),
            CompKind::App { head, .. } => Self::called_head(head),
            CompKind::Exec(exec) => Some(exec.head.name().written().into_owned()),
            _ => None,
        }
    }

    pub(super) fn region<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.u.enter();
        let result = f(self);
        self.u.exit();
        result
    }

    pub(super) fn scope<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = *self.span_slot();
        self.env.push();
        let result = f(self);
        self.env.pop();
        *self.span_slot() = saved;
        result
    }

    pub(super) fn note_residual_use(&mut self, name: &str, residual: Option<&Closed>, ty: TyId) {
        let Some(closed) = residual else {
            return;
        };
        if !self.residual_uses.iter().any(|(n, _)| n == name) {
            self.residual_uses.push((name.to_owned(), ty));
            if closed.delays_weak() {
                self.diagnose(TypeErrorKind::DelayedResidual {
                    name: name.to_owned(),
                    scheme: Arc::clone(closed.scheme()),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::FieldPattern;
    use crate::path::TildePath;
    use crate::source::FileId;
    use crate::syntax::parser::parse;
    use crate::ty::{CompTy, Grade, Ty};
    use crate::typecheck::Manifest;
    use crate::{elaborator::elaborate, typecheck};

    pub(super) fn error_codes(src: &str) -> Vec<&'static str> {
        error_codes_seeded(src, Vec::new())
    }

    /// `src` checked against a session holding `bindings`, which the
    /// elaborator is not told of, so a head naming one reaches the checker as
    /// an `Exec`.
    pub(super) fn error_codes_seeded(
        src: &str,
        bindings: Vec<(String, Option<Closed>)>,
    ) -> Vec<&'static str> {
        let ast = parse(src).unwrap_or_else(|e| panic!("parse error in {src:?}: {e:?}"));
        let comp = elaborate(&ast, [], None, &mut crate::compile::no_modules)
            .unwrap_or_else(|e| panic!("elaborate error in {src:?}: {e:?}"));
        let schemes = SessionSchemes {
            bindings,
            ..crate::test_helper::core_schemes()
        };
        typecheck(&comp, schemes, crate::typecheck::Unit::Script)
            .err()
            .unwrap_or_default()
            .iter()
            .map(|e| e.kind.code())
            .collect()
    }

    pub(super) fn solved(mut generator: Generator) -> Unifier {
        generator
            .finish()
            .unwrap_or_else(|errors| panic!("{errors:?}"));
        generator.u
    }

    pub(super) fn refused(mut generator: Generator) -> (Unifier, Vec<TypeError>) {
        let Err(errors) = generator.finish() else {
            panic!("the unit must be refused")
        };
        (generator.u, errors)
    }

    pub(super) fn assert_solved_type(u: &Unifier, actual: TyId, expected: &Ty) {
        assert_eq!(u.quote_ty(actual), *expected);
    }

    pub(super) fn assert_solved_comp(u: &Unifier, actual: CompId, expected: &CompTy) {
        assert_eq!(u.quote_comp(actual), *expected);
    }

    pub(super) fn generator() -> Generator {
        Generator::seeded(SessionSchemes::new(Manifest::default()))
    }

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    fn tilde(start: u32) -> Comp {
        Spanned::new(at(start), CompKind::Tilde(TildePath { suffix: None }))
    }

    fn binding(generator: &mut Generator, name: &str) -> TyId {
        let scheme = generator.env.lookup_binding(name).expect("bound name").0;
        generator.u.instantiate(scheme)
    }

    #[test]
    fn define_rhs_resolves_directly_and_exports_the_environment_type() {
        let mut generator = generator();
        let source = Spanned::new(
            at(0),
            Phrase::Define {
                pattern: Arc::new(Pattern::Name("home".into())),
                comp: Arc::new(tilde(1)),
                schemes: (),
            },
        );
        let phrases = generator.phrases(&[source], None);
        assert_eq!(phrases[0].span, Some(at(0)));
        let Phrase::Define { comp, schemes, .. } = &phrases[0].item else {
            panic!("definition preserved")
        };
        assert_eq!(
            schemes[0].1,
            generator.env.lookup_binding("home").unwrap().0
        );
        assert!(matches!(comp.item, CompKind::Tilde(_)));
        assert_eq!(comp.span, Some(at(1)));
        let home = binding(&mut generator, "home");
        let u = solved(generator);
        assert_eq!(u.quote_ty(home), Ty::string());
    }

    #[test]
    fn check_lambda_equates_its_shape_at_the_lambda_before_checking_the_body() {
        let mut generator = generator();
        let source = Spanned::new(
            at(1),
            CompKind::Lam {
                param: "arg".into(),
                body: Arc::new(tilde(2)),
            },
        );
        let expected = {
            let s = generator.u.string();
            generator.u.pure(s)
        };
        let node = generator.check(&source, expected, Reason::Argument);
        assert_eq!(node.span, Some(at(1)));
        assert!(generator.env.lookup_binding("arg").is_none());
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].pos, Some(at(1)));
        assert!(matches!(errors[0].reason, Some(Reason::Argument)));
    }

    #[test]
    fn pattern_binders_generalise_only_after_their_region_closes() {
        let mut generator = generator();
        let pattern = Pattern::Record(vec![FieldPattern {
            key: "items".into(),
            pattern: Pattern::List {
                elems: vec![Pattern::Name("first".into()), Pattern::Wildcard],
                rest: Some("rest".into()),
            },
        }]);
        let bindings = generator.region(|this| {
            let ty = this.u.fresh_ty();
            let mut bindings = Vec::new();
            this.collect_pattern(&pattern, ty, &mut bindings);
            bindings
        });
        generator.bind_pattern(bindings);
        let first = binding(&mut generator, "first");
        let rest = binding(&mut generator, "rest");
        let int = generator.u.int();
        let bool_list = {
            let b = generator.u.bool();
            generator.u.list(b)
        };
        assert!(generator.equate(first, int, Reason::ListPattern));
        assert!(generator.equate(rest, bool_list, Reason::ListPattern));
        solved(generator);
    }

    #[test]
    fn pattern_reachable_from_an_older_unknown_stays_monomorphic() {
        let mut generator = generator();
        let older = generator.u.fresh_ty();
        let pattern = Pattern::List {
            elems: vec![Pattern::Name("item".into())],
            rest: None,
        };
        let bindings = generator.region(|this| {
            let mut bindings = Vec::new();
            this.collect_pattern(&pattern, older, &mut bindings);
            bindings
        });
        generator.bind_pattern(bindings);
        let first = binding(&mut generator, "item");
        let second = binding(&mut generator, "item");
        let int = generator.u.int();
        let bool_ = generator.u.bool();
        assert!(generator.equate(first, int, Reason::ListPattern));
        assert!(!generator.equate(second, bool_, Reason::ListPattern));
        assert_eq!(refused(generator).1.len(), 1);
    }

    #[test]
    fn rec_sibling_lets_share_one_group_and_restore_shadowed_bindings() {
        let mut generator = generator();
        let original_ty = generator.u.string();
        let original = generator.u.monomorphic(original_ty);
        generator.env.bind("self".into(), original);
        let group = GroupNode::new(
            vec![(
                "self".into(),
                Arc::new(Spanned::new(
                    at(1),
                    CompKind::Lam {
                        param: "x".into(),
                        body: Arc::new(tilde(2)),
                    },
                )),
            )]
            .into(),
        );
        let source = Spanned::new(at(0), CompKind::Rec { group, index: 0 });
        let first = generator.let_(&Pattern::Name("first".into()), &source);
        let second = generator.let_(&Pattern::Name("second".into()), &source);
        let group_of = |node: &Comp| {
            let CompKind::Rec { group, .. } = &node.item else {
                panic!("rec projection")
            };
            Arc::clone(group)
        };
        assert!(Arc::ptr_eq(&group_of(&first), &group_of(&second)));
        assert_eq!(generator.env.lookup_binding("self").unwrap().0, original);
        for name in ["first", "second"] {
            for param in [Ty::int(), Ty::bool()] {
                let instance = binding(&mut generator, name);
                let expected = generator.u.embed_ty(&Ty::thunk(CompTy::arrows(
                    [param],
                    CompTy::pure(Ty::string()),
                )));
                assert!(generator.equate(instance, expected, Reason::LetRecSelf));
            }
        }
        solved(generator);
    }

    #[test]
    fn rec_sibling_constraining_its_projection_leaves_the_next_polymorphic() {
        let mut generator = generator();
        let group = GroupNode::new(
            vec![(
                "self".into(),
                Arc::new(Spanned::new(
                    at(1),
                    CompKind::Lam {
                        param: "x".into(),
                        body: Arc::new(tilde(2)),
                    },
                )),
            )]
            .into(),
        );
        let projection = Arc::new(Spanned::new(at(0), CompKind::Rec { group, index: 0 }));
        let applied = Spanned::new(
            at(3),
            CompKind::App {
                head: Arc::clone(&projection),
                args: [Spanned::new(at(4), Val::Int(1))].into(),
            },
        );
        generator.let_(&Pattern::Name("applied".into()), &applied);
        generator.let_(&Pattern::Name("other".into()), &projection);
        let other = binding(&mut generator, "other");
        let expected = generator.u.embed_ty(&Ty::thunk(CompTy::arrows(
            [Ty::bool()],
            CompTy::pure(Ty::string()),
        )));
        assert!(generator.equate(other, expected, Reason::LetRecSelf));
        solved(generator);
    }

    #[test]
    fn forced_and_producer_shapes_are_equations_with_fresh_parts() {
        let mut generator = generator();
        let ty = generator.u.fresh_ty();
        let body = generator.forced(&Val::Variable("f".into()), ty, Reason::ForceOperand);
        let cmd = generator.u.command();
        generator.equate_comp(body, cmd, Reason::Argument);
        let (grade, ret_ty) = generator.force_return_shape(body, Reason::ReturnShape);
        let producer = generator.u.ret(grade, ret_ty);
        let u = solved(generator);
        assert_solved_type(&u, ty, &Ty::thunk(CompTy::command()));
        assert_eq!(u.quote_ty(ret_ty), Ty::unit());
        assert_solved_comp(&u, producer, &CompTy::ret(Grade::Output, Ty::unit()));
    }

    #[test]
    fn forced_named_non_thunk_is_reported_at_the_written_use() {
        let mut generator = generator();
        generator.with_span(Some(at(3)), |this| {
            let s = this.u.string();
            this.forced(&Val::Variable("f".into()), s, Reason::ForceOperand);
        });
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].pos, Some(at(3)));
        assert_eq!(errors[0].kind.code(), "T0072");
    }

    #[test]
    fn scope_preserves_span_scheme_identity_and_name_supply() {
        let mut scratch = Unifier::new();
        let weak_var = scratch.fresh_ty();
        scratch.mark_weak(weak_var, &WeakSource::Residual);
        let weak_scheme = scratch.monomorphic(weak_var);
        let stored = scratch.snapshot_closed(weak_scheme);
        let mut generator = Generator::seeded(SessionSchemes {
            bindings: vec![("imported".into(), Some(stored.clone()))],
            ..SessionSchemes::new(Manifest::default())
        });
        let imported_scheme = generator.env.lookup_binding("imported").unwrap().0;
        *generator.span_slot() = Some(at(1));
        let first = fresh_name(&mut generator.synth_counter, "eta");
        generator.scope(|this| {
            let s = this.u.string();
            this.bind_mono("imported".into(), s);
            *this.span_slot() = Some(at(2));
            assert_ne!(fresh_name(&mut this.synth_counter, "eta"), first);
        });
        assert_eq!(*generator.span_slot(), Some(at(1)));
        let (restored_scheme, restored_residual) =
            generator.env.lookup_binding("imported").unwrap().clone();
        assert_eq!(restored_scheme, imported_scheme);
        assert_eq!(restored_residual.as_ref(), Some(&stored));
        let ty = generator.u.instantiate(restored_scheme);
        generator.note_residual_use("imported", restored_residual.as_ref(), ty);
        generator.note_residual_use("imported", restored_residual.as_ref(), ty);
        assert_eq!(generator.residual_uses.len(), 1);
        assert_eq!(generator.synth_counter, 2);
    }
}
