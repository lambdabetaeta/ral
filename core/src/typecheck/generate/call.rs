//! Calls, argv boundaries and handler arms.

use super::{ArgvBoundary, Generator, eta, exec_node, lambda_comp};
use crate::ir::{
    Argv, CommandName, CommandWord, Comp, CompKind, Exec, Redirects, ThunkNode, Val, ValListElem,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::ty::{Closed, Head};
use crate::typecheck::builtins::{Arm, BuiltinDiagnostic, Decl, Manifest};
use crate::typecheck::error::{Reason, SpreadHead, TypeErrorKind};
use crate::typecheck::unify::{CompHead, CompId, SchemeId, TyId, WeakSource};
use std::sync::Arc;

type BuiltinCall = (CompId, Vec<Spanned<Val>>, Option<(TyId, usize)>);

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

/// Nodes generated in argument order, put back in source order.
fn in_source_order<T>(mut generated: Vec<(usize, T)>) -> Vec<T> {
    generated.sort_by_key(|&(i, _)| i);
    generated.into_iter().map(|(_, node)| node).collect()
}

enum HeadClass<'m> {
    Binding(SchemeId, Option<Closed>),
    Value(&'m Decl),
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
        let (cty, args) = self.apply_args(head_ty, Self::forced_variable(head), args.iter());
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
        let recursive_call = callee.is_some_and(|name| self.env.is_recursive_binding(name));
        let args: Vec<_> = args
            .into_iter()
            .map(|arg| (arg, self.u.fresh_ty()))
            .collect();
        for &(arg, param_ty) in &args {
            head = self.with_span(arg.span, |this| {
                let res = this.u.fresh_comp();
                let arrow = this.u.fun(param_ty, res);
                this.equate_comp(head, arrow, Reason::Call { recursive_call });
                res
            });
        }
        let why = if recursive_call {
            Reason::Call {
                recursive_call: true,
            }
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
                        this.demand_block(arg.span, body, wanted, why.clone())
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
        why: Reason,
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
        let imported = self.u.import_closed(entry.scheme());
        let declared = self.u.instantiate(imported);
        let body = self.u.fresh_comp();
        let thunk = self.u.thunk(body);
        self.u
            .unify_ty(declared, thunk)
            .expect("builtin declarations have thunk types");
        let mut tail = body;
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
        let boundary = self.note_boundary_call(entry, tail, arity - args.len());
        let rest = params.split_off(args.len());
        let typed: Vec<_> = args.iter().copied().zip(params).collect();
        let nodes = self.check_arguments(&typed, &Reason::Argument);
        let cty = self.u.arrows(rest, tail);
        (cty, nodes, boundary)
    }

    pub(in crate::typecheck) fn note_boundary_call(
        &mut self,
        entry: &Decl,
        declared_tail: CompId,
        missing: usize,
    ) -> Option<(TyId, usize)> {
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
        Some((ty, missing))
    }

    pub(in crate::typecheck) fn instantiate_comp(
        &mut self,
        name: &str,
        scheme: SchemeId,
    ) -> CompId {
        let ty = self.u.instantiate(scheme);
        self.forced(
            &Val::Variable(name.into()),
            ty,
            Reason::Head {
                name: Some(name.into()),
            },
        )
    }

    pub(in crate::typecheck) fn exec(&mut self, comp: &Comp, exec: &Exec) -> (CompId, CompKind) {
        let redirects = exec.redirects.map(|operand| self.val(operand, None).1);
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
        // Rows are borrowed, not cloned: a cloned row's scheme cache dies with it.
        let builtins = self.env.builtins.clone();
        match self.head_class(&builtins, name) {
            HeadClass::Binding(scheme, residual) => {
                let ty = self.u.instantiate(scheme);
                self.note_residual_use(name, residual.as_ref(), ty);
                let head_ty = self.forced(
                    &Val::Variable(name.into()),
                    ty,
                    Reason::Head {
                        name: Some(name.into()),
                    },
                );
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
                let (cty, args, boundary) = self.builtin_call(entry, name, &exec.argv);
                let (site, missing) = match boundary {
                    Some((ty, missing)) => (Some(self.pending_site(ty)), missing),
                    None => (None, 0),
                };
                let mut argv: Argv = args.into_iter().map(ValListElem::Single).collect();
                if missing > 0 {
                    let (params, extra) = eta(&mut self.synth_counter, missing);
                    argv.extend(extra.into_iter().map(ValListElem::Single));
                    let call = exec_node(&exec.head, argv, redirects, site);
                    (cty, lambda_comp(comp.span, params, call).item)
                } else {
                    (cty, exec_node(&exec.head, argv, redirects, site))
                }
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

    fn head_class<'m>(&self, builtins: &'m Manifest, name: &str) -> HeadClass<'m> {
        if let Some((scheme, residual)) = self.env.lookup_binding(name) {
            HeadClass::Binding(*scheme, residual.clone())
        } else if let Some(entry) = builtins.value(name) {
            HeadClass::Value(entry)
        } else if builtins.base_frame(name).is_some() {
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

    /// Like `check`, retaining the shape equation's verdict to avoid a second refusal.
    fn check_arm_body(&mut self, comp: &Comp, wanted: CompId, why: Reason) -> (bool, Comp) {
        self.with_span(comp.span, |this| {
            let (met, item) = if let CompKind::Lam { param, body } = &comp.item {
                let ty = this.u.fresh_ty();
                let result = this.u.fresh_comp();
                let shape = this.u.fun(ty, result);
                let met = this.equate_comp(wanted, shape, why.clone());
                let (body_met, body) = this.scope(|this| {
                    this.bind_mono(param.to_string(), ty);
                    this.check_arm_body(body, result, why)
                });
                (
                    met && body_met,
                    CompKind::Lam {
                        param: param.clone(),
                        body: Arc::new(body),
                    },
                )
            } else {
                let (found, node) = this.comp(comp);
                let met = this.equate_comp(wanted, found, why);
                (met, node.item)
            };
            (met, Spanned::with_span(comp.span, item))
        })
    }

    pub(in crate::typecheck) fn arm(
        &mut self,
        block: &Val,
        arm: Arm<'_>,
        at: Option<Span>,
    ) -> (CompId, Val) {
        self.with_span(at, |this| {
            let value = this.u.fresh_ty();
            let producer = this.produces(value);
            let wanted = arm.shape_in(&mut this.u, producer);
            let why = Reason::HandlerParams(arm.standing());
            let (found, node) = match block {
                Val::Thunk(body) => {
                    let (met, node) =
                        this.scope(|this| this.check_arm_body(body.shape(), wanted, why.clone()));
                    let found = if met {
                        this.u.thunk(wanted)
                    } else {
                        this.u.fresh_ty()
                    };
                    (found, Val::thunk(Arc::new(node)))
                }
                held => this.val(held, at),
            };
            (this.stands_in(found, arm), node)
        })
    }

    pub(in crate::typecheck) fn install_arm(
        &mut self,
        block: &Val,
        name: &str,
        at: Option<Span>,
    ) -> Val {
        self.with_span(at, |this| {
            this.region(|this| this.arm(block, Arm::Named(name), at).1)
        })
    }

    pub(in crate::typecheck) fn stands_in(&mut self, found: TyId, arm: Arm<'_>) -> CompId {
        let payload = self.u.fresh_ty();
        let grade = self.u.fresh_grade();
        let producer = self.u.ret(grade, payload);
        let wanted = arm.shape_in(&mut self.u, producer);
        let got = self.u.fresh_comp();
        let got_thunk = self.u.thunk(got);
        let met = self.equate(found, got_thunk, Reason::HandlerArm)
            && self.equate_comp(wanted, got, Reason::HandlerParams(arm.standing()));
        if met {
            let cmd = self.u.command();
            self.equate_comp(cmd, producer, Reason::StandsIn(arm.standing()));
        }
        arm.ty_in(&mut self.u)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::TildePath;
    use crate::source::FileId;
    use crate::ty::{Binders, CompTy, CompTyNode, Grade, Ty};
    use crate::typecheck::SessionSchemes;
    use crate::typecheck::builtins::{Convention, scheme};
    use crate::typecheck::generate::tests::{assert_solved_comp, generator, refused, solved};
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
        assert_eq!(u.quote_comp(result), CompTy::pure(Ty::int()));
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
        assert!(
            matches!(u.quote_comp(cty).node(), CompTyNode::Return(_, ty) if *ty == Ty::string())
        );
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
        assert_eq!(generator.residual_uses, []);
        solved(generator);

        let mut scratch = Unifier::new();
        let res = scratch.fresh_ty();
        scratch.mark_weak(res, &WeakSource::Residual);
        let param = scratch.embed_ty(&Ty::thunk(CompTy::pure(Ty::string())));
        let body = scratch.pure(res);
        let fun = scratch.fun(param, body);
        let thunk = scratch.thunk(fun);
        let thunk_scheme = scratch.monomorphic(thunk);
        let delayed = scratch.snapshot_closed(thunk_scheme);

        let mut generator = Generator::seeded(SessionSchemes {
            bindings: vec![("f".into(), Some(delayed))],
            ..SessionSchemes::new(Manifest::default())
        });
        generator.comp(&source);
        assert_eq!(generator.residual_uses.len(), 1);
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
        generator.env.builtins.push(vec![entry].into());
        let (cty, _) = generator.region(|this| this.comp(&bare(&name, Argv::default())));
        let thunk = generator.u.thunk(cty);
        let generalized = generator.u.generalize(thunk);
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
        generator.env.builtins.push(vec![entry].into());
        let (cty, node) = generator.region(|this| this.comp(&bare("decode-at", Argv::default())));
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
        let thunk = generator.u.thunk(cty);
        let stored = generator.u.generalize(thunk);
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
        assert_eq!(store.quote_ty(result), Ty::int());
    }

    #[test]
    fn arm_checks_its_slot_before_standing_in_and_installs_at_the_head_after_refusal() {
        let mut generator = generator();
        // This nullary block is refused at the slot, not also for its return value.
        let (installed, _) = generator.arm(
            &Val::thunk(Arc::new(home(1))),
            Arm::Named("tool"),
            Some(at(0)),
        );
        let (store, errors) = refused(generator);
        assert_eq!(errors.len(), 1);
        assert!(matches!(
            errors[0].reason,
            Some(Reason::HandlerParams(crate::typecheck::Standing::Command(
                _
            )))
        ));
        assert_solved_comp(
            &store,
            installed,
            &CompTy::arrows([Ty::argv()], CompTy::command()),
        );
    }

    #[test]
    fn a_base_frame_is_typed_as_a_handler_for_its_name() {
        let manifest = crate::HostSurface::default().manifest();
        for entry in manifest.base_frames() {
            let expected = Arm::Named(&entry.name).ty();
            assert_eq!(*entry.scheme(), Binders::close(|_| Ty::thunk(expected)));
            let mut generator = generator();
            generator.env.builtins = manifest.clone();
            let source = bare(&entry.name, Argv::default());
            let (result, _) = generator.comp(&source);
            assert_eq!(solved(generator).quote_comp(result), CompTy::command());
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
        let (installed, _) = generator.arm(&block, Arm::CatchAll, Some(at(0)));
        assert_solved_comp(
            &solved(generator),
            installed,
            &CompTy::arrows(
                [Ty::string(), Ty::argv()],
                CompTy::ret(Grade::Output, Ty::unit()),
            ),
        );
    }

    #[test]
    fn handled_external_keeps_its_gate_and_hint_after_scope_exit() {
        let mut generator = generator();
        generator.scope(|this| {
            this.env.bind_handler("tool".into());
            this.statement(&bare("tool", vec![ValListElem::Single(block(1))].into()));
        });
        assert!(!generator.env.is_handled("tool"));
        let errors = generator.finish().expect_err("external gate refusal");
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
            let errors = generator.finish().expect_err("external gate refusal");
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
