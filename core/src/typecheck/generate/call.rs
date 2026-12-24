//! Calls, argv boundaries and handler arms.

use super::{ArgvBoundary, Call, Demand, Generator, eta_exec, exec_node, fresh_name, written};
use crate::ir::{
    CommandName, CommandWord, Comp, CompKind, Exec, ThunkNode, Val, ValListElem, argv_positional,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::ast::WordLiteral;
use crate::syntax::{Name, Pattern, Redirects};
use crate::ty::{Graph, Head, Kind, Scheme, SiteCell, ValIx, ValShape};
use crate::typecheck::builtins::{Arm, BuiltinDiagnostic, Convention, Decl, Manifest, Takes};
use crate::typecheck::error::{
    Argument, Callee, Reason, Slot, Spent, SpreadHead, TypeError, TypeErrorKind,
};
use crate::typecheck::explain::decider;
use crate::typecheck::unify::{CompHead, CompId, SchemeId, TyId, WeakSource, named};
use std::sync::Arc;

/// A boundary call's pending site and the arguments it still awaits.
pub(super) type Boundary = (SiteCell, usize);

/// An application's type, and how its arguments are shared out.
struct Applied {
    cty: CompId,
    /// The arguments the head takes.
    own: Vec<Spanned<Val>>,
    /// Those each thunk returned on the way takes, in turn.
    returned: Vec<Vec<Spanned<Val>>>,
}

impl Applied {
    fn last(&mut self) -> &mut Vec<Spanned<Val>> {
        self.returned.last_mut().unwrap_or(&mut self.own)
    }
}

/// Literal blocks last, so each is checked against what its siblings told.
fn argument_order<'v>(args: impl IntoIterator<Item = &'v Spanned<Val>>) -> Vec<usize> {
    let mut order: Vec<_> = args
        .into_iter()
        .map(|arg| matches!(arg.item, Val::Thunk(_)))
        .enumerate()
        .collect();
    order.sort_by_key(|&(_, block)| block);
    order.into_iter().map(|(i, _)| i).collect()
}

/// `head` on `args`, or `head` itself where there are none.
fn applied(head: Comp, args: Vec<Spanned<Val>>) -> CompKind {
    if args.is_empty() {
        return head.item;
    }
    CompKind::App {
        head: Arc::new(head),
        args: args.into(),
    }
}

/// An argument, and the parameter it fills.
struct Passed<'v> {
    arg: &'v Spanned<Val>,
    ty: TyId,
    slot: Slot,
}

/// The variable `head` forces, when it is written `!$x`.
fn forced_variable(head: &Comp) -> Option<&str> {
    match &head.item {
        CompKind::Force(value) => written(value),
        _ => None,
    }
}

/// What is wrong with a numeral that `arg` writes bare and no number can hold,
/// which a command line passes as text, where `wanted` is a number's type.
fn too_large(arg: &Spanned<Val>, wanted: &ValShape) -> Option<String> {
    use ValShape::{Float, Free, Int};
    let (
        Val::String(text),
        Int
        | Float
        | Free {
            kind: Kind::Number, ..
        },
    ) = (&arg.item, wanted)
    else {
        return None;
    };
    // A quoted word is longer than its text.
    let bare = arg.span?.range().len() == text.len();
    match WordLiteral::classify(text) {
        Some(WordLiteral::TooLarge(shape)) if bare => Some(shape.too_large(text)),
        _ => None,
    }
}

/// Where the call of `name` on `args` stands, within `whole`.
fn call_span(whole: Option<Span>, name: Option<&str>, args: &[&Spanned<Val>]) -> Option<Span> {
    let whole = whole?;
    let end = match (args.last(), name) {
        (Some(last), _) => last.span?.end,
        (None, Some(name)) => whole.start + u32::try_from(name.len()).ok()?,
        (None, None) => whole.end,
    };
    Some(Span {
        end: end.min(whole.end),
        ..whole
    })
}

/// The names of the parameters that `block` writes.
pub(super) fn written_params(mut block: &Comp) -> Vec<Option<Name>> {
    let mut params = Vec::new();
    while let CompKind::Lam { param, body } = &block.item {
        params.push(named(param));
        block = body;
    }
    params
}

/// Nodes generated in argument order, put back in source order.
fn in_source_order<T>(mut generated: Vec<(usize, T)>) -> Vec<T> {
    generated.sort_by_key(|&(i, _)| i);
    generated.into_iter().map(|(_, node)| node).collect()
}

enum HeadClass<'m> {
    Binding(SchemeId, Option<Arc<Scheme>>),
    Value(&'m Decl),
    ArgvBuiltin(Takes),
    External,
}

impl Generator {
    pub(in crate::typecheck) fn app(
        &mut self,
        head: &Comp,
        args: &[Spanned<Val>],
    ) -> (CompId, CompKind) {
        let (head_ty, head_node) = self.with_span(head.span, |this| match &head.item {
            CompKind::Force(value) => {
                let (ty, node) = this.val(value, None);
                let cty = this.forced(value, ty, &Reason::Head { name: None });
                (cty, Spanned::with_span(head.span, CompKind::Force(node)))
            }
            _ => this.comp(head),
        });
        let args: Vec<_> = args.iter().collect();
        let Applied { cty, own, returned } =
            self.apply_args(head_ty, forced_variable(head), None, &args);
        (cty, self.run_returned(applied(head_node, own), returned))
    }

    /// `first to h. force h V…`, once for each thunk returned.
    fn run_returned(&mut self, first: CompKind, returned: Vec<Vec<Spanned<Val>>>) -> CompKind {
        let at = *self.span_slot();
        returned.into_iter().fold(first, |made, args| {
            let name = fresh_name(&mut self.synth_counter, "returned");
            let block = CompKind::Force(Val::Variable(name.clone()));
            let run = applied(Spanned::with_span(at, block), args);
            CompKind::bind(
                Pattern::Name(name),
                Spanned::with_span(at, made),
                Spanned::with_span(at, run),
            )
        })
    }

    /// `cty`, the type of a head that `name` names, applied to `args`, left to
    /// right: a function takes the next, and a thunk returned before they are
    /// all taken is run on the rest.  `why` stands for all that a refused
    /// argument would be told.
    fn apply_args<'v>(
        &mut self,
        cty: CompId,
        name: Option<&str>,
        why: Option<&Reason>,
        args: &[&'v Spanned<Val>],
    ) -> Applied {
        let mut call = Call {
            at: call_span(self.u.at, name, args),
            callee: Callee::of(name),
            cty,
            args: Vec::new(),
        };
        let mut applied = Applied {
            cty,
            own: Vec::new(),
            returned: Vec::new(),
        };
        let mut unchecked: Vec<Passed<'v>> = Vec::new();
        for (index, &arg) in args.iter().enumerate() {
            if !self.is_spent(name, applied.cty) && self.undecided(applied.cty, &unchecked) {
                let checked = std::mem::take(&mut unchecked);
                applied.last().extend(self.check_arguments(why, &checked));
            }
            while !self.is_spent(name, applied.cty)
                && let Some(body) = self.u.counit(applied.cty)
            {
                applied.cty = body;
                applied.returned.push(Vec::new());
                call = Call {
                    callee: Callee::of(None),
                    cty: body,
                    args: Vec::new(),
                    ..call
                };
            }
            let (ty, result) = match self.u.inspect_comp(applied.cty) {
                CompHead::Fun(ty, result) => (ty, result),
                CompHead::Return(..) => {
                    self.refuse_surplus(name, cty, &call, applied.cty, args, index);
                    self.infer_refused_args(args[index - unchecked.len()..].iter().copied());
                    unchecked.clear();
                    applied.cty = self.u.fresh_comp();
                    break;
                }
                CompHead::Free => {
                    let (ty, result) = (self.u.fresh_ty(), self.u.fresh_comp());
                    let arrow = self.u.fun(ty, result);
                    let outcome =
                        self.with_span(call.at, |this| this.u.unify_comp(applied.cty, arrow));
                    self.with_span(arg.span, |this| {
                        this.held(outcome.map_err(|err| Box::new((*err, Reason::Call))))
                    });
                    (ty, result)
                }
            };
            let nth = (args.len() > 1 && applied.returned.is_empty()).then_some(index + 1);
            unchecked.push(Passed {
                arg,
                ty,
                slot: Slot {
                    callee: call.callee.clone(),
                    param: self.u.param_name(applied.cty),
                    nth,
                },
            });
            call.args.push(arg.span);
            applied.cty = result;
        }
        self.note_call(call);
        applied.last().extend(self.check_arguments(why, &unchecked));
        applied
    }

    /// Whether `name`, if it names a head, is of one that never returns.
    fn never_returns(&mut self, name: Option<&str>) -> bool {
        name.and_then(|name| self.named_scheme(name))
            .is_some_and(|scheme| self.u.never_returns(scheme))
    }

    /// Whether `cty`, to which a call of `name` came, returns no block that
    /// would take one more argument.
    fn is_spent(&mut self, name: Option<&str>, cty: CompId) -> bool {
        matches!(self.u.inspect_comp(cty), CompHead::Return(..))
            && (self.never_returns(name) || self.u.probe(|u| u.counit(cty).is_none()))
    }

    /// Refuses `args` from `taken` on, for which `spent`, what `call` came to,
    /// has no use; `cty` is the type of the head, which `name` names.
    fn refuse_surplus(
        &mut self,
        name: Option<&str>,
        cty: CompId,
        call: &Call,
        spent: CompId,
        args: &[&Spanned<Val>],
        taken: usize,
    ) {
        let gives = (!self.never_returns(name)).then_some(spent);
        let last = self.u.spine(call.cty).0.pop();
        let list = last.is_some_and(|(_, ty)| self.u.inspect_ty_head(ty) == Some(Head::List));
        let kind = TypeErrorKind::ArgumentCount {
            callee: Callee::of(name),
            params: self.u.param_names(cty),
            given: args.len(),
            spent: Some(Spent {
                by: call.callee.clone(),
                gives: gives.map(|cty| self.u.show_comps([cty])),
                list: list && call.cty == cty,
            }),
        };
        let at = (args[taken].span).zip(args.last().and_then(|arg| arg.span));
        let at = at.map(|(first, last)| first.join(last));
        self.raise(TypeError {
            committed: gives.and_then(|cty| self.commitment(self.u.committed_span(cty)?)),
            ..TypeError::at(at.or(self.u.at), kind)
        });
    }

    /// Whether checking `args` may tell what `cty`, a call on them, does with
    /// one more: it returns, or its type is unknown but for theirs.
    fn undecided(&self, cty: CompId, args: &[Passed<'_>]) -> bool {
        match self.u.inspect_comp(cty) {
            CompHead::Fun(..) => false,
            CompHead::Return(..) => true,
            CompHead::Free => (self.u).occurs_in(cty, args.iter().map(|passed| passed.ty)),
        }
    }

    pub(super) fn named_scheme(&mut self, name: &str) -> Option<SchemeId> {
        self.env.lookup_scheme(name).or_else(|| {
            let builtins = self.builtins.clone();
            Some(self.builtin_scheme(builtins.value(name)?))
        })
    }

    /// Each argument against its own parameter type; `why` stands for all that
    /// a refused one would be told.
    fn check_arguments(&mut self, why: Option<&Reason>, args: &[Passed<'_>]) -> Vec<Spanned<Val>> {
        let blocks: Vec<_> = args
            .iter()
            .map(|passed| match &passed.arg.item {
                Val::Thunk(body) => {
                    let wanted = self.u.inspect_thunk(passed.ty).unwrap_or_else(|| {
                        let wanted = self.u.fresh_comp();
                        let thunk = self.u.thunk(wanted);
                        self.equate_argument(why, passed, thunk);
                        wanted
                    });
                    Some((body, wanted))
                }
                _ => None,
            })
            .collect();
        let generated = argument_order(args.iter().map(|passed| passed.arg))
            .into_iter()
            .map(|i| {
                let Passed { arg, slot, .. } = &args[i];
                let node = if let Some((body, wanted)) = blocks[i] {
                    let block = Reason::Block {
                        slot: slot.clone(),
                        params: written_params(body.shape()),
                    };
                    self.with_span(arg.span, |this| {
                        this.demand_block(arg.span, body, wanted, why.unwrap_or(&block))
                    })
                } else {
                    let (found, value) = self.field_val(arg);
                    self.equate_argument(why, &args[i], found);
                    value
                };
                (i, node)
            })
            .collect();
        in_source_order(generated)
    }

    /// `found`, the type of an argument, against its parameter's.
    fn equate_argument(&mut self, why: Option<&Reason>, passed: &Passed<'_>, found: TyId) {
        let Passed { arg, ty, slot } = passed;
        self.with_span(arg.span, |this| {
            let Err(err) = this.u.unify_ty(*ty, found) else {
                return;
            };
            let why = why.cloned().unwrap_or_else(|| {
                let types = this.u.show_tys([*ty, found]);
                Reason::Argument(Box::new(Argument {
                    slot: slot.clone(),
                    name: written(&arg.item).map(Into::into),
                    too_large: too_large(arg, &types[types.root()[0]].shape),
                    recursive: this.is_decided_by_recursion(slot, &types),
                    types,
                }))
            });
            this.refuse(Box::new((*err, why)), None, None);
        });
    }

    /// Whether what made the parameter `slot` what it is was an argument too,
    /// in a call that a function makes to itself.
    fn is_decided_by_recursion(&self, slot: &Slot, types: &Graph<[ValIx; 2]>) -> bool {
        let Callee(Some(name)) = &slot.callee else {
            return false;
        };
        self.env.member(name).is_some()
            && decider(slot, types).is_some_and(|(at, _)| {
                (self.calls.values()).any(|call| {
                    call.callee.0.as_ref() == Some(name) && call.args.contains(&Some(at))
                })
            })
    }

    fn demand_block(
        &mut self,
        span: Option<Span>,
        body: &ThunkNode,
        wanted: CompId,
        why: &Reason,
    ) -> Spanned<Val> {
        let node = self.scope(|this| this.check(body.shape(), wanted, why));
        Spanned::with_span(span, Val::thunk(Arc::new(node)))
    }

    pub(in crate::typecheck) fn refuse_spread(&mut self, argv: &[ValListElem], head: SpreadHead) {
        if let Some(span) = argv.iter().find_map(|slot| match slot {
            ValListElem::Spread(value) => Some(value.span),
            ValListElem::Single(_) => None,
        }) {
            self.with_span(span, |this| {
                this.diagnose(TypeErrorKind::SpreadIntoApplication { head });
            });
        }
    }

    /// Arguments of a refused call, generated only for their own diagnostics.
    pub(in crate::typecheck) fn infer_refused_args<'v>(
        &mut self,
        args: impl IntoIterator<Item = &'v Spanned<Val>>,
    ) {
        let args: Vec<_> = args.into_iter().collect();
        for i in argument_order(args.iter().copied()) {
            let arg = args[i];
            self.with_span(arg.span, |this| this.val(&arg.item, arg.span));
        }
    }

    /// A builtin's declared type, instantiated, and what its arrows end at.
    pub(in crate::typecheck) fn builtin_type(&mut self, entry: &Decl) -> (CompId, CompId) {
        let scheme = self.builtin_scheme(entry);
        let ty = self.u.instantiate(scheme);
        let body = self.u.inspect_thunk(ty);
        let body = body.expect("builtin declarations have thunk types");
        (body, self.u.spine(body).1)
    }

    /// `entry` applied to `argv`, and the boundary of its own call; `None` if refused.
    fn builtin_call(
        &mut self,
        entry: &Decl,
        name: &str,
        argv: &[ValListElem],
    ) -> Option<(Applied, Option<Boundary>)> {
        let arity = entry.fixed_arity();
        let (cty, tail) = self.builtin_type(entry);
        let Some(args) = argv_positional(argv) else {
            self.infer_refused_args(argv.iter().map(ValListElem::slot));
            let list_last = (self.u.spine(cty).0.last())
                .is_some_and(|&(_, ty)| self.u.inspect_ty_head(ty) == Some(Head::List));
            self.refuse_spread(
                argv,
                SpreadHead::Builtin {
                    name: name.into(),
                    arity,
                    list_last,
                },
            );
            return None;
        };
        if entry.diagnostic == BuiltinDiagnostic::Decoder && arity == 0 && !args.is_empty() {
            self.diagnose(TypeErrorKind::DecoderTakesNoArgument { name: name.into() });
            self.infer_refused_args(args.iter().copied());
            return None;
        }
        let boundary = self.boundary(entry, tail, arity - args.len().min(arity));
        let claim = entry.diagnostic == BuiltinDiagnostic::Claim;
        let why = claim.then_some(&Reason::Claim);
        Some((self.apply_args(cty, Some(name), why, &args), boundary))
    }

    /// For a boundary row, its call's weak result sealed into a pending site,
    /// awaiting `missing` more arguments.
    pub(in crate::typecheck) fn boundary(
        &mut self,
        entry: &Decl,
        declared_tail: CompId,
        missing: usize,
    ) -> Option<Boundary> {
        if !entry.is_boundary() {
            return None;
        }
        let CompHead::Return(_, ty) = self.u.inspect_comp(declared_tail) else {
            return None;
        };
        let span = *self.span_slot();
        self.u.mark_weak(
            ty,
            &WeakSource::Boundary {
                name: entry.name.as_ref().into(),
                span,
            },
        );
        Some((self.pending_site(ty), missing))
    }

    pub(in crate::typecheck) fn instantiate_comp(
        &mut self,
        name: &str,
        scheme: SchemeId,
    ) -> CompId {
        let ty = self.u.instantiate(scheme);
        self.forced_name(name, ty)
    }

    /// A builtin `head` applied to `args`; a boundary carries its site and is
    /// η-expanded over the arguments it still awaits.
    pub(in crate::typecheck) fn builtin_exec(
        &mut self,
        head: CommandWord,
        args: Vec<Spanned<Val>>,
        redirects: Redirects<Val>,
        boundary: Option<Boundary>,
        span: Option<Span>,
    ) -> Comp {
        let (site, missing) = boundary.unzip();
        let exec = Exec {
            head,
            argv: args.into_iter().map(ValListElem::Single).collect(),
            redirects,
            site,
        };
        eta_exec(exec, missing.unwrap_or(0), span, &mut self.synth_counter)
    }

    pub(in crate::typecheck) fn exec(&mut self, comp: &Comp, exec: &Exec) -> (CompId, CompKind) {
        let redirects = self.redirect_operands(&exec.redirects);
        let (cty, node) = match &exec.head {
            CommandWord::Name(CommandName::Bare(name)) => {
                self.exec_comp_ty(comp, name, exec, redirects)
            }
            CommandWord::External(name)
            | CommandWord::Name(name @ (CommandName::Path(_) | CommandName::Abbrev(_))) => {
                let (cty, argv) = self.external_exec_comp_ty(&name.written(), &exec.argv, false);
                (cty, exec_node(&exec.head, argv, redirects, None))
            }
        };
        let cty = if exec.redirects.is_empty() {
            cty
        } else {
            self.redirected(comp, cty, &exec.redirects)
        };
        (cty, node)
    }

    fn exec_comp_ty(
        &mut self,
        comp: &Comp,
        name: &Name,
        exec: &Exec,
        redirects: Redirects<Val>,
    ) -> (CompId, CompKind) {
        // A manifest clone shares its rows, and so their scheme caches.
        let builtins = self.builtins.clone();
        match self.head_class(&builtins, name) {
            HeadClass::Binding(scheme, residual) => {
                let ty = self.u.instantiate(scheme);
                self.note_residual_use(name, residual.as_ref(), ty);
                let head_ty = self.forced_name(name, ty);
                let Some(args) = argv_positional(&exec.argv) else {
                    self.infer_refused_args(exec.argv.iter().map(ValListElem::slot));
                    self.refuse_spread(&exec.argv, SpreadHead::Applied);
                    return (self.u.fresh_comp(), CompKind::Return(Val::Unit));
                };
                let applied = self.apply_args(head_ty, Some(name), None, &args);
                self.exec_applied(applied, redirects, |_, own, redirects| {
                    let argv = own.into_iter().map(ValListElem::Single).collect();
                    exec_node(&exec.head, argv, redirects, None)
                })
            }
            HeadClass::Value(entry) => {
                let Some((applied, boundary)) = self.builtin_call(entry, name, &exec.argv) else {
                    return (self.u.fresh_comp(), CompKind::Return(Val::Unit));
                };
                self.exec_applied(applied, redirects, |this, own, redirects| {
                    let head = exec.head.clone();
                    this.builtin_exec(head, own, redirects, boundary, comp.span)
                        .item
                })
            }
            HeadClass::ArgvBuiltin(Takes::Printable) => {
                let argv = self.argv(&exec.argv, &ArgvBoundary::InShell(name.to_string()));
                (
                    self.u.command(),
                    exec_node(&exec.head, argv, redirects, None),
                )
            }
            HeadClass::External | HeadClass::ArgvBuiltin(Takes::Words) => {
                let (cty, argv) =
                    self.external_exec_comp_ty(name, &exec.argv, self.env.is_handled(name));
                (cty, exec_node(&exec.head, argv, redirects, None))
            }
        }
    }

    /// The call of `applied`'s own arguments, then of what it returns: the
    /// redirects are the call's own, or enclose both.
    fn exec_applied(
        &mut self,
        applied: Applied,
        redirects: Redirects<Val>,
        call: impl FnOnce(&mut Self, Vec<Spanned<Val>>, Redirects<Val>) -> CompKind,
    ) -> (CompId, CompKind) {
        let Applied { cty, own, returned } = applied;
        if returned.is_empty() || redirects.is_empty() {
            let first = call(self, own, redirects);
            return (cty, self.run_returned(first, returned));
        }
        let first = call(self, own, Redirects::default());
        let body = self.run_returned(first, returned);
        let body = Arc::new(Spanned::with_span(*self.span_slot(), body));
        (cty, CompKind::Redirect { body, redirects })
    }

    fn head_class<'m>(&self, builtins: &'m Manifest, name: &str) -> HeadClass<'m> {
        if let Some((scheme, residual)) = self.env.lookup_residual(name) {
            HeadClass::Binding(scheme, residual)
        } else if let Some(entry) = builtins.value(name) {
            HeadClass::Value(entry)
        } else if let Some(Convention::Argv(takes)) =
            builtins.argv_builtin(name).map(|row| row.convention)
        {
            HeadClass::ArgvBuiltin(takes)
        } else {
            HeadClass::External
        }
    }

    fn external_exec_comp_ty(
        &mut self,
        shown: &str,
        argv: &[ValListElem],
        handled: bool,
    ) -> (CompId, Box<[ValListElem]>) {
        (
            self.u.command(),
            self.argv(
                argv,
                &ArgvBoundary::Exec {
                    command: shown.into(),
                    handled,
                },
            ),
        )
    }

    pub(in crate::typecheck) fn argv(
        &mut self,
        argv: &[ValListElem],
        boundary: &ArgvBoundary,
    ) -> Box<[ValListElem]> {
        let generated = argument_order(argv.iter().map(ValListElem::slot))
            .into_iter()
            .map(|i| {
                let arg = argv[i].slot();
                let node = self.with_span(arg.span, |this| {
                    let (ty, value) = this.val(&arg.item, arg.span);
                    let node = Spanned::with_span(arg.span, value);
                    match &argv[i] {
                        ValListElem::Single(_) => {
                            this.gate(ty, boundary.clone());
                            ValListElem::Single(node)
                        }
                        ValListElem::Spread(_) => {
                            let elem = this.u.fresh_ty();
                            let list = this.u.list(elem);
                            this.equate(ty, list, &Reason::ListSpread);
                            ValListElem::Spread(node)
                        }
                    }
                });
                (i, node)
            })
            .collect();
        in_source_order(generated).into()
    }

    /// Check `block` against `arm`'s parameter spine and `Command` tail.
    pub(in crate::typecheck) fn arm(&mut self, block: &Val, arm: Arm<'_>, at: Option<Span>) -> Val {
        let params = arm.params(&mut self.u);
        let params_why = Reason::HandlerParams(arm.standing());
        let block = Spanned::with_span(at, block);
        let cmd = self.u.command();
        let stands_in = Reason::StandsIn(arm.standing());
        if matches!(block.item, Val::Thunk(_)) {
            let value = self.u.fresh_ty();
            let producer = self.produces(value);
            let node = self.check_arm(
                &block,
                &params,
                Demand::new(producer, &params_why),
                &Reason::HandlerArm,
                Some(&params_why),
            );
            self.with_span(at, |this| this.equate_comp(cmd, producer, &stands_in));
            node
        } else {
            self.check_arm(
                &block,
                &params,
                Demand::new(cmd, &stands_in),
                &Reason::HandlerArm,
                Some(&params_why),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::{Abbrev, Base};
    use crate::source::FileId;
    use crate::test_helper::core_schemes;
    use crate::ty::{Binders, Ty};
    use crate::typecheck::Unit;
    use crate::typecheck::generate::tests::{generator, refused};
    use crate::typecheck::tests::{accepts, check, refuses};

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    fn home(start: u32) -> Comp {
        Spanned::new(
            at(start),
            CompKind::Abbrev(Abbrev {
                base: Base::Home,
                suffix: None,
            }),
        )
    }

    fn block(start: u32) -> Spanned<Val> {
        Spanned::new(at(start), Val::thunk(Arc::new(home(start))))
    }

    fn bare(name: &str, argv: Box<[ValListElem]>) -> Comp {
        Spanned::new(
            at(0),
            exec_node(
                &CommandWord::Name(CommandName::Bare(name.into())),
                argv,
                Redirects::default(),
                None,
            ),
        )
    }

    #[test]
    fn argument_order_defers_literal_blocks_and_preserves_source_slots() {
        let args = [
            block(1),
            Spanned::new(at(2), Val::Int(2)),
            block(3),
            Spanned::new(at(4), Val::Int(4)),
        ];
        assert_eq!(argument_order(&args), [1, 3, 0, 2]);
    }

    #[test]
    fn handled_external_keeps_its_gate_and_hint_after_scope_exit() {
        let mut generator = generator();
        generator.scope(|this| {
            this.env.bind_handler("tool".into());
            let call = bare("tool", vec![ValListElem::Single(block(1))].into());
            this.statement(&call, &Reason::DiscardedValueShape);
        });
        assert!(!generator.env.is_handled("tool"));
        let (_, errors) = refused(generator);
        assert_eq!(errors.len(), 1);
        assert!(matches!(
            errors[0].kind,
            TypeErrorKind::ExecArgNotText { handled: true, .. }
        ));
        assert!(
            errors[0]
                .hint()
                .unwrap()
                .contains("`tool` has a handler here")
        );
    }

    /// A handler stands in for its bare name alone, so no other head's refusal
    /// speaks of it.
    #[test]
    fn a_path_or_forced_head_never_reports_a_handler() {
        for (head, told) in [
            ("tool", true),
            ("^tool", false),
            ("./tool", false),
            ("~/tool", false),
        ] {
            let src = format!("within [handlers: [:, tool: {{ |a| echo x }}]] {{ {head} [1] }}");
            let errors = check(Unit::Script, core_schemes(), &src).unwrap_err();
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}")
            };
            let hint = error.hint().unwrap();
            assert_eq!(
                hint.contains("`tool` has a handler here"),
                told,
                "{src}: {hint}"
            );
        }
    }

    /// The elaborator is told of no session binding, so its head arrives as a
    /// command's.
    #[test]
    fn a_session_head_must_be_a_thunk() {
        let mut schemes = core_schemes();
        schemes
            .bindings
            .push(("date".into(), Binders::close(|_| Ty::int())));
        let errors = check(Unit::Script, schemes, "date +%s").unwrap_err();
        assert_eq!(errors[0].kind.code(), "T0072");
    }

    #[test]
    fn a_call_is_typed_by_what_its_head_names() {
        const LIST: &str = "write the arguments from the second on as one list";
        refuses(
            Unit::Script,
            &[
                ("intercalate ', ' a b c", "T0011", LIST, "b c"),
                ("upper 1 2", "T0011", "`upper` takes 1 argument", "2"),
                // What never returns, however it is named, returns no block.
                (
                    "$fail [status: 1, message: 'a'] 'b'",
                    "T0011",
                    "`fail` never returns",
                    "'b'",
                ),
                // The surplus went to the function returned.
                (
                    "nth 0 [{ |x y| return $y }] 1",
                    "T0011",
                    "the block takes 2 arguments, `x` and `y`, but this call gives it 1",
                    "nth 0 [{ |x y| return $y }] 1",
                ),
                // A handler leaves a command's output text.
                (
                    "let n = tool x; $[$n + 1]",
                    "T0074",
                    "`n` is text (String)",
                    "$n",
                ),
                (
                    "within [handlers: [:, tool: { |a| echo 1 }]] { let n = tool x; $[$n + 1] }",
                    "T0074",
                    "`n` is text (String)",
                    "$n",
                ),
            ],
        );
        accepts(
            Unit::Script,
            &[
                "let upper = { |x| return 41 }; let n = upper 'x'; $[$n + 1]",
                "let echo = { |x| return 41 }; let n = echo 'x'; $[$n + 1]",
            ],
        );
    }
}
