//! Single-pass Algorithm J inference and IR elaboration over [`Unifier`].

pub(super) mod call;
mod control;
mod data;
mod scope;

use super::builtins::{Decl, Manifest};
use super::env::TyEnv;
use super::error::{Clash, Commitment, Reason, TypeError, TypeErrorKind, UnitCall, Unwritten};
use super::table::{self, Table};
use super::unify::{CompHead, CompId, GradeHead, GradeId, RowId, SchemeId, TOP, TyId, Unifier};
use super::{SessionSchemes, Unit};
use crate::ir::{
    CommandName, CommandWord, Comp, CompKind, DefineSchemes, Exec, FieldMap, Fields, FieldsNode,
    GroupNode, Phrase, Prim, SiteMap, Toplevel, Val, ValListElem, argv_arity, is_synthetic,
    public_exports, synthetic,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::{Name, Pattern, Redirects};
use crate::ty::{Head, Label, RefusedArg, Scheme, Site, UnitId};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A `Define`'s bindings before snapshotting: live schemes in the unit's unifier.
pub(super) type LiveSchemes = DefineSchemes<SchemeId>;

/// A recursive group checked once: its pinned source, member schemes, and checked node.
type RecGroup = (Arc<GroupNode>, Box<[SchemeId]>, Arc<GroupNode>);

/// `None` synthesises; `Some((expected, why))` checks, refusing a mismatch under `why`.
pub(super) type Expected<'r> = Option<(CompId, &'r Reason)>;

/// An equation a key owes: at a span, `declared` against `found`, a clash
/// worded by the reason.
pub(super) type Owed = (Option<Span>, TyId, TyId, Reason);

/// Owned because an argv obligation is checked when the unit finishes.
#[derive(Clone)]
pub(super) enum ArgvBoundary {
    InShell(String),
    Exec { command: String, handled: bool },
}

/// How a `let` or `guard` binder receives what its right-hand side produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BindMode {
    Run,
    /// The right-hand side is function-typed: its written prefix runs, and its tail is bound as a thunk.
    Suspend,
    /// The output is captured and decoded into a `String`.
    Capture,
}

fn sort_errors(errors: &mut [TypeError]) {
    errors.sort_by_key(|error| error.pos.map(|span| (span.file, span.start, span.end)));
}

// ── Shared CBPV node builders ───────────────────────────────────────────

fn fresh_name(counter: &mut usize, purpose: &str) -> Name {
    *counter += 1;
    synthetic(purpose, *counter)
}

/// The variable `value` names as written, not one the elaborator made.
pub(super) fn written(value: &Val) -> Option<&str> {
    match value {
        Val::Variable(name) if !is_synthetic(name) => Some(name.as_ref()),
        _ => None,
    }
}

/// Written fields ordered by their value spans; `Fields` itself is alphabetical.
pub(super) fn in_span_order(fields: &Fields) -> Vec<(&Name, &Spanned<Val>)> {
    let mut written: Vec<_> = fields.entries().collect();
    written.sort_by_key(|(_, value)| value.span.map(|span| span.start));
    written
}

/// `node` as a binder of `mode` receives it: the checker's two coercions.
pub(super) fn coerced(node: Comp, mode: BindMode, counter: &mut usize) -> Comp {
    match mode {
        BindMode::Run => node,
        BindMode::Suspend => suspended(node),
        BindMode::Capture => Spanned::with_span(node.span, captured_string(node, counter)),
    }
}

fn captured_string(body: Comp, counter: &mut usize) -> CompKind {
    let span = body.span;
    let name = fresh_name(counter, "decode");
    CompKind::bind(
        Pattern::Name(name.clone()),
        Spanned::with_span(span, CompKind::Capture(Arc::new(body))),
        Spanned::with_span(span, CompKind::Prim(Prim::Decode(Val::Variable(name)))),
    )
}

/// `comp` with the tail `T` of its written spine (`to`, `;`, a block forced in
/// place) replaced by `return {T}`, by `(M to y. T) to x. N ≡ M to y. (T to x. N)`
/// for `y ∉ fv(N)`, and `force {M} ≡ M`.
fn suspended(comp: Comp) -> Comp {
    let Spanned { span, item } = comp;
    let item = match item {
        CompKind::Bind {
            comp,
            pattern,
            rest,
        } => CompKind::Bind {
            comp,
            pattern,
            rest: Arc::new(suspended(Arc::unwrap_or_clone(rest))),
        },
        CompKind::Seq { first, rest } => CompKind::Seq {
            first,
            rest: Arc::new(suspended(Arc::unwrap_or_clone(rest))),
        },
        CompKind::Force(Val::Thunk(block)) => {
            CompKind::Force(Val::thunk(Arc::new(suspended(Comp::clone(block.shape())))))
        }
        tail => CompKind::Return(Val::thunk(Arc::new(Spanned::with_span(span, tail)))),
    };
    Spanned::with_span(span, item)
}

pub(super) fn exec_node(
    head: &CommandWord,
    argv: Box<[ValListElem]>,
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

/// `exec` awaiting `missing` more arguments, η-expanded into a function of them.
pub(super) fn eta_exec(
    mut exec: Exec,
    missing: usize,
    span: Option<Span>,
    counter: &mut usize,
) -> Comp {
    let params: Vec<Name> = (0..missing).map(|_| fresh_name(counter, "eta")).collect();
    if !params.is_empty() {
        let mut argv = exec.argv.into_vec();
        argv.extend(
            params
                .iter()
                .map(|param| ValListElem::Single(Spanned::synthetic(Val::Variable(param.clone())))),
        );
        exec.argv = argv.into_boxed_slice();
    }
    lambda_comp(span, params, CompKind::Exec(exec))
}

/// The head `comp` finally calls, by the name it is written with.
pub(super) fn called_head(comp: &Comp) -> Option<String> {
    match &Generator::discard_tail(comp).item {
        CompKind::Pipeline { stages } => stages.last().and_then(|stage| called_head(stage)),
        CompKind::Force(value) => written(value).map(str::to_owned),
        CompKind::App { head, .. } => called_head(head),
        CompKind::Exec(exec) => Some(exec.head.name().written().into_owned()),
        _ => None,
    }
}

// ── Single-pass inferencer ──────────────────────────────────────────────

pub(super) struct Generator {
    pub(super) u: Unifier,
    pub(super) env: TyEnv,
    pub(super) builtins: Manifest,
    errors: Vec<TypeError>,
    /// Each error's position and message, so none is raised twice.
    said: HashSet<(Option<Span>, String)>,
    gates: Vec<(Option<Span>, TyId, ArgvBoundary)>,
    unit_reads: Vec<(Option<Span>, TyId, UnitCall)>,
    /// Where `bind_rhs` decided an undescribed computation returns a value,
    /// with the head it ran.
    commitments: HashMap<Span, Option<String>>,
    /// Each boundary placeholder by address, held so the address stays its own.
    pending_sites: HashMap<*const Site, (Arc<Site>, TyId)>,
    rec_groups: HashMap<*const GroupNode, RecGroup>,
    /// Builtin names are unique in a manifest, so a name keys its import.
    builtin_schemes: HashMap<Cow<'static, str>, SchemeId>,
    residual_uses: Vec<(Name, TyId)>,
    pub(super) synth_counter: usize,
}

impl WithSpan for Generator {
    fn span_slot(&mut self) -> &mut Option<Span> {
        &mut self.u.at
    }
}

impl Generator {
    /// Seed at top-level rank; imported residuals retain one type throughout this unit.
    pub(super) fn seeded(schemes: SessionSchemes) -> Self {
        let mut u = Unifier::new();
        let mut env = TyEnv::new();
        for (name, closed) in schemes.bindings {
            let scheme = u.import_scheme(&closed);
            let residual = closed.has_weak().then_some(closed);
            env.bind_seeded(name, scheme, residual);
        }
        for name in schemes.handled {
            env.bind_handler(name);
        }
        Self {
            u,
            env,
            builtins: schemes.builtins,
            errors: Vec::new(),
            said: HashSet::new(),
            gates: Vec::new(),
            unit_reads: Vec::new(),
            commitments: HashMap::new(),
            pending_sites: HashMap::new(),
            rec_groups: HashMap::new(),
            builtin_schemes: HashMap::new(),
            residual_uses: Vec::new(),
            synth_counter: 0,
        }
    }

    pub(super) fn bind_mono(&mut self, name: Name, ty: TyId) {
        let scheme = self.u.monomorphic(ty);
        self.env.bind(name, scheme);
    }

    /// `f` in a fresh region, with the types it names generalised once the
    /// region closes.
    pub(super) fn generalizing<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> (T, Vec<TyId>),
    ) -> (T, Vec<SchemeId>) {
        self.u.enter();
        let (result, tys) = f(self);
        self.u.exit();
        let schemes = tys.into_iter().map(|ty| self.u.generalize(ty)).collect();
        (result, schemes)
    }

    /// `entry`'s declared scheme, imported once per unit.
    pub(super) fn builtin_scheme(&mut self, entry: &Decl) -> SchemeId {
        *self
            .builtin_schemes
            .entry(entry.name.clone())
            .or_insert_with(|| self.u.import_scheme(entry.scheme()))
    }

    pub(super) fn pending_site(&mut self, ty: TyId) -> Arc<Site> {
        let placeholder = Site::placeholder();
        self.pending_sites
            .insert(Arc::as_ptr(&placeholder), (Arc::clone(&placeholder), ty));
        placeholder
    }

    #[cfg(test)]
    pub(super) fn pending_site_ty(&self, site: &Arc<Site>) -> Option<TyId> {
        self.pending_sites
            .get(&Arc::as_ptr(site))
            .map(|&(_, ty)| ty)
    }

    #[cfg(test)]
    pub(super) fn residual_use_count(&self) -> usize {
        self.residual_uses.len()
    }

    // ── Constraints & diagnostics ───────────────────────────────────────

    pub(super) fn equate(&mut self, a: TyId, b: TyId, why: &Reason) -> bool {
        self.equate_with(a, b, || why.clone())
    }

    pub(super) fn equate_with(&mut self, a: TyId, b: TyId, why: impl FnOnce() -> Reason) -> bool {
        let outcome = self.u.unify_ty(a, b);
        self.held(outcome.map_err(|err| Box::new((*err, why()))))
    }

    pub(super) fn equate_comp(&mut self, a: CompId, b: CompId, why: &Reason) -> bool {
        self.equate_comp_with(a, b, || why.clone())
    }

    pub(super) fn equate_comp_with(
        &mut self,
        a: CompId,
        b: CompId,
        why: impl FnOnce() -> Reason,
    ) -> bool {
        let outcome = self.u.unify_comp(a, b);
        self.held(outcome.map_err(|err| Box::new((*err, why()))))
    }

    pub(super) fn equate_row(
        &mut self,
        a: RowId,
        b: RowId,
        why: impl FnOnce(&Unifier) -> Reason,
    ) -> bool {
        let outcome = self.u.unify_row(a, b);
        let outcome = outcome.map_err(|err| Box::new((*err, why(&self.u))));
        self.held(outcome)
    }

    /// `owed` as one transaction: the first equation to clash is reported
    /// at its own span, and none of them holds.
    pub(super) fn equate_as(&mut self, owed: &[Owed]) -> bool {
        let at = self.u.at;
        let outcome = self.u.transactional(|u| {
            owed.iter().try_for_each(|(span, declared, found, why)| {
                u.at = *span;
                table::unify_as(u, why, *declared, *found).map_err(|clash| (*span, clash))
            })
        });
        self.u.at = at;
        match outcome {
            Ok(()) => true,
            Err((span, clash)) => self.with_span(span, |this| this.held(Err(clash))),
        }
    }

    pub(super) fn equate_comp_as(&mut self, declared: CompId, found: CompId, why: &Reason) -> bool {
        let outcome = table::unify_comp_as(&mut self.u, why, declared, found);
        self.held(outcome)
    }

    fn held(&mut self, outcome: Result<(), Clash>) -> bool {
        let Err(clash) = outcome else {
            return true;
        };
        let (err, why) = *clash;
        let committed = err
            .committed_at
            .filter(|_| err.kind.is_shape_clash())
            .and_then(|at| {
                self.commitments.get(&at).map(|head| Commitment {
                    at,
                    head: head.clone(),
                })
            });
        self.raise(TypeError {
            pos: self.u.at,
            kind: err.kind.reported(&why),
            reason: Some(why),
            weak: err.weak,
            unit: None,
            committed,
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
            committed: None,
        });
    }

    fn raise(&mut self, error: TypeError) {
        if self.said.insert((error.pos, error.message())) {
            self.errors.push(error);
        }
    }

    /// Check deferred argv gates and return any collected errors sorted by span.
    fn check_gates_and_errors(&mut self) -> Result<(), Vec<TypeError>> {
        assert_eq!(self.u.rank(), TOP, "unit closed inside a region");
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
            let shown = self.u.show_tys([ty]);
            self.diagnose(TypeErrorKind::ExecArgNotText {
                command,
                ty: shown,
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

    pub(super) fn finish(
        mut self,
        pending: Vec<Spanned<Phrase<LiveSchemes>>>,
        unit: Unit,
    ) -> Result<Toplevel, Vec<TypeError>> {
        self.check_gates_and_errors()?;
        let Self {
            u,
            pending_sites,
            residual_uses,
            ..
        } = self;
        if matches!(unit, Unit::Module) {
            let mut errors = undecided_exports(&u, &pending);
            if !errors.is_empty() {
                sort_errors(&mut errors);
                return Err(errors);
            }
        }
        let unit_id = UnitId::fresh();
        let seal = |site: &Arc<Site>| {
            let (_, ty) = pending_sites.get(&Arc::as_ptr(site)).expect(
                "every checked `Exec` site is a placeholder `Generator::pending_site` minted",
            );
            Arc::new(u.snapshot_site(*ty, unit_id))
        };
        let mut sites = (!pending_sites.is_empty()).then(|| SiteMap::new(seal));
        let mut sealed = |comp: Arc<Comp>| match &mut sites {
            Some(sites) => Arc::new(sites.comp(&comp)),
            None => comp,
        };
        let phrases = pending
            .into_iter()
            .map(|phrase| {
                phrase.map(|item| match item {
                    Phrase::Define {
                        pattern,
                        comp,
                        schemes,
                    } => Phrase::Define {
                        pattern,
                        comp: sealed(comp),
                        schemes: schemes
                            .into_iter()
                            .map(|(name, scheme)| (name, u.snapshot_scheme(scheme)))
                            .collect(),
                    },
                    Phrase::Run(comp) => Phrase::Run(sealed(comp)),
                })
            })
            .collect();
        let admits = residual_uses
            .into_iter()
            .map(|(name, ty)| (name, Arc::new(u.snapshot_site(ty, unit_id))))
            .collect();
        Ok(Toplevel { phrases, admits })
    }

    // ── Computations & bindings ─────────────────────────────────────────

    pub(super) fn comp(&mut self, comp: &Comp) -> (CompId, Comp) {
        self.comp_in(comp, None)
    }

    pub(super) fn check(&mut self, comp: &Comp, expected: CompId, why: &Reason) -> Comp {
        self.comp_in(comp, Some((expected, why))).1
    }

    /// Tail positions inherit `expected`, so each arm of a join sees what its
    /// context and the earlier arms decided; elsewhere the synthesised type
    /// meets `expected` at `comp`. Checking yields `expected` itself.
    fn comp_in(&mut self, comp: &Comp, expected: Expected<'_>) -> (CompId, Comp) {
        self.with_span(comp.span, |this| {
            let (cty, item) = match &comp.item {
                CompKind::Lam { param, body } => this.lam_in(param, body, expected),
                CompKind::Bind {
                    comp: rhs,
                    pattern,
                    rest,
                } => {
                    let rhs = this.let_(pattern, rhs);
                    this.bind(pattern, rhs, |this| this.comp_in(rest, expected))
                }
                CompKind::Seq { first, rest } => {
                    this.seq(first, |this| this.comp_in(rest, expected))
                }
                CompKind::If { cond, then, else_ } => this.if_(cond, then, else_, expected),
                CompKind::Case { scrutinee, arms } => this.case(scrutinee, arms, expected),
                CompKind::Try { body, handler } => this.try_(body, handler, expected),
                CompKind::Guard {
                    acquire,
                    body,
                    release,
                } => this.guard(comp.span, acquire, body, release, expected),
                CompKind::Within { opts, body } => this.within(opts, body, expected),
                CompKind::Grant { caps, body } => this.grant(caps, body, expected),
                CompKind::Gather { body } => this.gather(body, expected),
                // Checking per field preserves the expected record's constraints
                // while attaching blame to each written value.
                CompKind::Return(value @ (Val::Record(_) | Val::Unit))
                    if let Some((cty, &Reason::Declared(table))) = expected
                        && let CompHead::Return(_, record) = this.u.inspect_comp(cty) =>
                {
                    let value = this.written_options(value, table, Some(record));
                    (cty, CompKind::Return(value))
                }
                _ => {
                    let (found, item) = this.synth(comp);
                    (this.meet(comp, found, expected), item)
                }
            };
            (cty, Spanned::with_span(comp.span, item))
        })
    }

    fn meet(&mut self, comp: &Comp, found: CompId, expected: Expected<'_>) -> CompId {
        let Some((expected, why)) = expected else {
            return found;
        };
        let outcome = table::unify_comp_as(&mut self.u, why, expected, found);
        let outcome = outcome.map_err(|clash| {
            let (err, why) = *clash;
            Box::new((err, self.refused_at(comp, why)))
        });
        self.held(outcome);
        expected
    }

    /// `why`, naming the builtin `comp` leaves waiting for arguments when
    /// `why` refuses a non-producer.
    fn refused_at(&self, comp: &Comp, why: Reason) -> Reason {
        match why {
            Reason::DiscardedValueShape { builtin: None } => Reason::DiscardedValueShape {
                builtin: self.discarded_builtin_arity(comp),
            },
            Reason::PipelineStageShape { builtin: None } => Reason::PipelineStageShape {
                builtin: self.discarded_builtin_arity(comp),
            },
            other => other,
        }
    }

    /// The forms without a tail position.
    fn synth(&mut self, comp: &Comp) -> (CompId, CompKind) {
        match &comp.item {
            CompKind::Return(value) => {
                let (ty, value) = self.val(value, None);
                (self.produces(ty), CompKind::Return(value))
            }
            CompKind::Force(value) => {
                let (ty, node) = self.val(value, None);
                (
                    self.forced(value, ty, &Reason::ForceOperand),
                    CompKind::Force(node),
                )
            }
            CompKind::App { head, args } => self.app(head, args),
            CompKind::Exec(exec) => self.exec(comp, exec),
            CompKind::Pipeline { stages } => self.pipeline(stages),
            CompKind::Prim(prim) => {
                let (ty, prim) = self.prim(prim);
                (self.produces(ty), CompKind::Prim(prim))
            }
            CompKind::Rec { group, index } => self.rec(group, *index),
            CompKind::Tilde(path) => {
                let string = self.u.string();
                (self.produces(string), CompKind::Tilde(path.clone()))
            }
            CompKind::Use(module) => {
                let mut row = self.u.empty_row();
                for (name, (scheme, _)) in public_exports(&module.top.phrases).into_iter().rev() {
                    let imported = self.u.import_scheme(scheme);
                    let ty = self.u.instantiate(imported);
                    row = self.u.extend_row(Label::Field(name.clone()), ty, row);
                }
                let rec = self.u.record(row);
                (self.produces(rec), CompKind::Use(Arc::clone(module)))
            }
            CompKind::Audit { body } => self.audit(body),
            CompKind::Spawn { title, body } => self.spawn(title.as_ref(), body),
            CompKind::Redirect { body, redirects } => self.redirect(body, redirects),
            CompKind::Capture(body) => self.capture(body),
            CompKind::Lam { .. }
            | CompKind::Bind { .. }
            | CompKind::Seq { .. }
            | CompKind::If { .. }
            | CompKind::Case { .. }
            | CompKind::Try { .. }
            | CompKind::Guard { .. }
            | CompKind::Within { .. }
            | CompKind::Grant { .. }
            | CompKind::Gather { .. } => unreachable!("`comp_in` threads every tail form"),
        }
    }

    fn lam_in(&mut self, param: &Name, body: &Comp, expected: Expected<'_>) -> (CompId, CompKind) {
        let param_ty = self.u.fresh_ty();
        let body_expected = expected.map(|(cty, why)| {
            let result = self.u.fresh_comp();
            let shape = self.u.fun(param_ty, result);
            self.equate_comp(cty, shape, why);
            (result, why)
        });
        let (body_ty, item) = self.lam(param, param_ty, |this| this.comp_in(body, body_expected));
        let cty = match expected {
            Some((cty, _)) => cty,
            None => self.u.fun(param_ty, body_ty),
        };
        (cty, item)
    }

    fn lam<T>(
        &mut self,
        param: &Name,
        param_ty: TyId,
        body: impl FnOnce(&mut Self) -> (T, Comp),
    ) -> (T, CompKind) {
        let (metadata, body) = self.scope(|this| {
            this.bind_mono(param.clone(), param_ty);
            body(this)
        });
        (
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
        rhs: Arc<Comp>,
        rest: impl FnOnce(&mut Self) -> (T, Comp),
    ) -> (T, CompKind) {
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

    pub(super) fn phrases(
        &mut self,
        phrases: &[Spanned<Phrase<()>>],
        options: Option<&'static Table>,
    ) -> Vec<Spanned<Phrase<LiveSchemes>>> {
        let Some((last, prefix)) = phrases.split_last() else {
            if let Some(table) = options {
                self.check_options(&FieldsNode::new(Fields::new()), table, None);
            }
            return Vec::new();
        };
        prefix
            .iter()
            .map(|phrase| (phrase, None))
            .chain(std::iter::once((last, options)))
            .map(|(phrase, options)| {
                let node = self.with_span(phrase.span, |this| match (&phrase.item, options) {
                    (Phrase::Run(comp), Some(table)) if table.total => {
                        let ty = this.declared(|b| table.ty(b));
                        let expected = this.produces(ty);
                        Phrase::Run(Arc::new(this.check(
                            comp,
                            expected,
                            &Reason::Declared(table),
                        )))
                    }
                    (Phrase::Run(comp), Some(table)) => {
                        Phrase::Run(Arc::new(this.file_options(comp, table)))
                    }
                    (Phrase::Define { .. }, Some(table)) => {
                        let node = this.phrase(&phrase.item);
                        this.diagnose_unwritten(table, Unwritten::Let);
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
                            .lookup_scheme(name)
                            .expect("bind_pattern just bound every collected name");
                        (name.clone(), scheme)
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

    /// Decide what value a `let` or `guard` binder receives from `cty`, the
    /// computation `head` names when it is written.
    pub(super) fn bind_rhs(&mut self, cty: CompId, head: Option<String>) -> (TyId, BindMode) {
        match self.u.inspect_comp(cty) {
            CompHead::Fun(..) => (self.u.thunk(cty), BindMode::Suspend),
            CompHead::Return(GradeHead::Output, _) => (self.u.string(), BindMode::Capture),
            CompHead::Return(GradeHead::Value, ty) => (ty, BindMode::Run),
            CompHead::Return(GradeHead::Free(g), ty) => {
                self.u.bind_grade_value(g);
                (ty, BindMode::Run)
            }
            // Default an unconstrained computation to a value producer.
            CompHead::Free => {
                let ty = self.u.fresh_ty();
                let pure = self.u.pure(ty);
                self.u
                    .unify_comp(cty, pure)
                    .expect("a free computation takes a fresh producer's shape");
                if let Some(at) = self.u.at {
                    self.commitments.insert(at, head);
                }
                (ty, BindMode::Run)
            }
        }
    }

    fn let_(&mut self, pattern: &Pattern, rhs: &Comp) -> Arc<Comp> {
        let node = self.with_span(rhs.span, |this| {
            this.bind_pattern(pattern, |this| {
                let (cty, node) = this.comp(rhs);
                let (bound_ty, mode) = this.bind_rhs(cty, called_head(rhs));
                (coerced(node, mode, &mut this.synth_counter), bound_ty)
            })
        });
        self.note_called(pattern, rhs);
        Arc::new(node)
    }

    pub(super) fn statement(&mut self, comp: &Comp) -> (CompId, Comp) {
        let ty = self.u.fresh_ty();
        let producer = self.produces(ty);
        let why = Reason::DiscardedValueShape { builtin: None };
        let node = self.check(comp, producer, &why);
        (producer, node)
    }

    /// Bind `pattern` to the type `rhs` yields in a fresh region, each name
    /// generalised once the region closes.
    fn bind_pattern<T>(
        &mut self,
        pattern: &Pattern,
        rhs: impl FnOnce(&mut Self) -> (T, TyId),
    ) -> T {
        let ((result, names), schemes) = self.generalizing(|this| {
            let (result, ty) = rhs(this);
            let mut bindings = Vec::new();
            this.collect_pattern(pattern, ty, &mut bindings);
            let (names, tys): (Vec<_>, Vec<_>) = bindings.into_iter().unzip();
            ((result, names), tys)
        });
        for (name, scheme) in names.into_iter().zip(schemes) {
            self.env.bind(name.clone(), scheme);
        }
        result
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
                self.equate(ty, list, &Reason::ListPattern);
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
                            self.u.extend_row(
                                Label::Field(entry.key.as_str().into()),
                                field_ty,
                                row,
                            )
                        });
                let record = self.u.record(row);
                self.equate(ty, record, &Reason::RecordPattern);
                for (entry, &field_ty) in entries.iter().zip(&fields) {
                    self.collect_pattern(&entry.pattern, field_ty, bindings);
                }
            }
        }
    }

    fn rec(&mut self, group: &Arc<GroupNode>, index: usize) -> (CompId, CompKind) {
        let key = Arc::as_ptr(group);
        if !self.rec_groups.contains_key(&key) {
            let (schemes, checked) = self.rec_group(group);
            self.rec_groups
                .insert(key, (Arc::clone(group), schemes, checked));
        }
        let (_, schemes, node) = &self.rec_groups[&key];
        let (scheme, node) = (schemes[index], Arc::clone(node));
        let cty = self.instantiate_comp(&group.shape()[index].0, scheme);
        (cty, CompKind::Rec { group: node, index })
    }

    /// Every projection instantiates these schemes, so the group's own
    /// variables never reach a sibling region.
    fn rec_group(&mut self, group: &GroupNode) -> (Box<[SchemeId]>, Arc<GroupNode>) {
        let members = group.shape();
        let (nodes, schemes) = self.generalizing(|this| {
            let types: Vec<_> = members.iter().map(|_| this.u.fresh_comp()).collect();
            let thunks: Vec<_> = types.iter().map(|&ty| this.u.thunk(ty)).collect();
            let nodes = this.scope(|this| {
                for ((name, _), &thunk) in members.iter().zip(&thunks) {
                    let mono = this.u.monomorphic(thunk);
                    this.env.bind_recursive(name.clone(), mono);
                }
                members
                    .iter()
                    .zip(&types)
                    .map(|((name, member), &ty)| {
                        let node = this.check(member, ty, &Reason::LetRecSelf);
                        (name.clone(), Arc::new(node))
                    })
                    .collect::<Vec<_>>()
            });
            (nodes, thunks)
        });
        (schemes.into(), GroupNode::new(nodes.into()))
    }

    pub(super) fn produces(&mut self, ty: TyId) -> CompId {
        let grade = self.u.fresh_grade();
        self.u.ret(grade, ty)
    }

    fn forced_under(&mut self, ty: TyId, why: impl FnOnce() -> Reason) -> CompId {
        let body = self.u.fresh_comp();
        let thunk = self.u.thunk(body);
        self.equate_with(ty, thunk, why);
        body
    }

    /// The computation a thunk of type `ty` runs, naming `name` on refusal.
    pub(super) fn forced_name(&mut self, name: &str, ty: TyId) -> CompId {
        self.forced_under(ty, || Reason::Head {
            name: Some(name.to_owned()),
        })
    }

    /// The computation a thunk of type `ty` runs; a refusal names the written
    /// variable in `value` when there is one, and uses `unnamed` otherwise.
    pub(super) fn forced(&mut self, value: &Val, ty: TyId, unnamed: &Reason) -> CompId {
        match written(value) {
            Some(name) => self.forced_name(name, ty),
            None => self.forced_under(ty, || unnamed.clone()),
        }
    }

    pub(super) fn force_return_shape(&mut self, cty: CompId, why: &Reason) -> (GradeId, TyId) {
        let grade = self.u.fresh_grade();
        let ty = self.u.fresh_ty();
        let ret = self.u.ret(grade, ty);
        self.equate_comp(cty, ret, why);
        (grade, ty)
    }

    fn discard_tail(mut comp: &Comp) -> &Comp {
        while let CompKind::Bind { rest, .. } | CompKind::Seq { rest, .. } = &comp.item {
            comp = rest;
        }
        comp
    }

    /// The value builtin `comp` runs, when it is an exec of an unshadowed bare name.
    fn direct_builtin<'c>(&'c self, comp: &'c Comp) -> Option<(&'c Exec, &'c Decl)> {
        let CompKind::Exec(exec) = &comp.item else {
            return None;
        };
        let CommandWord::Name(CommandName::Bare(name)) = &exec.head else {
            return None;
        };
        if self.env.lookup_scheme(name).is_some() {
            return None;
        }
        Some((exec, self.builtins.value(name)?))
    }

    fn discarded_builtin_arity(&self, comp: &Comp) -> Option<(Name, usize, usize)> {
        let (exec, entry) = self.direct_builtin(comp)?;
        Some((
            entry.name.as_ref().into(),
            entry.fixed_arity(),
            argv_arity(&exec.argv).unwrap_or(0),
        ))
    }

    fn note_called(&mut self, pattern: &Pattern, rhs: &Comp) {
        if let Pattern::Name(name) = pattern
            && !is_synthetic(name)
            && let Some(callee) = called_head(rhs)
        {
            self.env.note_called(name, callee);
        }
    }

    pub(super) fn scope<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = *self.span_slot();
        self.env.push();
        let result = f(self);
        self.env.pop();
        *self.span_slot() = saved;
        result
    }

    pub(super) fn note_residual_use(
        &mut self,
        name: &Name,
        residual: Option<&Arc<Scheme>>,
        ty: TyId,
    ) {
        let Some(closed) = residual else {
            return;
        };
        if !self.residual_uses.iter().any(|(n, _)| n == name) {
            self.residual_uses.push((name.clone(), ty));
            if closed.delays_weak() {
                self.diagnose(TypeErrorKind::DelayedResidual {
                    name: name.to_string(),
                    scheme: Arc::clone(closed),
                });
            }
        }
    }
}

fn undecided_exports(u: &Unifier, pending: &[Spanned<Phrase<LiveSchemes>>]) -> Vec<TypeError> {
    public_exports(pending)
        .into_iter()
        .filter_map(|(name, (&scheme, span))| {
            let source = u.undecided_source_in_scheme(scheme)?;
            Some(TypeError {
                pos: span,
                kind: TypeErrorKind::UndecidedExport {
                    name: name.to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::TildePath;
    use crate::source::FileId;
    use crate::syntax::FieldPattern;
    use crate::syntax::parser::parse;
    use crate::ty::{CompTy, Ty};
    use crate::typecheck::{Manifest, WeakSource};
    use crate::{elaborator::elaborate, typecheck};

    pub(super) fn error_codes(src: &str) -> Vec<&'static str> {
        error_codes_seeded(src, Vec::new())
    }

    /// `src` checked against a session holding `bindings`, which the
    /// elaborator is not told of, so a head naming one reaches the checker as
    /// an `Exec`.
    pub(super) fn error_codes_seeded(
        src: &str,
        bindings: Vec<(Name, Arc<Scheme>)>,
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
            .check_gates_and_errors()
            .unwrap_or_else(|errors| panic!("{errors:?}"));
        generator.u
    }

    pub(super) fn refused(mut generator: Generator) -> (Unifier, Vec<TypeError>) {
        let Err(errors) = generator.check_gates_and_errors() else {
            panic!("the unit must be refused")
        };
        (generator.u, errors)
    }

    /// A declared type as a diagnostic prints it.
    pub(super) fn shown(ty: &Ty) -> String {
        let mut u = Unifier::new();
        let id = u.embed_ty(ty);
        u.shown_ty(id)
    }

    pub(super) fn assert_solved_type(u: &Unifier, actual: TyId, expected: &Ty) {
        assert_eq!(u.shown_ty(actual), shown(expected));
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
        let scheme = generator.env.lookup_scheme(name).expect("bound name");
        generator.u.instantiate(scheme)
    }

    /// A producer of a record lacking `bell`, at the rc's tail, written or
    /// held in a join's later arm: one missing field of the rc.
    #[test]
    fn a_producer_of_an_rc_lacking_a_key_is_one_missing_field_of_the_rc() {
        let rc = table::declared(table::Form::Rc);
        let source = crate::test_helper::rc_source(&[]);
        let full = (source.strip_prefix("return ")).expect("rc_source returns its record");
        let short: Vec<_> = (full.lines())
            .filter(|line| !line.trim_start().starts_with("bell:"))
            .collect();
        let prelude = format!(
            "let full = {full}\nlet short = {}\nlet bad = {{ return $short }}\n",
            short.join("\n")
        );
        for tail in ["!$bad", "if true { return $full } else $bad"] {
            let source = format!("{prelude}{tail}");
            let errors = match crate::compile::compile_and_typecheck(
                &source,
                crate::test_helper::core_schemes(),
                FileId::DUMMY,
                None,
                typecheck::Unit::Host(rc),
                &mut crate::compile::no_modules,
            ) {
                Err(crate::compile::CompileError::Types(errors)) => errors,
                other => panic!("{tail}: {other:?}"),
            };
            let [error] = &errors[..] else {
                panic!("{tail}: {errors:?}")
            };
            assert!(
                matches!(error.kind, TypeErrorKind::RowMissingField { .. }),
                "{tail}: {error:?}"
            );
            assert!(
                matches!(error.reason, Some(Reason::Declared(table)) if std::ptr::eq(table, rc)),
                "{tail}: {error:?}"
            );
        }
    }

    #[test]
    fn raise_says_each_message_once_per_span() {
        let mut generator = generator();
        for start in [1, 1, 2] {
            generator.with_span(Some(at(start)), |this| {
                this.diagnose(TypeErrorKind::DuplicateField { label: "a".into() });
            });
        }
        let errors = refused(generator).1;
        assert_eq!(
            errors.iter().map(|error| error.pos).collect::<Vec<_>>(),
            [Some(at(1)), Some(at(2))]
        );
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
        assert_eq!(schemes[0].1, generator.env.lookup_scheme("home").unwrap());
        assert!(matches!(comp.item, CompKind::Tilde(_)));
        assert_eq!(comp.span, Some(at(1)));
        let home = binding(&mut generator, "home");
        let u = solved(generator);
        assert_eq!(u.shown_ty(home), "String");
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
        let node = generator.check(&source, expected, &Reason::Argument);
        assert_eq!(node.span, Some(at(1)));
        assert!(generator.env.lookup_scheme("arg").is_none());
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
        generator.bind_pattern(&pattern, |this| ((), this.u.fresh_ty()));
        let first = binding(&mut generator, "first");
        let rest = binding(&mut generator, "rest");
        let int = generator.u.int();
        let bool_list = {
            let b = generator.u.bool();
            generator.u.list(b)
        };
        assert!(generator.equate(first, int, &Reason::ListPattern));
        assert!(generator.equate(rest, bool_list, &Reason::ListPattern));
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
        generator.bind_pattern(&pattern, |_| ((), older));
        let first = binding(&mut generator, "item");
        let second = binding(&mut generator, "item");
        let int = generator.u.int();
        let bool_ = generator.u.bool();
        assert!(generator.equate(first, int, &Reason::ListPattern));
        assert!(!generator.equate(second, bool_, &Reason::ListPattern));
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
        // A function-typed projection is bound suspended.
        let group_of = |node: &Comp| {
            let CompKind::Return(Val::Thunk(block)) = &node.item else {
                panic!("suspended projection")
            };
            let CompKind::Rec { group, .. } = &block.shape().item else {
                panic!("rec projection")
            };
            Arc::clone(group)
        };
        assert!(Arc::ptr_eq(&group_of(&first), &group_of(&second)));
        assert_eq!(generator.env.lookup_scheme("self").unwrap(), original);
        for name in ["first", "second"] {
            for param in [Ty::int(), Ty::bool()] {
                let instance = binding(&mut generator, name);
                let expected = generator.u.embed_ty(&Ty::thunk(CompTy::arrows(
                    [param],
                    CompTy::pure(Ty::string()),
                )));
                assert!(generator.equate(instance, expected, &Reason::LetRecSelf));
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
        assert!(generator.equate(other, expected, &Reason::LetRecSelf));
        solved(generator);
    }

    #[test]
    fn forced_named_non_thunk_is_reported_at_the_written_use() {
        let mut generator = generator();
        generator.with_span(Some(at(3)), |this| {
            let s = this.u.string();
            this.forced_name("f", s);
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
        let stored = scratch.snapshot_scheme(weak_scheme);
        let name: Name = "imported".into();
        let mut generator = Generator::seeded(SessionSchemes {
            bindings: vec![(name.clone(), stored.clone())],
            ..SessionSchemes::new(Manifest::default())
        });
        let imported_scheme = generator.env.lookup_scheme(&name).unwrap();
        *generator.span_slot() = Some(at(1));
        let first = fresh_name(&mut generator.synth_counter, "eta");
        generator.scope(|this| {
            let s = this.u.string();
            this.bind_mono(name.clone(), s);
            *this.span_slot() = Some(at(2));
            assert_ne!(fresh_name(&mut this.synth_counter, "eta"), first);
        });
        assert_eq!(*generator.span_slot(), Some(at(1)));
        let (restored_scheme, restored_residual) = generator.env.lookup_residual(&name).unwrap();
        assert_eq!(restored_scheme, imported_scheme);
        assert_eq!(restored_residual.as_ref(), Some(&stored));
        let ty = generator.u.instantiate(restored_scheme);
        generator.note_residual_use(&name, restored_residual.as_ref(), ty);
        generator.note_residual_use(&name, restored_residual.as_ref(), ty);
        assert_eq!(generator.residual_uses.len(), 1);
        assert_eq!(generator.synth_counter, 2);
    }
}
