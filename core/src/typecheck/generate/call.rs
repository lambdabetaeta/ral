//! Calls, argv boundaries and handler arms.

use super::{ArgvBoundary, Generator, eta_exec, exec_node, fresh_name, written};
use crate::ir::{
    CommandName, CommandWord, Comp, CompKind, Exec, ThunkNode, Val, ValListElem, argv_positional,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::{Name, Pattern, Redirects};
use crate::ty::{Head, Scheme, SiteCell};
use crate::typecheck::builtins::{Arm, BuiltinDiagnostic, Convention, Decl, Manifest, Takes};
use crate::typecheck::error::{ArityClash, Reason, SpreadHead, TypeErrorKind};
use crate::typecheck::unify::{CompHead, CompId, SchemeId, TyId, WeakSource};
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

/// An argument, the parameter it fills, and its number in the call where that
/// call has several.
type Slot<'v> = (&'v Spanned<Val>, TyId, Option<usize>);

/// The variable `head` forces, when it is written `!$x`.
fn forced_variable(head: &Comp) -> Option<&str> {
    match &head.item {
        CompKind::Force(value) => written(value),
        _ => None,
    }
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
        let Applied { cty, own, returned } =
            self.apply_args(head_ty, forced_variable(head), args.iter());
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

    /// `cty`, which the variable `callee` names when it is one, applied to
    /// `args`, left to right: a function takes the next, and a thunk returned
    /// before they are all taken is run on the rest.
    fn apply_args<'v>(
        &mut self,
        cty: CompId,
        callee: Option<&str>,
        args: impl ExactSizeIterator<Item = &'v Spanned<Val>>,
    ) -> Applied {
        let recursive: Option<Name> = callee
            .filter(|name| self.env.is_recursive_binding(name))
            .map(Into::into);
        let given = args.len();
        let returns = callee
            .and_then(|name| self.named_scheme(name))
            .is_none_or(|scheme| !self.u.never_returns(scheme));
        let mut applied = Applied {
            cty,
            own: Vec::new(),
            returned: Vec::new(),
        };
        let mut unchecked: Vec<Slot<'v>> = Vec::new();
        for (index, arg) in args.enumerate() {
            if self.undecided(applied.cty, &unchecked) {
                let checked = std::mem::take(&mut unchecked);
                let nodes = self.check_arguments(&checked, &Reason::Argument, recursive.as_ref());
                applied.last().extend(nodes);
            }
            while returns && let Some(body) = self.u.counit(applied.cty) {
                applied.cty = body;
                applied.returned.push(Vec::new());
            }
            let param = self.u.fresh_ty();
            let result = self.u.fresh_comp();
            let arrow = self.u.fun(param, result);
            self.with_span(arg.span, |this| {
                this.equate_comp_with(applied.cty, arrow, || match &recursive {
                    Some(name) => Reason::RecursiveArity {
                        name: name.clone(),
                        takes: index,
                        given,
                    },
                    None => Reason::Call,
                })
            });
            unchecked.push((arg, param, (given > 1).then_some(index + 1)));
            applied.cty = result;
        }
        let nodes = self.check_arguments(&unchecked, &Reason::Argument, recursive.as_ref());
        applied.last().extend(nodes);
        applied
    }

    /// The reason a clash at `comp` gives if it is a recursive call that leaves
    /// `cty`, its type, waiting for arguments.
    pub(super) fn short_recursion(&self, comp: &Comp, mut cty: CompId) -> Option<Reason> {
        let (head, given) = match &comp.item {
            CompKind::App { head, args } => (&**head, args.len()),
            _ => (comp, 0),
        };
        let name = forced_variable(head).filter(|name| self.env.is_recursive_binding(name))?;
        let mut takes = given;
        while let CompHead::Fun(_, body) = self.u.inspect_comp(cty) {
            cty = body;
            takes += 1;
        }
        (takes > given).then(|| Reason::RecursiveArity {
            name: name.into(),
            takes,
            given,
        })
    }

    /// Whether checking `args` may tell what `cty`, a call on them, does with
    /// one more: it returns, or its type is unknown but for theirs.
    fn undecided(&self, cty: CompId, args: &[Slot<'_>]) -> bool {
        match self.u.inspect_comp(cty) {
            CompHead::Fun(..) => false,
            CompHead::Return(..) => true,
            CompHead::Free => (self.u).occurs_in(cty, args.iter().map(|&(_, param, _)| param)),
        }
    }

    fn named_scheme(&mut self, name: &str) -> Option<SchemeId> {
        self.env.lookup_scheme(name).or_else(|| {
            let builtins = self.builtins.clone();
            Some(self.builtin_scheme(builtins.value(name)?))
        })
    }

    /// Each argument against its own parameter type; `recursive` names the
    /// function called inside its own recursion.
    fn check_arguments(
        &mut self,
        args: &[Slot<'_>],
        why: &Reason,
        recursive: Option<&Name>,
    ) -> Vec<Spanned<Val>> {
        let blocks: Vec<_> = args
            .iter()
            .map(|&(arg, ty, nth)| match &arg.item {
                Val::Thunk(body) => {
                    let wanted = self.u.fresh_comp();
                    self.with_span(arg.span, |this| {
                        let thunk = this.u.thunk(wanted);
                        this.equate_argument(ty, thunk, why, recursive, nth);
                    });
                    Some((body, wanted))
                }
                _ => None,
            })
            .collect();
        let generated = argument_order(args.iter().map(|&(arg, ..)| arg))
            .into_iter()
            .map(|i| {
                let &(arg, ty, nth) = &args[i];
                let node = self.with_span(arg.span, |this| {
                    if let Some((body, wanted)) = blocks[i] {
                        this.demand_block(arg.span, body, wanted, why)
                    } else {
                        let (found, value) = this.val(&arg.item, arg.span);
                        this.equate_argument(ty, found, why, recursive, nth);
                        Spanned::with_span(arg.span, value)
                    }
                });
                (i, node)
            })
            .collect();
        in_source_order(generated)
    }

    /// `found`, an argument, against the parameter `param`.
    fn equate_argument(
        &mut self,
        param: TyId,
        found: TyId,
        why: &Reason,
        recursive: Option<&Name>,
        nth: Option<usize>,
    ) {
        let outcome = self.u.unify_ty(param, found);
        self.held(outcome.map_err(|err| {
            let why = match recursive {
                Some(name) => Reason::RecursiveArgument {
                    name: name.clone(),
                    nth,
                    types: self.u.show_tys([param, found]),
                },
                None => why.clone(),
            };
            Box::new((*err, why))
        }));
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

    /// Unpack a declared builtin's curried spine directly in the unifier.
    pub(in crate::typecheck) fn declared_spine(&mut self, entry: &Decl) -> (Vec<TyId>, CompId) {
        let scheme = self.builtin_scheme(entry);
        let declared = self.u.instantiate(scheme);
        let mut tail = self
            .u
            .inspect_thunk(declared)
            .expect("builtin declarations have thunk types");
        let mut params = Vec::new();
        while let CompHead::Fun(param, next) = self.u.inspect_comp(tail) {
            params.push(param);
            tail = next;
        }
        (params, tail)
    }

    /// `entry` applied to `argv`, and the boundary of its own call; `None` if refused.
    fn builtin_call(
        &mut self,
        entry: &Decl,
        name: &str,
        argv: &[ValListElem],
    ) -> Option<(Applied, Option<Boundary>)> {
        let arity = entry.fixed_arity();
        let (mut params, tail) = self.declared_spine(entry);
        let list_last = params
            .last()
            .is_some_and(|&ty| self.u.inspect_ty_head(ty) == Some(Head::List));
        let Some(args) = argv_positional(argv) else {
            self.infer_refused_args(argv.iter().map(ValListElem::slot));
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
        if args.len() > arity && !self.may_return_a_block(entry, tail) {
            self.diagnose(match entry.diagnostic {
                BuiltinDiagnostic::Decoder if arity == 0 => {
                    TypeErrorKind::DecoderTakesNoArgument { name: name.into() }
                }
                _ => TypeErrorKind::BuiltinArity {
                    clash: ArityClash::of(entry, args.len()),
                    list_last,
                },
            });
            self.infer_refused_args(args.iter().copied());
            return None;
        }
        let (own, surplus) = args.split_at(args.len().min(arity));
        let boundary = self.boundary(entry, tail, arity - own.len());
        let rest = params.split_off(own.len());
        let typed: Vec<_> = (own.iter().copied())
            .zip(params)
            .map(|(arg, ty)| (arg, ty, None))
            .collect();
        let why = match entry.diagnostic {
            BuiltinDiagnostic::Claim => Reason::Claim,
            BuiltinDiagnostic::Decoder | BuiltinDiagnostic::None => Reason::Argument,
        };
        let own = self.check_arguments(&typed, &why, None);
        let cty = self.u.arrows(rest, tail);
        let past = self.apply_args(cty, None, surplus.iter().copied());
        Some((Applied { own, ..past }, boundary))
    }

    /// Whether `entry`, which ends in `tail`, may return a block to take more
    /// arguments than its own.
    fn may_return_a_block(&mut self, entry: &Decl, tail: CompId) -> bool {
        let scheme = self.builtin_scheme(entry);
        matches!(self.u.inspect_comp(tail), CompHead::Return(_, ty)
            if matches!(self.u.inspect_ty_head(ty), None | Some(Head::Thunk)))
            && !self.u.never_returns(scheme)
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
            self.redirected(cty, exec.redirects.stdout.is_some())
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
                let applied = self.apply_args(head_ty, Some(name), args.into_iter());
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
        let stands_in = || Reason::StandsIn(arm.standing());
        if matches!(block.item, Val::Thunk(_)) {
            let value = self.u.fresh_ty();
            let producer = self.produces(value);
            let node = self.check_arm(
                &block,
                &params,
                producer,
                &Reason::HandlerArm,
                Some(&params_why),
                &params_why,
            );
            self.with_span(at, |this| this.equate_comp_with(cmd, producer, stands_in));
            node
        } else {
            self.check_arm(
                &block,
                &params,
                cmd,
                &Reason::HandlerArm,
                Some(&params_why),
                &stands_in(),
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
            this.statement(&bare("tool", vec![ValListElem::Single(block(1))].into()));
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
        const LIST: &str = "write the arguments from the 2nd on as one list";
        refuses(
            Unit::Script,
            &[
                (
                    "intercalate ', ' a b c",
                    "T0050",
                    LIST,
                    "intercalate ', ' a b c",
                ),
                (
                    "upper 1 2",
                    "T0050",
                    "`upper` expected 1 argument",
                    "upper 1 2",
                ),
                // What never returns, however it is named, returns no block.
                (
                    "$fail [status: 1, message: 'a'] 'b'",
                    "T0011",
                    "remove this argument",
                    "'b'",
                ),
                // The surplus went to the function returned.
                (
                    "nth 0 [{ |x y| return $y }] 1",
                    "T0011",
                    "apply it to what's left",
                    "nth 0 [{ |x y| return $y }] 1",
                ),
                // A handler leaves a command's output text.
                (
                    "let n = tool x; $[$n + 1]",
                    "T0074",
                    "a number",
                    "$[$n + 1]",
                ),
                (
                    "within [handlers: [:, tool: { |a| echo 1 }]] { let n = tool x; $[$n + 1] }",
                    "T0074",
                    "a number",
                    "$[$n + 1]",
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
