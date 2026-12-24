//! Single-pass Algorithm J inference and IR elaboration over [`Unifier`].

pub(super) mod call;
mod control;
mod data;
mod scope;

use super::builtins::{Decl, Manifest};
use super::env::TyEnv;
use super::error::{
    Beside, Callee, Clash, Commitment, Reason, TypeError, TypeErrorKind, UnitCall, Unwritten,
};
use super::table::{self, Table};
use super::unify::{CompHead, CompId, GradeHead, RowId, SchemeId, TOP, TyId, Unifier};
use super::{SessionSchemes, Unit};
use crate::ir::{
    CommandName, CommandWord, Comp, CompKind, DefineSchemes, Exec, Fields, FieldsNode, GroupNode,
    Phrase, Prim, Toplevel, Val, ValListElem, argv_positional, is_synthetic, public_exports,
    synthetic,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::{Name, Pattern, Redirects};
use crate::ty::{Head, Label, RefusedArg, Scheme, SiteCell, UnitId};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A `Define`'s bindings before snapshotting: live schemes in the unit's unifier.
pub(super) type LiveSchemes = DefineSchemes<SchemeId>;

/// A recursive group checked once: its pinned source, member schemes, and checked node.
type RecGroup = (Arc<GroupNode>, Box<[SchemeId]>, Arc<GroupNode>);

/// The type a computation is checked against.
#[derive(Clone, Copy)]
pub(super) struct Demand<'r> {
    pub(super) target: CompId,
    /// What a mismatch is refused under.
    pub(super) why: &'r Reason,
    /// The last part of a join that met `target`.
    pub(super) by: Option<JoinPart<'r>>,
}

/// A part of a join: its computation, and whether that is a function of a
/// tag's payload.
#[derive(Clone, Copy)]
pub(super) struct JoinPart<'r>(pub(super) &'r Comp, pub(super) bool);

impl<'r> Demand<'r> {
    pub(super) const fn new(target: CompId, why: &'r Reason) -> Self {
        Self {
            target,
            why,
            by: None,
        }
    }
}

/// `None` synthesises, and `Some` checks.
pub(super) type Expected<'r> = Option<Demand<'r>>;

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
pub(super) fn in_span_order(fields: &Fields) -> Vec<&(Name, Spanned<Val>)> {
    let mut written: Vec<_> = fields.iter().collect();
    written.sort_by_key(|(_, value)| value.span.map(|span| span.start));
    written
}

/// `node` as a binder of `mode` receives it: captured, suspended or as it is.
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
    site: Option<SiteCell>,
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
    /// Each boundary's site, to be filled with its type once that is solved.
    pending_sites: Vec<(SiteCell, TyId)>,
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
            pending_sites: Vec::new(),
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
    /// region closes. Of a region with an error they are any type, so that no
    /// use of them is refused for what the error left behind.
    pub(super) fn generalizing<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> (T, Vec<TyId>),
    ) -> (T, Vec<SchemeId>) {
        let errors = self.errors.len();
        self.u.enter();
        let (result, mut tys) = f(self);
        if self.errors.len() > errors {
            tys.fill_with(|| self.u.fresh_ty());
        }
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

    pub(super) fn pending_site(&mut self, ty: TyId) -> SiteCell {
        let site = SiteCell::unfilled();
        self.pending_sites.push((site.clone(), ty));
        site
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
        (outcome.map_err(|clash| self.refuse(clash, None, None))).is_ok()
    }

    /// Reports `clash`, met within `whole`, whose other side is written at `other`.
    pub(super) fn refuse(
        &mut self,
        clash: Clash,
        whole: Option<TypeErrorKind>,
        other: Option<Span>,
    ) {
        let (err, why) = *clash;
        let committed = (err.committed_at.filter(|_| err.kind.is_shape_clash()))
            .and_then(|at| self.commitment(at));
        let kind = err.kind.reported(&why, err.weak.as_ref());
        // `ReadAsUnit` tells of the read itself.
        let weak = (err.weak).filter(|_| !matches!(kind, TypeErrorKind::ReadAsUnit { .. }));
        self.raise(TypeError {
            reason: Some(why),
            weak,
            committed,
            other,
            whole,
            ..TypeError::at(self.u.at, kind)
        });
    }

    /// The binding at `at` that decided a computation returns a value.
    pub(super) fn commitment(&self, at: Span) -> Option<Commitment> {
        let head = self.commitments.get(&at)?.clone();
        Some(Commitment { at, head })
    }

    pub(super) fn gate(&mut self, ty: TyId, boundary: ArgvBoundary) {
        self.gates.push((self.u.at, ty, boundary));
    }

    pub(super) fn unit_read(&mut self, call: UnitCall, ty: TyId) {
        self.unit_reads.push((self.u.at, ty, call));
    }

    pub(super) fn diagnose(&mut self, kind: TypeErrorKind) {
        self.raise(TypeError::at(self.u.at, kind));
    }

    pub(super) fn raise(&mut self, error: TypeError) {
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
        let mut errors = match unit {
            Unit::Script => Vec::new(),
            Unit::Module => undecided_exports(&u, &pending, |_| true),
            Unit::File | Unit::Host(_) => undecided_exports(&u, &pending, Scheme::delays_weak),
        };
        if !errors.is_empty() {
            sort_errors(&mut errors);
            return Err(errors);
        }
        let unit_id = UnitId::fresh();
        for (site, ty) in pending_sites {
            site.fill(u.snapshot_site(ty, unit_id));
        }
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
                        comp,
                        schemes: schemes
                            .into_iter()
                            .map(|(name, scheme)| (name, u.snapshot_scheme(scheme)))
                            .collect(),
                    },
                    Phrase::Run(comp) => Phrase::Run(comp),
                })
            })
            .collect();
        let admits = residual_uses
            .into_iter()
            .map(|(name, ty)| (name, u.snapshot_site(ty, unit_id).into()))
            .collect();
        Ok(Toplevel { phrases, admits })
    }

    // ── Computations & bindings ─────────────────────────────────────────

    pub(super) fn comp(&mut self, comp: &Comp) -> (CompId, Comp) {
        self.comp_in(comp, None)
    }

    pub(super) fn check(&mut self, comp: &Comp, expected: CompId, why: &Reason) -> Comp {
        self.comp_in(comp, Some(Demand::new(expected, why))).1
    }

    /// Tail positions inherit `expected`, so each arm of a join sees what its
    /// context and the earlier arms decided; elsewhere the synthesised type
    /// meets `expected` at `comp`. Checking yields `expected` itself.
    pub(super) fn comp_in(&mut self, comp: &Comp, expected: Expected<'_>) -> (CompId, Comp) {
        self.with_span(comp.span, |this| {
            let (cty, item) = match &comp.item {
                CompKind::Lam { param, body } => this.lam_in(comp, param, body, expected),
                CompKind::Bind {
                    comp: rhs,
                    pattern,
                    rest,
                } => {
                    let rhs = this.let_(pattern, rhs);
                    this.bind(pattern, rhs, |this| this.comp_in(rest, expected))
                }
                CompKind::Seq { first, rest } => {
                    this.seq(first, rest, |this| this.comp_in(rest, expected))
                }
                CompKind::If { cond, then, else_ } => this.if_(cond, then, else_, expected),
                CompKind::Case {
                    scrutinee,
                    arms,
                    rest,
                } => this.case(scrutinee, arms, rest.as_deref(), expected),
                CompKind::Try {
                    codes,
                    body,
                    handler,
                } => this.try_(codes.as_ref(), body, handler, expected),
                CompKind::Guard {
                    acquire,
                    body,
                    release,
                } => this.guard(acquire, body, release, expected),
                CompKind::Within { opts, body } => this.within(opts, body, expected),
                CompKind::Grant { caps, body } => this.grant(caps, body, expected),
                CompKind::Gather { body } => this.gather(body, expected),
                // Checking per field preserves the expected record's constraints
                // while attaching blame to each written value.
                CompKind::Return(value @ (Val::Record(_) | Val::Unit))
                    if let Some(Demand {
                        target: cty,
                        why: &Reason::Declared(table),
                        ..
                    }) = expected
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

    pub(super) fn meet(&mut self, comp: &Comp, found: CompId, expected: Expected<'_>) -> CompId {
        let Some(demand) = expected else {
            return found;
        };
        let Demand { target, why, .. } = demand;
        if let Err(clash) = table::unify_comp_as(&mut self.u, why, target, found)
            && !self.refuse_short(comp, found, demand)
            && !self.refuse_waiting(comp, why)
        {
            let other = match &clash.1 {
                Reason::Join { .. } => demand.by.and_then(|by| tail(by).0.span),
                Reason::LetRecSelf { name } => {
                    (self.env.member(name)).and_then(|(_, result)| self.u.witness(result?))
                }
                _ => None,
            };
            let types = self.u.show_comps([target, found]);
            self.refuse(clash, Some(TypeErrorKind::CompTyMismatch { types }), other);
        }
        target
    }

    /// Refuses the call that is short of arguments where `demand` wants a
    /// producer: `comp`, or the part of the join that wants a function for it.
    fn refuse_short(&mut self, comp: &Comp, found: CompId, demand: Demand<'_>) -> bool {
        let Demand { target, why, by } = demand;
        let waits = |cty| matches!(self.u.inspect_comp(cty), CompHead::Fun(..));
        let here = JoinPart(comp, false);
        let (call, waiting, other, at) = match (waits(target), waits(found), by) {
            (false, true, _) => (here, found, target, by.and_then(|by| tail(by).0.span)),
            (true, false, Some(call)) => (call, target, found, comp.span),
            _ => return false,
        };
        let beside = match why {
            Reason::Join { .. } => Beside::Part(self.u.show_comps([other])),
            _ => Beside::Context,
        };
        let Some((kind, span)) = self.short_call(call, waiting, beside) else {
            return false;
        };
        self.raise(TypeError {
            reason: Some(why.clone()),
            other: at,
            ..TypeError::at(span.or(self.u.at), kind)
        });
        true
    }

    /// Refuses `comp`, a block written with parameters, where `why` wants
    /// something that runs.
    fn refuse_waiting(&mut self, comp: &Comp, why: &Reason) -> bool {
        let block = match &comp.item {
            CompKind::Force(Val::Thunk(block)) => block.shape(),
            _ => comp,
        };
        let params = call::written_params(block);
        let waits = why.runs().is_some() && !params.is_empty();
        if waits {
            self.raise(TypeError {
                reason: Some(why.clone()),
                ..TypeError::at(self.u.at, TypeErrorKind::BlockWaits { params })
            });
        }
        waits
    }

    /// The call that `part` ends in, whose type `cty` awaits arguments, as the
    /// refusal of so few, and where it stands.
    fn short_call(
        &mut self,
        part: JoinPart<'_>,
        cty: CompId,
        beside: Beside,
    ) -> Option<(TypeErrorKind, Option<Span>)> {
        let (comp, bound) = tail(part);
        let (name, args, span) = match &comp.item {
            CompKind::App { head, args } => {
                let args: Vec<_> = args.iter().collect();
                (call::forced_variable(head), args, None)
            }
            CompKind::Force(value) => (Some(written(value)?), Vec::new(), comp.span),
            CompKind::Exec(exec) => {
                let CommandWord::Name(CommandName::Bare(name)) = &exec.head else {
                    return None;
                };
                (Some(&**name), argv_positional(&exec.argv)?, None)
            }
            _ => return None,
        };
        let span = span.or_else(|| call::call_span(comp.span, name, &args));
        let (rest, _) = self.u.spine(cty);
        // A name that `part` binds is no longer in scope.
        let scheme =
            (name.filter(|name| !bound.contains(name))).and_then(|name| self.named_scheme(name));
        let mut block = scheme.and_then(|scheme| self.u.scheme_block(scheme));
        let (mut callee, mut given) = (name, args.len());
        // Blocks that the head returned take what is past its own parameters.
        while let Some(own) = block {
            let (params, end) = self.u.spine(own);
            if params.is_empty() {
                break;
            }
            if given + rest.len() == params.len() {
                let kind = TypeErrorKind::ArgumentCount {
                    callee: Callee::of(callee),
                    params: params.into_iter().map(|(name, _)| name).collect(),
                    given,
                    beside,
                };
                return Some((kind, span));
            }
            given = given.checked_sub(params.len())?;
            callee = None;
            block = match self.u.inspect_comp(end) {
                CompHead::Return(_, ty) => self.u.inspect_thunk(ty),
                _ => None,
            };
        }
        // Of a head not known, one argument at most is surely its own.
        let names = (0..given).map(|_| None);
        let kind = TypeErrorKind::ArgumentCount {
            callee: Callee::of(callee),
            params: names
                .chain(rest.into_iter().map(|(name, _)| name))
                .collect(),
            given,
            beside,
        };
        (given < 2).then_some((kind, span))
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
            CompKind::Abbrev(path) => {
                let string = self.u.string();
                (self.produces(string), CompKind::Abbrev(path.clone()))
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

    fn lam_in(
        &mut self,
        comp: &Comp,
        param: &Name,
        body: &Comp,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let (param_ty, body_expected) = match expected {
            None => (self.u.fresh_ty(), None),
            Some(demand) => {
                let (param_ty, target) = self.parted(comp, param, demand);
                (param_ty, Some(Demand { target, ..demand }))
            }
        };
        let (body_ty, item) = self.lam(param, param_ty, |this| this.comp_in(body, body_expected));
        let cty = match expected {
            Some(demand) => demand.target,
            None => self.u.lambda(param, param_ty, body_ty),
        };
        (cty, item)
    }

    /// The parameter and the result that `demand` wants of the function `comp`.
    fn parted(&mut self, comp: &Comp, param: &Name, demand: Demand<'_>) -> (TyId, CompId) {
        let Demand { target, why, .. } = demand;
        let (param_ty, result) = match self.u.inspect_comp(target) {
            CompHead::Fun(param_ty, result) => return (param_ty, result),
            CompHead::Return(..) => {
                if !self.refuse_waiting(comp, why) {
                    // The clash is told of the whole spine.
                    let shape = self.written_shape(comp);
                    self.equate_comp(target, shape, why);
                }
                return (self.u.fresh_ty(), self.u.fresh_comp());
            }
            CompHead::Free => (self.u.fresh_ty(), self.u.fresh_comp()),
        };
        let shape = self.u.lambda(param, param_ty, result);
        self.equate_comp(target, shape, why);
        (param_ty, result)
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

    /// `first`, then what `then` makes of `rest`.  The elaborator ends the body
    /// of an `if` without `else` in a `()` that stands where the whole `if` does.
    fn seq<T>(
        &mut self,
        first: &Comp,
        rest: &Comp,
        then: impl FnOnce(&mut Self) -> (T, Comp),
    ) -> (T, CompKind) {
        let why = match rest.span.zip(first.span) {
            Some((made, first)) if made.encloses(first) => &Reason::ElselessBody,
            _ => &Reason::DiscardedValueShape,
        };
        let (_, first) = self.statement(first, why);
        let (metadata, rest) = then(self);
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
            match options {
                Some(table) if table.total => {
                    self.check_options(&FieldsNode::new(Fields::default()), table, None);
                }
                Some(table) => self.diagnose_unwritten(table, Unwritten::Nothing),
                None => {}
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
                let (_, comp) = self.statement(comp, &Reason::DiscardedValueShape);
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

    pub(super) fn statement(&mut self, comp: &Comp, why: &Reason) -> (CompId, Comp) {
        let ty = self.u.fresh_ty();
        let producer = self.produces(ty);
        let node = self.check(comp, producer, why);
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

    /// The arrows and producers that `comp`'s text shows, whatever its types:
    /// where a call of it stops taking arguments.
    fn written_shape(&mut self, comp: &Comp) -> CompId {
        match &comp.item {
            CompKind::Lam { param, body } => {
                let param_ty = self.u.fresh_ty();
                let result = self.written_shape(body);
                self.u.lambda(param, param_ty, result)
            }
            CompKind::Return(Val::Thunk(block)) => {
                let returned = self.written_shape(block.shape());
                let ty = self.u.thunk(returned);
                self.produces(ty)
            }
            CompKind::Return(_) | CompKind::Prim(_) => {
                let ty = self.u.fresh_ty();
                self.produces(ty)
            }
            CompKind::Bind { rest, .. } | CompKind::Seq { rest, .. } => self.written_shape(rest),
            CompKind::Force(Val::Thunk(block)) => self.written_shape(block.shape()),
            CompKind::If { then, else_, .. } => {
                let shape = self.written_shape(then);
                let other = self.written_shape(else_);
                // Checking the arms reports a clash.
                let _ = self.u.unify_comp(shape, other);
                shape
            }
            CompKind::Case { arms, rest, .. } => {
                let shape = self.u.fresh_comp();
                for body in arms.iter().map(|arm| &arm.body).chain(rest) {
                    let payload = self.u.fresh_ty();
                    let wanted = self.u.fun(payload, shape);
                    let written = self.written_shape(body);
                    let _ = self.u.unify_comp(wanted, written);
                }
                shape
            }
            _ => self.u.fresh_comp(),
        }
    }

    /// Every projection instantiates these schemes, so the group's own
    /// variables never reach a sibling region.
    fn rec_group(&mut self, group: &GroupNode) -> (Box<[SchemeId]>, Arc<GroupNode>) {
        let members = group.shape();
        let (nodes, schemes) = self.generalizing(|this| {
            let types: Vec<_> = (members.iter())
                .map(|(_, member)| this.written_shape(member))
                .collect();
            let thunks: Vec<_> = types.iter().map(|&ty| this.u.thunk(ty)).collect();
            let nodes = this.scope(|this| {
                for (((name, member), &thunk), &ty) in members.iter().zip(&thunks).zip(&types) {
                    let mono = this.u.monomorphic(thunk);
                    let (_, end) = this.u.arity(ty);
                    let result = match this.u.inspect_comp(end) {
                        CompHead::Return(_, result) => Some(result),
                        _ => None,
                    };
                    (this.env).bind_recursive(name.clone(), mono, Arc::clone(member), result);
                }
                members
                    .iter()
                    .zip(&types)
                    .map(|((name, member), &ty)| {
                        let why = Reason::LetRecSelf { name: name.clone() };
                        let node = this.check(member, ty, &why);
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

    fn discard_tail(mut comp: &Comp) -> &Comp {
        while let CompKind::Bind { rest, .. } | CompKind::Seq { rest, .. } = &comp.item {
            comp = rest;
        }
        comp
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

/// What `part`, unwrapped of its block, ends in, and the names it binds there.
pub(super) fn tail(JoinPart(mut comp, mut arm): JoinPart<'_>) -> (&Comp, Vec<&str>) {
    let mut bound: Vec<&str> = Vec::new();
    loop {
        comp = match &comp.item {
            CompKind::Lam { param, body } if arm => {
                arm = false;
                bound.push(param);
                body
            }
            CompKind::Bind { pattern, rest, .. } => {
                bound.extend(pattern.names().into_iter().map(|name| &**name));
                rest
            }
            CompKind::Seq { rest, .. } => rest,
            CompKind::Force(Val::Thunk(block)) => block.shape(),
            _ => return (comp, bound),
        };
    }
}

/// Whether `comp` gives its result at `at`.
pub(super) fn gives_at(comp: &Comp, at: Span) -> bool {
    let held = |value: &Val| matches!(value, Val::Thunk(block) if gives_at(block.shape(), at));
    match &comp.item {
        CompKind::Lam { body, .. } => gives_at(body, at),
        CompKind::Bind { rest, .. } | CompKind::Seq { rest, .. } => gives_at(rest, at),
        CompKind::If { then, else_, .. } => gives_at(then, at) || gives_at(else_, at),
        CompKind::Case { arms, rest, .. } => {
            let bodies = arms.iter().map(|arm| &arm.body).chain(rest);
            bodies.into_iter().any(|body| gives_at(body, at))
        }
        CompKind::Try { body, handler, .. } => held(&body.item) || held(&handler.item),
        CompKind::Force(value) if held(value) => true,
        _ => comp.span == Some(at),
    }
}

/// The public definitions left undecided whose schemes `refused` picks out.
fn undecided_exports(
    u: &Unifier,
    pending: &[Spanned<Phrase<LiveSchemes>>],
    refused: fn(&Scheme) -> bool,
) -> Vec<TypeError> {
    public_exports(pending)
        .into_iter()
        .filter_map(|(name, (&scheme, span))| {
            let source = u.undecided_source_in_scheme(scheme)?;
            let scheme = u.snapshot_scheme(scheme);
            refused(&scheme).then(|| {
                let name = name.to_string();
                let kind = TypeErrorKind::UndecidedExport {
                    name,
                    scheme,
                    source,
                };
                TypeError::at(span, kind)
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::FileId;
    use crate::typecheck::Manifest;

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

    pub(super) fn generator() -> Generator {
        Generator::seeded(SessionSchemes::new(Manifest::default()))
    }

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    #[test]
    fn raise_says_each_message_once_per_span() {
        let mut generator = generator();
        for start in [1, 1, 2] {
            generator.with_span(Some(at(start)), |this| {
                this.diagnose(TypeErrorKind::ControlOperatorAsValue { name: "a".into() });
            });
        }
        let errors = refused(generator).1;
        assert_eq!(
            errors.iter().map(|error| error.pos).collect::<Vec<_>>(),
            [Some(at(1)), Some(at(2))]
        );
    }
}
