//! Calls, argv boundaries and handler arms.

use super::{ArgvBoundary, Generator, eta_exec, exec_node, written};
use crate::ir::{
    CommandName, CommandWord, Comp, CompKind, Exec, ThunkNode, Val, ValListElem, argv_positional,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::{Name, Redirects};
use crate::ty::{Head, Scheme, SiteCell};
use crate::typecheck::builtins::{Arm, BuiltinDiagnostic, Decl, Manifest};
use crate::typecheck::error::{ArityClash, Reason, SpreadHead, TypeErrorKind};
use crate::typecheck::unify::{CompHead, CompId, SchemeId, TyId, WeakSource};
use std::sync::Arc;

/// A boundary call's pending site and the arguments it still awaits.
pub(super) type Boundary = (SiteCell, usize);

type BuiltinCall = (CompId, Vec<Spanned<Val>>, Option<Boundary>);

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
    ArgvBuiltin,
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
        let (cty, args) = self.apply_args(head_ty, forced_variable(head), args.iter());
        let item = if args.is_empty() {
            head_node.item
        } else {
            CompKind::App {
                head: Arc::new(head_node),
                args: args.into(),
            }
        };
        (cty, item)
    }

    /// `head`, which the variable `callee` names when it is one, applied to
    /// `args`.  The chain is always left-to-right; only argument generation is
    /// permuted.
    fn apply_args<'v>(
        &mut self,
        mut head: CompId,
        callee: Option<&str>,
        args: impl IntoIterator<Item = &'v Spanned<Val>>,
    ) -> (CompId, Vec<Spanned<Val>>) {
        let recursive = callee.is_some_and(|name| self.env.is_recursive_binding(name));
        let args: Vec<_> = args
            .into_iter()
            .map(|arg| (arg, self.u.fresh_ty()))
            .collect();
        for &(arg, param_ty) in &args {
            head = self.with_span(arg.span, |this| {
                let returns_block = matches!(
                    this.u.inspect_comp(head),
                    CompHead::Return(_, ty) if this.u.inspect_ty_head(ty) == Some(Head::Thunk)
                );
                let res = this.u.fresh_comp();
                let arrow = this.u.fun(param_ty, res);
                this.equate_comp_with(head, arrow, || match (returns_block, recursive) {
                    (true, _) => Reason::CallsReturnedBlock {
                        callee: callee.map(str::to_owned),
                    },
                    (false, true) => Reason::LetRecSelf,
                    (false, false) => Reason::Call,
                });
                res
            });
        }
        let why = if recursive {
            Reason::LetRecSelf
        } else {
            Reason::Argument
        };
        let nodes = self.check_arguments(&args, &why);
        (head, nodes)
    }

    /// Each argument against its own parameter type.
    fn check_arguments(
        &mut self,
        args: &[(&Spanned<Val>, TyId)],
        why: &Reason,
    ) -> Vec<Spanned<Val>> {
        let blocks: Vec<_> = args
            .iter()
            .map(|&(arg, ty)| match &arg.item {
                Val::Thunk(body) => {
                    let wanted = self.u.fresh_comp();
                    self.with_span(arg.span, |this| {
                        let thunk = this.u.thunk(wanted);
                        this.equate(ty, thunk, why);
                    });
                    Some((body, wanted))
                }
                _ => None,
            })
            .collect();
        let generated = argument_order(args.iter().map(|&(arg, _)| arg))
            .into_iter()
            .map(|i| {
                let &(arg, ty) = &args[i];
                let node = self.with_span(arg.span, |this| {
                    if let Some((body, wanted)) = blocks[i] {
                        this.demand_block(arg.span, body, wanted, why)
                    } else {
                        let (found, value) = this.val(&arg.item, arg.span);
                        this.equate(ty, found, why);
                        Spanned::with_span(arg.span, value)
                    }
                });
                (i, node)
            })
            .collect();
        in_source_order(generated)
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

    fn builtin_call(&mut self, entry: &Decl, name: &str, argv: &[ValListElem]) -> BuiltinCall {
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
            return (self.u.fresh_comp(), Vec::new(), None);
        };
        if args.len() > arity {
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
            return (self.u.fresh_comp(), Vec::new(), None);
        }
        let boundary = self.boundary(entry, tail, arity - args.len());
        let rest = params.split_off(args.len());
        let typed: Vec<_> = args.iter().copied().zip(params).collect();
        let nodes = self.check_arguments(&typed, &Reason::Argument);
        let cty = self.u.arrows(rest, tail);
        (cty, nodes, boundary)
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
                let (cty, args) = self.apply_args(head_ty, Some(name), args);
                let argv = args.into_iter().map(ValListElem::Single).collect();
                (cty, exec_node(&exec.head, argv, redirects, None))
            }
            HeadClass::Value(entry) => {
                let (cty, args, boundary) = self.builtin_call(entry, name, &exec.argv);
                let call =
                    self.builtin_exec(exec.head.clone(), args, redirects, boundary, comp.span);
                (cty, call.item)
            }
            HeadClass::ArgvBuiltin => {
                let argv = self.argv(&exec.argv, &ArgvBoundary::InShell(name.to_string()));
                (
                    self.u.command(),
                    exec_node(&exec.head, argv, redirects, None),
                )
            }
            HeadClass::External => {
                let (cty, argv) =
                    self.external_exec_comp_ty(name, &exec.argv, self.env.is_handled(name));
                (cty, exec_node(&exec.head, argv, redirects, None))
            }
        }
    }

    fn head_class<'m>(&self, builtins: &'m Manifest, name: &str) -> HeadClass<'m> {
        if let Some((scheme, residual)) = self.env.lookup_residual(name) {
            HeadClass::Binding(scheme, residual)
        } else if let Some(entry) = builtins.value(name) {
            HeadClass::Value(entry)
        } else if builtins.argv_builtin(name).is_some() {
            HeadClass::ArgvBuiltin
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
