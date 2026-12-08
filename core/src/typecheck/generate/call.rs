//! Calls, argv boundaries and handler arms.

use super::control::JoinArm;
use super::{ArgvBoundary, Generator, eta_exec, exec_node, written};
use crate::ir::{
    Argv, CommandName, CommandWord, Comp, CompKind, Exec, Redirects, ThunkNode, Val, ValListElem,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::ty::{Head, Scheme, Site};
use crate::typecheck::builtins::{Arm, BuiltinDiagnostic, Decl};
use crate::typecheck::error::{Reason, SpreadHead, TypeErrorKind};
use crate::typecheck::unify::{CompHead, CompId, SchemeId, TyId, WeakSource};
use std::sync::Arc;

type BuiltinCall = (CompId, Vec<Spanned<Val>>, Option<Arc<Site>>);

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

enum HeadClass {
    Binding(SchemeId, Option<Arc<Scheme>>),
    Value(Decl),
    BaseFrame,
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
                let cty = this.forced(value, ty, Reason::Head { name: None });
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
                let why = this.link_reason(head, callee, recursive);
                let res = this.u.fresh_comp();
                let arrow = this.u.fun(param_ty, res);
                this.equate_comp(head, arrow, why);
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

    /// Why `head` must take the next argument: a head that returns a block
    /// takes none until that block is forced.
    fn link_reason(&self, head: CompId, callee: Option<&str>, recursive: bool) -> Reason {
        let returns_block = matches!(
            self.u.inspect_comp(head),
            CompHead::Return(_, ty) if self.u.inspect_ty_head(ty) == Some(Head::Thunk)
        );
        match (returns_block, recursive) {
            (true, _) => Reason::CallsReturnedBlock {
                callee: callee.map(str::to_owned),
            },
            (false, true) => Reason::LetRecSelf,
            (false, false) => Reason::Call,
        }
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
                        this.equate(ty, thunk, why.clone());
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
                        this.equate(ty, found, why.clone());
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

    pub(in crate::typecheck) fn refuse_spread(&mut self, argv: &Argv, head: SpreadHead) {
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

    fn builtin_call(&mut self, entry: &Decl, name: &str, argv: &Argv) -> BuiltinCall {
        let arity = entry.fixed_arity();
        let (mut params, tail) = self.declared_spine(entry);
        let list_last = params
            .last()
            .is_some_and(|&ty| self.u.inspect_ty_head(ty) == Some(Head::List));
        let Some(args) = argv.positional() else {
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
                    name: name.into(),
                    expected: arity,
                    got: args.len(),
                    list_last,
                },
            });
            self.infer_refused_args(args.iter().copied());
            return (self.u.fresh_comp(), Vec::new(), None);
        }
        let site = self.boundary_site(entry, tail);
        let rest = params.split_off(args.len());
        let typed: Vec<_> = args.iter().copied().zip(params).collect();
        let nodes = self.check_arguments(&typed, &Reason::Argument);
        let cty = self.u.arrows(rest, tail);
        (cty, nodes, site)
    }

    pub(in crate::typecheck) fn boundary_site(
        &mut self,
        entry: &Decl,
        declared_tail: CompId,
    ) -> Option<Arc<Site>> {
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
        Some(self.pending_site(ty))
    }

    pub(in crate::typecheck) fn instantiate_comp(
        &mut self,
        name: &str,
        scheme: SchemeId,
    ) -> CompId {
        let ty = self.u.instantiate(scheme);
        self.forced_name(name, ty)
    }

    pub(in crate::typecheck) fn eta_boundary_exec(
        &mut self,
        head: CommandWord,
        args: Vec<Spanned<Val>>,
        redirects: Redirects<Val>,
        site: Option<Arc<Site>>,
        missing: usize,
        span: Option<Span>,
    ) -> Comp {
        let exec = Exec {
            head,
            argv: args.into_iter().map(ValListElem::Single).collect(),
            redirects,
            site,
        };
        eta_exec(exec, missing, span, &mut self.synth_counter)
    }

    pub(in crate::typecheck) fn exec(&mut self, comp: &Comp, exec: &Exec) -> (CompId, CompKind) {
        let redirects = self.redirect_operands(&exec.redirects);
        let (cty, node) = match &exec.head {
            CommandWord::Name(CommandName::Bare(name)) => {
                self.exec_comp_ty(comp, name, exec, redirects)
            }
            CommandWord::External(name)
            | CommandWord::Name(name @ (CommandName::Path(_) | CommandName::TildePath(_))) => {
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
        name: &str,
        exec: &Exec,
        redirects: Redirects<Val>,
    ) -> (CompId, CompKind) {
        match self.head_class(name) {
            HeadClass::Binding(scheme, residual) => {
                let ty = self.u.instantiate(scheme);
                self.note_residual_use(name, residual.as_ref(), ty);
                let head_ty = self.forced_name(name, ty);
                let Some(args) = exec.argv.positional() else {
                    self.infer_refused_args(exec.argv.iter().map(ValListElem::slot));
                    self.refuse_spread(&exec.argv, SpreadHead::Applied);
                    return (self.u.fresh_comp(), CompKind::Return(Val::Unit));
                };
                let (cty, args) = self.apply_args(head_ty, Some(name), args);
                let argv = args.into_iter().map(ValListElem::Single).collect();
                (cty, exec_node(&exec.head, argv, redirects, None))
            }
            HeadClass::Value(entry) => {
                let (cty, args, site) = self.builtin_call(&entry, name, &exec.argv);
                let missing = if site.is_some() {
                    entry.fixed_arity() - args.len()
                } else {
                    0
                };
                let call = self.eta_boundary_exec(
                    exec.head.clone(),
                    args,
                    redirects,
                    site,
                    missing,
                    comp.span,
                );
                (cty, call.item)
            }
            HeadClass::BaseFrame => {
                let argv = self.argv(&exec.argv, &ArgvBoundary::InShell(name.into()));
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

    fn head_class(&self, name: &str) -> HeadClass {
        if let Some((scheme, residual)) = self.env.lookup_residual(name) {
            HeadClass::Binding(scheme, residual)
        } else if let Some(entry) = self.builtins.value(name).map(Decl::warmed) {
            HeadClass::Value(entry)
        } else if self.builtins.base_frame(name).is_some() {
            HeadClass::BaseFrame
        } else {
            HeadClass::External
        }
    }

    fn external_exec_comp_ty(&mut self, shown: &str, argv: &Argv, handled: bool) -> (CompId, Argv) {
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

    pub(in crate::typecheck) fn argv(&mut self, argv: &Argv, boundary: &ArgvBoundary) -> Argv {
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
                            this.equate(ty, list, Reason::ListSpread);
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
        let standing = arm.standing();
        let params_why = Reason::HandlerParams(standing.clone());
        let join = JoinArm::with_reasons(block, at, params, Reason::HandlerArm, params_why.clone());
        let cmd = self.u.command();
        let stands_in = Reason::StandsIn(standing);
        match block {
            Val::Thunk(_) => {
                let value = self.u.fresh_ty();
                let producer = self.produces(value);
                let node = self.check_arm(&join, producer, &params_why);
                self.with_span(at, |this| {
                    this.equate_comp(cmd, producer, stands_in);
                });
                node
            }
            _ => self.check_arm(&join, cmd, &stands_in),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::TildePath;
    use crate::source::FileId;
    use crate::ty::{Binders, CompTy, Ty};
    use crate::typecheck::SessionSchemes;
    use crate::typecheck::builtins::{Convention, Manifest, scheme};
    use crate::typecheck::generate::tests::{generator, refused, solved};
    use crate::typecheck::unify::Unifier;
    use std::borrow::Cow;

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    fn home(start: u32) -> Comp {
        Spanned::new(at(start), CompKind::Tilde(TildePath { suffix: None }))
    }

    fn block(start: u32) -> Spanned<Val> {
        Spanned::new(at(start), Val::thunk(Arc::new(home(start))))
    }

    fn bare(name: &str, argv: Argv) -> Comp {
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
    fn apply_args_chains_cbpv_arrows_left_to_right_and_keeps_source_spans() {
        let mut generator = generator();
        let head = generator.u.fresh_comp();
        let args = [block(1), block(2)];
        let (result, nodes) = generator.apply_args(head, None, &args);
        let param = Ty::thunk(CompTy::pure(Ty::string()));
        let context = generator.u.embed_comp(&CompTy::arrows(
            [param.clone(), param],
            CompTy::pure(Ty::int()),
        ));
        assert!(generator.equate_comp(head, context, Reason::Argument));
        assert_eq!(
            nodes.iter().map(|node| node.span).collect::<Vec<_>>(),
            [Some(at(1)), Some(at(2))]
        );
        let u = solved(generator);
        assert_eq!(u.shown_comp(result), "Returns Integer");
    }

    #[test]
    fn app_preserves_lambda_head_and_infers_return_type() {
        let mut generator = generator();
        let head = Spanned::new(
            at(1),
            CompKind::Lam {
                param: "arg".into(),
                body: Arc::new(home(2)),
            },
        );
        let (cty, item) = generator.app(&head, &[block(3)]);
        let CompKind::App { head, args } = item else {
            panic!("application preserved")
        };
        assert_eq!(args.len(), 1);
        assert!(matches!(head.item, CompKind::Lam { .. }));
        let u = solved(generator);
        assert_eq!(u.shown_comp(cty), "Returns String");
    }

    #[test]
    fn imported_binding_app_emits_exec_and_diagnoses_delayed_residuals() {
        let decided = Binders::close(|_| {
            Ty::thunk(CompTy::arrows(
                [Ty::thunk(CompTy::pure(Ty::string()))],
                CompTy::pure(Ty::int()),
            ))
        });
        let mut generator = Generator::seeded(SessionSchemes {
            bindings: vec![("f".into(), Some(decided))],
            ..SessionSchemes::new(Manifest::default())
        });
        let source = bare("f", vec![ValListElem::Single(block(1))].into());
        let (_, node) = generator.comp(&source);
        let CompKind::Exec(exec) = node.item else {
            panic!("imported binding emits a direct exec")
        };
        assert_eq!(exec.head, CommandWord::Name(CommandName::Bare("f".into())));
        assert_eq!(exec.argv.arity(), Some(1));
        assert_eq!(generator.residual_use_count(), 0);
        solved(generator);

        let mut scratch = Unifier::new();
        let res = scratch.fresh_ty();
        scratch.mark_weak(res, &WeakSource::Residual);
        let param = scratch.embed_ty(&Ty::thunk(CompTy::pure(Ty::string())));
        let body = scratch.pure(res);
        let fun = scratch.fun(param, body);
        let thunk = scratch.thunk(fun);
        let thunk_scheme = scratch.monomorphic(thunk);
        let delayed = scratch.snapshot_scheme(thunk_scheme);

        let mut generator = Generator::seeded(SessionSchemes {
            bindings: vec![("f".into(), Some(delayed))],
            ..SessionSchemes::new(Manifest::default())
        });
        generator.comp(&source);
        assert_eq!(generator.residual_use_count(), 1);
        let errors = refused(generator).1;
        assert!(matches!(
            errors[0].kind,
            TypeErrorKind::DelayedResidual { .. }
        ));
    }

    #[test]
    fn overapplied_builtins_refuse_parameter_checks_and_keep_declared_list_help() {
        for (source, list_last) in [("intercalate ', ' a b c", true), ("upper 1 2", false)] {
            let errors = crate::compile::compile_and_typecheck(
                source,
                crate::test_helper::core_schemes(),
                FileId::DUMMY,
                None,
                crate::typecheck::Unit::Script,
                &mut crate::compile::no_modules,
            )
            .expect_err("overapplied builtin");
            let crate::compile::CompileError::Types(errors) = errors else {
                panic!("{source}: {errors:?}")
            };
            assert_eq!(
                errors
                    .iter()
                    .map(|error| error.kind.code())
                    .collect::<Vec<_>>(),
                ["T0050"],
                "{source}: {errors:?}"
            );
            assert_eq!(
                errors[0]
                    .hint()
                    .unwrap()
                    .contains("write the arguments from the 2nd on as one list"),
                list_last,
                "{source}: {errors:?}"
            );
        }
    }

    #[test]
    fn boundary_provenance_preserves_owned_names_and_call_spans() {
        let mut generator = generator();
        let name = String::from("host-decoder");
        let entry = Decl::new(
            Cow::Owned(name.clone()),
            Convention::Value(scheme::from_json),
            "",
            true,
        );
        generator.builtins.push(vec![entry].into());
        let ((), schemes) = generator.generalizing(|this| {
            let (cty, _) = this.comp(&bare(&name, Argv::default()));
            ((), vec![this.u.thunk(cty)])
        });
        let generalized = schemes[0];
        let u = solved(generator);
        let source = u
            .undecided_source_in_scheme(generalized)
            .expect("an undecided boundary result");
        assert_eq!(
            source,
            WeakSource::Boundary {
                name: name.into(),
                span: Some(at(0))
            }
        );
    }

    #[test]
    fn partial_boundary_exec_eta_expands_from_its_declared_spine_and_keeps_a_weak_result() {
        let mut generator = generator();
        let entry = Decl::new(
            Cow::Borrowed("decode-at"),
            Convention::Value(scheme::from_json_at),
            "",
            true,
        );
        generator.builtins.push(vec![entry].into());
        let (node, schemes) = generator.generalizing(|this| {
            let (cty, node) = this.comp(&bare("decode-at", Argv::default()));
            (node, vec![this.u.thunk(cty)])
        });
        let CompKind::Lam { body, .. } = node.item else {
            panic!("partial boundary is eta expanded")
        };
        let CompKind::Exec(exec) = &body.item else {
            panic!("boundary remains a direct builtin exec")
        };
        assert_eq!(exec.argv.len(), 1);
        let Some(site) = exec.site.as_ref() else {
            panic!("boundary result site")
        };
        let result = generator
            .pending_site_ty(site)
            .expect("pending boundary site");
        let stored = schemes[0];
        let first = generator.instantiate_comp("first", stored);
        let second = generator.instantiate_comp("second", stored);
        let int_arrow = generator
            .u
            .embed_comp(&CompTy::arrows([Ty::argv()], CompTy::pure(Ty::int())));
        let bool_arrow = generator
            .u
            .embed_comp(&CompTy::arrows([Ty::argv()], CompTy::pure(Ty::bool())));
        generator.equate_comp(first, int_arrow, Reason::Argument);
        assert!(!generator.equate_comp(second, bool_arrow, Reason::Argument));
        let (store, errors) = refused(generator);
        assert_eq!(errors.len(), 1);
        assert_eq!(store.shown_ty(result), "Integer");
    }

    #[test]
    fn arm_checks_its_slot_before_standing_in() {
        let mut generator = generator();
        // This nullary block is refused at the slot, not also for its return value.
        generator.arm(
            &Val::thunk(Arc::new(home(1))),
            Arm::Named("tool"),
            Some(at(0)),
        );
        let (_, errors) = refused(generator);
        assert_eq!(errors.len(), 1);
        assert!(matches!(
            errors[0].reason,
            Some(Reason::HandlerParams(crate::typecheck::Standing::Command(
                _
            )))
        ));
    }

    #[test]
    fn a_base_frame_is_typed_as_a_handler_for_its_name() {
        let manifest = crate::HostSurface::default().manifest();
        for entry in manifest.base_frames() {
            let expected = Arm::Named(&entry.name).ty();
            assert_eq!(*entry.scheme(), Binders::close(|_| Ty::thunk(expected)));
            let mut generator = generator();
            generator.builtins = manifest.clone();
            let source = bare(&entry.name, Argv::default());
            let (result, _) = generator.comp(&source);
            assert_eq!(solved(generator).shown_comp(result), "Command");
        }
    }

    #[test]
    fn catch_all_slot_takes_name_then_argv_and_stands_for_a_command() {
        let mut generator = generator();
        let block = Val::thunk(Arc::new(Spanned::new(
            at(1),
            CompKind::Lam {
                param: "name".into(),
                body: Arc::new(Spanned::new(
                    at(2),
                    CompKind::Lam {
                        param: "args".into(),
                        body: Arc::new(bare("tool", Argv::default())),
                    },
                )),
            },
        )));
        generator.arm(&block, Arm::CatchAll, Some(at(0)));
        solved(generator);
    }

    #[test]
    fn handled_external_keeps_its_gate_and_hint_after_scope_exit() {
        let mut generator = generator();
        generator.scope(|this| {
            this.env.bind_handler("tool".into());
            this.statement(&bare("tool", vec![ValListElem::Single(block(1))].into()));
        });
        assert!(!generator.env.is_handled("tool"));
        let Err(errors) = generator.finish() else {
            panic!("external gate refusal");
        };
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

    #[test]
    fn forced_and_path_heads_never_report_a_handler() {
        let heads = [
            CommandWord::External(CommandName::Bare("tool".into())),
            CommandWord::Name(CommandName::Path("./tool".into())),
            CommandWord::Name(CommandName::TildePath(TildePath {
                suffix: Some("/tool".into()),
            })),
        ];
        for head in heads {
            let mut generator = generator();
            for name in ["tool", "./tool", "~/tool"] {
                generator.env.bind_handler(name.into());
            }
            let source = Spanned::new(
                at(0),
                exec_node(
                    &head,
                    vec![ValListElem::Single(block(1))].into(),
                    Redirects::default(),
                    None,
                ),
            );
            generator.statement(&source);
            let Err(errors) = generator.finish() else {
                panic!("external gate refusal");
            };
            assert_eq!(errors.len(), 1);
            assert!(matches!(
                errors[0].kind,
                TypeErrorKind::ExecArgNotText { handled: false, .. }
            ));
            assert!(!errors[0].hint().unwrap().contains("has a handler here"));
        }
    }

    #[test]
    fn lexical_functions_shadow_value_builtins_and_base_frames() {
        for name in ["upper", "echo"] {
            let source =
                format!("let {name} = {{ |x| return 41 }}; let n = {name} 'x'; return $[$n + 1]");
            crate::compile::compile_and_typecheck(
                &source,
                crate::test_helper::core_schemes(),
                FileId::DUMMY,
                None,
                crate::typecheck::Unit::Script,
                &mut crate::compile::no_modules,
            )
            .unwrap_or_else(|errors| panic!("{source}: {errors:?}"));
        }
    }

    #[test]
    fn installing_handlers_does_not_change_command_result_types() {
        for name in ["echo", "tool"] {
            for prefix in [
                String::new(),
                format!("within [handlers: [:, {name}: {{ |args| echo ...$args }}]] "),
            ] {
                let source = format!("{prefix}{{ let n = {name} 'x'; return $[$n + 1] }}");
                let errors = crate::compile::compile_and_typecheck(
                    &source,
                    crate::test_helper::core_schemes(),
                    FileId::DUMMY,
                    None,
                    crate::typecheck::Unit::Script,
                    &mut crate::compile::no_modules,
                )
                .expect_err("command output remains text, not an integer");
                let crate::compile::CompileError::Types(errors) = errors else {
                    panic!("{source}: {errors:?}")
                };
                assert!(
                    errors.iter().any(|error| error.kind.code() == "T0074"),
                    "{source}: {errors:?}"
                );
            }
        }
    }

    #[test]
    fn a_session_head_must_be_a_thunk() {
        let bound = |ty: Option<Ty>| {
            let scheme = ty.map(|ty| Binders::close(|_| ty));
            vec![("date".to_string(), scheme)]
        };
        assert_eq!(
            super::super::tests::error_codes_seeded("date +%s", bound(Some(Ty::int()))),
            ["T0072"]
        );
        assert_eq!(
            super::super::tests::error_codes_seeded("date +%s", bound(None)),
            Vec::<&str>::new()
        );
    }
}
