//! Joins, cases, pipelines, redirects and capture.

use super::{BindMode, Expected, Generator, called_head, coerced};
use crate::fact::{ErrorRecord, ExitCase};
use crate::ir::{CaseArm, Comp, CompKind, Val};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::{Redirects, StdinSource};
use crate::ty::{Head, Kind, Label, Typed as _};
use crate::typecheck::builtins::BuiltinDiagnostic;
use crate::typecheck::error::{Reason, StdinFeed, TypeErrorKind};
use crate::typecheck::unify::{CompHead, CompId, GradeId, TyId};
use std::sync::Arc;

impl Generator {
    /// Target computation and per-arm blame for a join: if the context fixed
    /// the target's value head, every arm answers to the context; otherwise
    /// the first shapes the target and later arms answer to their peers.
    fn join_target<'r>(
        &mut self,
        expected: Expected<'r>,
        join: &'r Reason,
    ) -> (CompId, &'r Reason, &'r Reason) {
        let (target, first) = expected.unwrap_or_else(|| (self.u.fresh_comp(), join));
        let fixed = matches!(
            self.u.inspect_comp(target),
            CompHead::Return(_, value) if self.u.inspect_ty_head(value).is_some()
        );
        let later = if fixed { first } else { join };
        (target, first, later)
    }

    /// `arm` as a block of `params` whose tail meets `target` under `body_why`.
    pub(super) fn check_arm(
        &mut self,
        arm: &Spanned<&Val>,
        params: &[TyId],
        target: CompId,
        thunk_why: &Reason,
        params_why: Option<&Reason>,
        body_why: &Reason,
    ) -> Val {
        match arm.item {
            Val::Thunk(block) => self.with_span(arm.span, |this| {
                let node = this.scope(|this| {
                    this.check_block(block.shape(), params, params_why, target, body_why)
                });
                Val::thunk(Arc::new(node))
            }),
            _ => self.check_held(arm, params, target, thunk_why, params_why, body_why),
        }
    }

    /// A held thunk's parameters meet `params`; its tail meets `target`.
    fn check_held(
        &mut self,
        arm: &Spanned<&Val>,
        params: &[TyId],
        target: CompId,
        thunk_why: &Reason,
        params_why: Option<&Reason>,
        body_why: &Reason,
    ) -> Val {
        self.with_span(arm.span, |this| {
            let (ty, node) = this.val(arm.item, arm.span);
            if this.u.inspect_ty_head(ty).is_some_and(|h| h != Head::Thunk) {
                let tail = this.u.fresh_comp();
                let shape = this.u.arrows(params.iter().copied(), tail);
                let thunk = this.u.thunk(shape);
                this.equate(ty, thunk, thunk_why);
            } else {
                let got = this.u.fresh_comp();
                let got_thunk = this.u.thunk(got);
                this.equate(ty, got_thunk, thunk_why);
                let tail = if params_why.is_some()
                    && matches!(this.u.inspect_comp(target), CompHead::Return(..))
                {
                    let payload = this.u.fresh_ty();
                    this.produces(payload)
                } else {
                    this.u.fresh_comp()
                };
                let shape = this.u.arrows(params.iter().copied(), tail);
                if this.equate_comp(shape, got, params_why.unwrap_or(body_why)) {
                    this.equate_comp_as(target, tail, body_why);
                }
            }
            node
        })
    }

    /// `block` against `params → tail`: its written parameters bound to
    /// `params`, its tail checked under `why`, and a parameter arity mismatch
    /// refused under `shape`.
    fn check_block(
        &mut self,
        block: &Comp,
        params: &[TyId],
        shape: Option<&Reason>,
        tail: CompId,
        why: &Reason,
    ) -> Comp {
        match (params.split_first(), &block.item, shape) {
            (None, CompKind::Lam { .. }, Some(shape))
                if matches!(self.u.inspect_comp(tail), CompHead::Return(..)) =>
            {
                self.check(block, tail, shape)
            }
            (None, _, _) => self.check(block, tail, why),
            (Some((&param_ty, rest)), CompKind::Lam { param, body }, _) => {
                let ((), item) = self.lam(param, param_ty, |this| {
                    ((), this.check_block(body, rest, shape, tail, why))
                });
                Spanned::with_span(block.span, item)
            }
            (Some(_), _, _) => {
                let expected = self.u.arrows(params.iter().copied(), tail);
                self.check(block, expected, shape.unwrap_or(why))
            }
        }
    }

    pub(in crate::typecheck) fn if_(
        &mut self,
        cond: &Spanned<Val>,
        then: &Comp,
        else_: &Comp,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let cond_node = self.with_span(cond.span, |this| {
            let (cond_ty, cond_node) = this.val(&cond.item, cond.span);
            let bool_ = this.u.bool();
            this.equate(cond_ty, bool_, &Reason::IfCond);
            cond_node
        });
        let (target, first, later) = self.join_target(expected, &Reason::IfBranches);
        let surface = cond.span.is_some();
        let then = Arc::new(self.check_if_arm(then, target, first, surface));
        let else_ = Arc::new(self.check_if_arm(else_, target, later, surface));
        (
            target,
            CompKind::If {
                cond: Spanned::with_span(cond.span, cond_node),
                then,
                else_,
            },
        )
    }

    fn check_if_arm(&mut self, arm: &Comp, target: CompId, why: &Reason, surface: bool) -> Comp {
        self.scope(|this| match &arm.item {
            CompKind::Force(Val::Thunk(node)) if surface => {
                this.with_span(arm.span, |this| this.check(node.shape(), target, why))
            }
            CompKind::Force(held) if surface => this.with_span(arm.span, |this| {
                let (ty, node) = this.val(held, arm.span);
                let got = this.forced(held, ty, &Reason::IfBranches);
                this.meet(arm, got, Some((target, why)));
                Spanned::with_span(arm.span, CompKind::Force(node))
            }),
            _ => this.check(arm, target, why),
        })
    }

    pub(in crate::typecheck) fn case(
        &mut self,
        scrutinee: &Spanned<Val>,
        arms: &[CaseArm],
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let (scrut_ty, scrut_node) = self.with_span(scrutinee.span, |this| {
            this.val(&scrutinee.item, scrutinee.span)
        });
        let row = self.u.fresh_row();
        self.with_span(scrutinee.span, |this| {
            let variant = this.u.variant(row);
            this.equate(scrut_ty, variant, &Reason::CaseScrutinee);
        });
        let payloads: Vec<_> = arms.iter().map(|_| self.u.fresh_ty()).collect();
        let labels: Vec<_> = arms
            .iter()
            .map(|arm| Label::Case(arm.tag.item.clone()))
            .collect();
        let closed = labels
            .iter()
            .zip(&payloads)
            .rev()
            .fold(self.u.empty_row(), |rest, (label, &payload)| {
                self.u.extend_row(label.clone(), payload, rest)
            });
        // Coverage also pushes each payload into its arm before generation.
        self.equate_row(row, closed, |u| {
            let (produced, open) = u.row_labels(row);
            Reason::CaseCoverage {
                produced,
                open,
                arms: labels,
            }
        });
        let (target, first, later) = self.join_target(expected, &Reason::CaseArms);
        let checked_arms = arms
            .iter()
            .zip(payloads)
            .enumerate()
            .map(|(i, (arm, payload))| {
                let why = if i == 0 { first } else { later };
                let body = Arc::new(self.check_case_arm(&arm.body, payload, target, why));
                CaseArm {
                    tag: arm.tag.clone(),
                    body,
                }
            })
            .collect();
        (
            target,
            CompKind::Case {
                scrutinee: Spanned::with_span(scrutinee.span, scrut_node),
                arms: checked_arms,
            },
        )
    }

    fn check_case_arm(&mut self, arm: &Comp, payload: TyId, target: CompId, why: &Reason) -> Comp {
        self.scope(|this| match &arm.item {
            CompKind::Force(Val::Thunk(node)) => this.with_span(arm.span, |this| {
                this.check_block(
                    node.shape(),
                    &[payload],
                    Some(&Reason::CaseArms),
                    target,
                    why,
                )
            }),
            CompKind::Force(held) => {
                let why_shape = &Reason::CaseArmHandler;
                let node = this.check_held(
                    &Spanned::with_span(arm.span, held),
                    &[payload],
                    target,
                    why_shape,
                    Some(why_shape),
                    why,
                );
                Spanned::with_span(arm.span, CompKind::Force(node))
            }
            _ => this.with_span(arm.span, |this| {
                this.check_block(arm, &[payload], Some(&Reason::CaseArms), target, why)
            }),
        })
    }

    pub(in crate::typecheck) fn try_(
        &mut self,
        body: &Val,
        handler: &Val,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let err_ty = self.u.embed_ty(&ErrorRecord::ty());
        let (target, first, later) = self.join_target(expected, &Reason::TryArms);
        let body = self.check_arm(
            &Spanned::synthetic(body),
            &[],
            target,
            &Reason::ScopeBody,
            None,
            first,
        );
        let handler = self.check_arm(
            &Spanned::synthetic(handler),
            &[err_ty],
            target,
            &Reason::TryHandler,
            Some(&Reason::TryHandler),
            later,
        );
        (target, CompKind::Try { body, handler })
    }

    pub(in crate::typecheck) fn guard(
        &mut self,
        span: Option<Span>,
        acquire: &Val,
        body: &Val,
        release: &Val,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let (acquired, _, acquire) = self.scope_body(acquire, None);
        let (resource, mode) = self.bind_rhs(acquired, None);
        let acquire = match mode {
            BindMode::Run => acquire,
            mode => {
                let forced = Spanned::with_span(span, CompKind::Force(acquire));
                Val::thunk(Arc::new(coerced(forced, mode, &mut self.synth_counter)))
            }
        };
        let (target, _, body) = self.body_block(
            body,
            expected,
            &[resource],
            &Reason::GuardBody,
            &Reason::GuardBody,
        );
        let exit_case = self.u.embed_ty(&ExitCase::<ErrorRecord>::ty());
        let (_, _, release) = self.body_block(
            release,
            None,
            &[resource, exit_case],
            &Reason::GuardRelease,
            &Reason::GuardRelease,
        );
        (
            target,
            CompKind::Guard {
                acquire,
                body,
                release,
            },
        )
    }

    pub(in crate::typecheck) fn pipeline(&mut self, stages: &[Arc<Comp>]) -> (CompId, CompKind) {
        debug_assert!(stages.len() >= 2, "Pipeline carries ≥2 stages");
        let mut last = None;
        let mut nodes = Vec::with_capacity(stages.len());
        for (position, stage) in stages.iter().enumerate() {
            if position > 0
                && let Some(feed) = stage_root_stdin_feed(stage)
            {
                self.with_span(stage.span, |this| {
                    this.diagnose(TypeErrorKind::DeadPipeEdge { feed });
                });
            }
            let grade = self.u.fresh_grade();
            let ty = self.u.fresh_ty();
            let producer = self.u.ret(grade, ty);
            let why = Reason::PipelineStageShape { builtin: None };
            let node = self.check(stage, producer, &why);
            // A refused tail leaves `producer` as it was, so this adds no second refusal.
            if let Some(next) = stages.get(position + 1) {
                self.with_span(stage.span, |this| {
                    this.stage_writes(stage, next, grade, producer);
                });
            }
            last = Some(producer);
            nodes.push(Arc::new(node));
        }
        (
            last.expect("≥2 stages by invariant above"),
            CompKind::Pipeline { stages: nodes },
        )
    }

    fn stage_writes(&mut self, stage: &Comp, next: &Comp, grade: GradeId, producer: CompId) {
        if let Some(name) = self.stage_decoder(stage) {
            return self.diagnose(TypeErrorKind::DecoderMidPipeline {
                name,
                next: called_head(next),
            });
        }
        let unit = self.u.unit();
        let expected = self.u.ret(grade, unit);
        self.equate_comp_with(producer, expected, || Reason::PipelineStageWrites {
            stage: called_head(stage),
            next: called_head(next),
        });
    }

    fn stage_decoder(&self, stage: &Comp) -> Option<String> {
        self.direct_builtin(Self::discard_tail(stage))
            .and_then(|(_, entry)| {
                (entry.diagnostic == BuiltinDiagnostic::Decoder).then(|| entry.name.to_string())
            })
    }

    pub(super) fn redirected(&mut self, cty: CompId, stdout: bool) -> CompId {
        let (grade, ty) = self.force_return_shape(cty, &Reason::RedirectShape);
        if stdout {
            self.produces(ty)
        } else {
            self.u.ret(grade, ty)
        }
    }

    /// Operands are rendered as text when the redirect opens, as an
    /// interpolation is.
    pub(super) fn redirect_operands(&mut self, redirects: &Redirects<Val>) -> Redirects<Val> {
        redirects.map(|operand| {
            let (ty, node) = self.val(operand, None);
            let scalar = self.u.fresh_kinded(Kind::Scalar);
            self.equate(ty, scalar, &Reason::RedirectOperand);
            node
        })
    }

    pub(in crate::typecheck) fn redirect(
        &mut self,
        body: &Comp,
        redirects: &Redirects<Val>,
    ) -> (CompId, CompKind) {
        let redirects = self.redirect_operands(redirects);
        let (cty, body) = self.comp(body);
        (
            self.redirected(cty, redirects.stdout.is_some()),
            CompKind::Redirect {
                body: Arc::new(body),
                redirects,
            },
        )
    }

    pub(in crate::typecheck) fn capture(&mut self, body: &Comp) -> (CompId, CompKind) {
        let (cty, body) = self.comp(body);
        let cmd = self.u.command();
        self.equate_comp(cty, cmd, &Reason::Capture);
        let bytes = self.u.bytes();
        (self.produces(bytes), CompKind::Capture(Arc::new(body)))
    }
}

fn stage_root_stdin_feed(stage: &Comp) -> Option<StdinFeed> {
    let redirects = match &Generator::discard_tail(stage).item {
        CompKind::Exec(exec) => &exec.redirects,
        CompKind::Redirect { redirects, .. } => redirects,
        _ => return None,
    };
    match redirects.stdin {
        Some(StdinSource::File(_)) => Some(StdinFeed::File),
        Some(StdinSource::Here(_)) => Some(StdinFeed::HereString),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{CommandName, CommandWord, Key, Prim};
    use crate::source::FileId;
    use crate::syntax::{Pattern, WriteMode};
    use crate::typecheck::builtins::{Convention, Decl, scheme};
    use crate::typecheck::generate::exec_node;
    use crate::typecheck::generate::tests::{generator, refused, solved};
    use crate::typecheck::unify::Unifier;
    use std::borrow::Cow;

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    fn node(start: u32, item: CompKind) -> Comp {
        Spanned::new(at(start), item)
    }

    fn block(body: Comp) -> Spanned<Val> {
        Spanned::with_span(body.span, Val::thunk(Arc::new(body)))
    }

    fn returning(start: u32, value: Val) -> Comp {
        node(start, CompKind::Return(value))
    }

    fn command(start: u32) -> Comp {
        node(
            start,
            exec_node(
                &CommandWord::External(CommandName::Bare("emit".into())),
                Box::default(),
                Redirects::default(),
                None,
            ),
        )
    }

    fn producer(u: &Unifier, cty: CompId) -> String {
        u.shown_comp(cty)
    }

    fn case_arm(tag: &str, body: Comp) -> CaseArm {
        CaseArm {
            tag: Spanned::synthetic(tag.into()),
            body: Arc::new(node(
                2,
                CompKind::Lam {
                    param: "payload".into(),
                    body: Arc::new(body),
                },
            )),
        }
    }

    /// Assert a single error and return its span and reason.
    fn blame(generator: Generator) -> (Option<Span>, Option<Reason>) {
        let mut errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        let error = errors.remove(0);
        (error.pos, error.reason)
    }

    #[test]
    fn a_statement_join_blames_its_later_arm_against_its_peers() {
        let mut generator = generator();
        generator.statement(&node(
            1,
            CompKind::If {
                cond: Spanned::new(at(1), Val::Bool(true)),
                then: Arc::new(returning(2, Val::Int(1))),
                else_: Arc::new(returning(3, Val::String("s".into()))),
            },
        ));
        let (pos, why) = blame(generator);
        assert_eq!(pos, Some(at(3)));
        assert!(matches!(why, Some(Reason::IfBranches)), "{why:?}");
    }

    #[test]
    fn a_join_whose_context_fixed_the_head_answers_to_the_context() {
        let mut generator = generator();
        let scrutinee = Spanned::new(
            at(4),
            Val::Variant {
                label: "a".into(),
                payload: Box::new(Val::Unit),
            },
        );
        let case = node(
            3,
            CompKind::Case {
                scrutinee,
                arms: vec![
                    case_arm("a", returning(5, Val::Int(2))),
                    case_arm("b", returning(6, Val::String("s".into()))),
                ],
            },
        );
        let cond = Spanned::new(at(1), Val::Bool(true));
        generator.if_(&cond, &returning(2, Val::Int(1)), &case, None);
        let (pos, why) = blame(generator);
        assert_eq!(pos, Some(at(6)));
        assert!(matches!(why, Some(Reason::IfBranches)), "{why:?}");
    }

    #[test]
    fn if_join_propagates_output_grade_to_bind_rhs() {
        let mut generator = generator();
        let unknown = generator.u.fresh_comp();
        let thunk = generator.u.thunk(unknown);
        generator.bind_mono("f".into(), thunk);
        let cond = Spanned::new(at(1), Val::Bool(true));
        let then = node(2, CompKind::Force(Val::Variable("f".into())));
        let else_ = command(3);
        let (cty, item) = generator.if_(&cond, &then, &else_, None);
        let (bound, mode) = generator.bind_rhs(cty, None);
        assert!(matches!(item, CompKind::If { .. }));
        let u = solved(generator);
        assert_eq!(producer(&u, cty), "Command");
        assert_eq!(u.shown_ty(bound), "String");
        assert_eq!(mode, BindMode::Capture);
    }

    #[test]
    fn if_force_arms_distinguish_literals_names_and_short_circuits() {
        let mut generator = generator();
        let cond = Spanned::new(at(1), Val::Bool(true));
        generator.if_(
            &cond,
            &node(2, CompKind::Force(Val::Int(3))),
            &returning(3, Val::Int(4)),
            None,
        );
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind.code(), "T0010");
        assert!(matches!(errors[0].reason, Some(Reason::IfBranches)));

        let mut generator = self::generator();
        let int = generator.u.int();
        generator.bind_mono("n".into(), int);
        generator.if_(
            &cond,
            &node(2, CompKind::Force(Val::Variable("n".into()))),
            &returning(3, Val::Int(4)),
            None,
        );
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind.code(), "T0072");

        let mut generator = self::generator();
        generator.if_(
            &Spanned::synthetic(Val::Bool(true)),
            &node(2, CompKind::Force(Val::Int(3))),
            &returning(3, Val::Bool(false)),
            None,
        );
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(matches!(errors[0].reason, Some(Reason::ForceOperand)));
    }

    #[test]
    fn case_forced_non_function_arms_blame_case_arm_handler() {
        for held in [Val::Int(7), Val::Variable("n".into())] {
            let mut generator = generator();
            let int = generator.u.int();
            generator.bind_mono("n".into(), int);
            let scrutinee = Spanned::new(
                at(1),
                Val::Variant {
                    label: "a".into(),
                    payload: Box::new(Val::Unit),
                },
            );
            let arm = CaseArm {
                tag: Spanned::synthetic("a".into()),
                body: Arc::new(node(2, CompKind::Force(held))),
            };
            generator.case(&scrutinee, &[arm], None);
            let errors = refused(generator).1;
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert_eq!(errors[0].kind.code(), "T0010");
            assert!(matches!(errors[0].reason, Some(Reason::CaseArmHandler)));
        }
    }

    #[test]
    fn case_coverage_pushes_payload_knowledge_before_checking_arms() {
        let mut generator = generator();
        let scrutinee = Spanned::new(
            at(1),
            Val::Variant {
                label: "text".into(),
                payload: Box::new(Val::String("not a block".into())),
            },
        );
        generator.case(
            &scrutinee,
            &[case_arm(
                "text",
                node(3, CompKind::Force(Val::Variable("payload".into()))),
            )],
            None,
        );
        assert!(generator.env.lookup_scheme("payload").is_none());
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind.code(), "T0072");
        assert_eq!(errors[0].pos, Some(at(3)));
    }

    #[test]
    fn case_coverage_retains_closed_and_open_row_verdicts() {
        for (tags, open, covered, missing, extra) in [
            (vec!["a", "b"], false, vec!["a", "b"], vec![], vec![]),
            (vec!["a", "b"], false, vec!["a"], vec!["b"], vec![]),
            (vec!["a"], false, vec!["a", "b"], vec![], vec!["b"]),
            (vec!["a"], false, vec!["b", "c"], vec!["a"], vec!["b", "c"]),
            (vec!["a"], true, vec!["a", "b"], vec![], vec![]),
            (vec!["a", "b"], true, vec!["a", "c"], vec!["b"], vec![]),
        ] {
            let mut generator = generator();
            let rest = if open {
                generator.u.fresh_row()
            } else {
                generator.u.empty_row()
            };
            let row = tags.into_iter().rev().fold(rest, |rest, tag| {
                let unit = generator.u.unit();
                generator.u.extend_row(Label::Case(tag.into()), unit, rest)
            });
            let variant = generator.u.variant(row);
            generator.bind_mono("v".into(), variant);
            let arms = covered
                .into_iter()
                .map(|tag| case_arm(tag, returning(3, Val::Unit)))
                .collect::<Vec<_>>();
            generator.case(&Spanned::new(at(1), Val::Variable("v".into())), &arms, None);
            if missing.is_empty() && extra.is_empty() {
                solved(generator);
            } else {
                let errors = refused(generator).1;
                assert_eq!(errors.len(), 1, "{errors:?}");
                let TypeErrorKind::CaseNotExhaustive {
                    missing: got_missing,
                    extra: got_extra,
                } = &errors[0].kind
                else {
                    panic!("expected coverage diagnostic: {errors:?}")
                };
                let labels = |tags: Vec<&str>| {
                    tags.into_iter()
                        .map(|tag| Label::Case(tag.into()).to_string())
                        .collect::<Vec<_>>()
                };
                assert_eq!(got_missing, &labels(missing));
                assert_eq!(got_extra, &labels(extra));
                assert!(matches!(
                    errors[0].reason,
                    Some(Reason::CaseCoverage { .. })
                ));
            }
        }
    }

    #[test]
    fn case_non_variant_failure_is_translated_by_its_reason() {
        let mut generator = generator();
        generator.case(
            &Spanned::new(at(1), Val::Int(1)),
            &[case_arm("a", returning(3, Val::Unit))],
            None,
        );
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].kind.code(), "T0032");
        assert_eq!(errors[0].pos, Some(at(1)));
        assert!(matches!(errors[0].reason, Some(Reason::CaseScrutinee)));
    }

    #[test]
    fn try_joins_results_and_pushes_the_error_record_into_its_handler() {
        let mut generator = generator();
        let body = block(returning(1, Val::String("ok".into()))).item;
        let handler = block(node(
            2,
            CompKind::Lam {
                param: "error".into(),
                body: Arc::new(node(
                    3,
                    CompKind::Prim(Prim::Index {
                        target: Val::Variable("error".into()),
                        key: Spanned::new(at(4), Key::Label("frame".into())),
                    }),
                )),
            },
        ))
        .item;
        let (cty, item) = generator.try_(&body, &handler, None);
        assert!(matches!(item, CompKind::Try { .. }));
        assert!(generator.env.lookup_scheme("error").is_none());
        assert_eq!(producer(&solved(generator), cty), "Returns String");
    }

    #[test]
    fn held_arm_distinguishes_explicit_empty_params_from_an_unconstrained_spine() {
        for explicit in [false, true] {
            let mut generator = generator();
            let ty = generator.u.int();
            let target = generator.u.pure(ty);
            let function = generator.u.fun(ty, target);
            let thunk = generator.u.thunk(function);
            generator.bind_mono("f".into(), thunk);
            let arm = Val::Variable("f".into());
            generator.check_arm(
                &Spanned::new(at(1), &arm),
                &[],
                target,
                &Reason::ScopeBody,
                explicit.then_some(&Reason::ReturnShape),
                &Reason::TryArms,
            );
            let errors = refused(generator).1;
            let [error] = errors.as_slice() else {
                panic!("expected one arm refusal: {errors:?}")
            };
            assert!(matches!(
                (explicit, &error.reason),
                (true, Some(Reason::ReturnShape)) | (false, Some(Reason::TryArms))
            ));
            assert_eq!(error.pos, Some(at(1)));
        }
    }

    #[test]
    fn pipeline_preserves_its_final_producer_and_refuses_an_earlier_value() {
        let mut generator = generator();
        let stages = [Arc::new(command(1)), Arc::new(returning(2, Val::Int(2)))];
        let (cty, item) = generator.pipeline(&stages);
        let CompKind::Pipeline { stages: nodes } = item else {
            panic!("pipeline preserved")
        };
        assert_eq!(
            nodes.iter().map(|node| node.span).collect::<Vec<_>>(),
            [Some(at(1)), Some(at(2))]
        );
        assert_eq!(producer(&solved(generator), cty), "Returns Integer");

        let mut generator = self::generator();
        generator.pipeline(&[Arc::new(returning(1, Val::Int(1))), Arc::new(command(2))]);
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(matches!(
            errors[0].reason,
            Some(Reason::PipelineStageWrites { .. })
        ));
        assert_eq!(errors[0].pos, Some(at(1)));
    }

    #[test]
    fn a_refused_stage_shape_is_reported_once_with_its_builtin_context() {
        for final_stage in [false, true] {
            let mut generator = generator();
            generator.builtins.push(
                vec![Decl::new(
                    Cow::Borrowed("decode-at"),
                    Convention::Value(scheme::from_json_at),
                    "",
                    true,
                )]
                .into(),
            );
            let partial = Arc::new(node(
                2,
                exec_node(
                    &CommandWord::Name(CommandName::Bare("decode-at".into())),
                    Box::default(),
                    Redirects::default(),
                    None,
                ),
            ));
            let stages = if final_stage {
                [Arc::new(command(1)), partial]
            } else {
                [partial, Arc::new(command(3))]
            };
            let (cty, _) = generator.pipeline(&stages);
            // A refused non-final shape adds no refusal of what the stage writes.
            let (store, errors) = refused(generator);
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(
                matches!(&errors[0].kind, TypeErrorKind::BuiltinArity { name, expected: 1, got: 0, .. } if name == "decode-at")
            );
            assert_eq!(errors[0].pos, Some(at(2)));
            if final_stage {
                // The refused tail leaves the pipeline's producer unknown.
                assert_eq!(producer(&store, cty), "Command[ν] α");
            }
        }
    }

    #[test]
    fn pipeline_refuses_decoders_by_declaration_but_respects_shadowing() {
        for shadow in [false, true] {
            let mut generator = generator();
            let mut decl = Decl::new(
                Cow::Borrowed("decode"),
                Convention::Value(scheme::from_json),
                "",
                true,
            );
            decl.diagnostic = BuiltinDiagnostic::Decoder;
            generator.builtins.push(vec![decl].into());
            if shadow {
                let cmd = generator.u.command();
                let thunk = generator.u.thunk(cmd);
                generator.bind_mono("decode".into(), thunk);
            }
            let decode = node(
                1,
                exec_node(
                    &CommandWord::Name(CommandName::Bare("decode".into())),
                    Box::default(),
                    Redirects::default(),
                    None,
                ),
            );
            generator.pipeline(&[Arc::new(decode), Arc::new(command(2))]);
            if shadow {
                solved(generator);
            } else {
                let errors = refused(generator).1;
                assert_eq!(errors.len(), 1, "{errors:?}");
                assert!(
                    matches!(&errors[0].kind, TypeErrorKind::DecoderMidPipeline { name, next: Some(next) } if name == "decode" && next == "emit")
                );
            }
        }
    }

    #[test]
    fn pipeline_checks_only_root_stdin_feeds_after_hoisted_binds() {
        for feed in [
            StdinSource::File(Val::String("in".into())),
            StdinSource::Here(Val::String("in".into())),
        ] {
            let mut generator = generator();
            let fed = node(
                3,
                CompKind::Redirect {
                    body: Arc::new(command(4)),
                    redirects: Redirects {
                        stdin: Some(feed),
                        ..Redirects::default()
                    },
                },
            );
            let hoisted = node(
                2,
                CompKind::bind(Pattern::Wildcard, returning(2, Val::Unit), fed),
            );
            generator.pipeline(&[Arc::new(command(1)), Arc::new(hoisted)]);
            let errors = refused(generator).1;
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(matches!(errors[0].kind, TypeErrorKind::DeadPipeEdge { .. }));
            assert_eq!(errors[0].pos, Some(at(2)));
        }
        let nested = node(
            1,
            CompKind::Redirect {
                body: Arc::new(command(2)),
                redirects: Redirects {
                    stdin: Some(StdinSource::File(Val::String("in".into()))),
                    ..Redirects::default()
                },
            },
        );
        let stage = node(
            0,
            CompKind::Seq {
                first: Arc::new(nested),
                rest: Arc::new(command(3)),
            },
        );
        assert!(stage_root_stdin_feed(&stage).is_none());
    }

    #[test]
    fn redirects_preserve_values_and_only_stdout_frees_the_output_grade() {
        for stdout in [false, true] {
            let mut generator = generator();
            let redirects = if stdout {
                Redirects {
                    stdout: Some((WriteMode::Write, Val::String("out".into()))),
                    ..Redirects::default()
                }
            } else {
                Redirects {
                    stdin: Some(StdinSource::Here(Val::String("in".into()))),
                    ..Redirects::default()
                }
            };
            let (cty, item) = generator.redirect(&command(1), &redirects);
            assert!(matches!(item, CompKind::Redirect { .. }));
            let shown = producer(&solved(generator), cty);
            assert_eq!(
                shown,
                if stdout {
                    "Command[ν] Unit"
                } else {
                    "Command"
                }
            );
        }
    }

    #[test]
    fn capture_checks_output_and_elaborates_command_bindings_inline() {
        let mut generator = generator();
        let function = node(
            2,
            CompKind::Lam {
                param: "x".into(),
                body: Arc::new(command(3)),
            },
        );
        let app = node(
            1,
            CompKind::App {
                head: Arc::new(function),
                args: vec![Spanned::new(at(4), Val::Int(1))].into(),
            },
        );
        let body = node(0, CompKind::bind(Pattern::Wildcard, app, command(5)));
        let (cty, item) = generator.capture(&body);
        let CompKind::Capture(body) = &item else {
            panic!("capture preserved")
        };
        let CompKind::Bind { comp, .. } = &body.item else {
            panic!("bind preserved")
        };
        let CompKind::Bind {
            comp: captured,
            rest: decoded,
            ..
        } = &comp.item
        else {
            panic!("command binding wrapped in capture+decode")
        };
        assert!(matches!(captured.item, CompKind::Capture(_)));
        assert!(matches!(decoded.item, CompKind::Prim(Prim::Decode(_))));
        let u = solved(generator);
        assert_eq!(producer(&u, cty), "Returns Bytes");
    }

    #[test]
    fn literal_force_arms_report_the_force_error_and_unwrap_in_checked_ir() {
        let type_error = |source: &str| {
            let err = crate::compile::compile_and_typecheck(
                source,
                crate::test_helper::core_schemes(),
                FileId::DUMMY,
                None,
                crate::typecheck::Unit::Script,
                &mut crate::compile::no_modules,
            )
            .expect_err(source);
            let crate::compile::CompileError::Types(mut errors) = err else {
                panic!("{source}: expected type error, got {err:?}")
            };
            assert_eq!(errors.len(), 1, "{source}: {errors:?}");
            errors.remove(0)
        };

        let error = type_error("if true { !'ls' } else { return () }");
        assert!(
            matches!(error.reason, Some(Reason::ForceOperand)),
            "{error:?}"
        );
        let hint = error.hint().unwrap_or_default();
        assert!(!hint.contains("an `if` arm is a block"), "{hint}");
        assert!(hint.contains("the `!` operator runs a block"), "{hint}");

        let error = type_error("let s = 'ls'; if true { !$s } else { return () }");
        assert_eq!(error.kind.code(), "T0072");
        assert!(
            !error
                .hint()
                .unwrap_or_default()
                .contains("an `if` arm is a block")
        );

        let error = type_error("let x = `a (); case $x [`a: $[{ !'ls' }]]");
        assert!(
            matches!(error.reason, Some(Reason::ForceOperand)),
            "{error:?}"
        );
        let hint = error.hint().unwrap_or_default();
        assert!(!hint.contains("write the arm out"), "{hint}");
        assert!(hint.contains("the `!` operator runs a block"), "{hint}");

        // Valid `{ !$f }` arms unwrap their sentinel `Force(Thunk)` in checked IR.
        let mut generator = generator();
        let int = generator.u.int();
        let ret_int = generator.produces(int);
        let thunk_ret = generator.u.thunk(ret_int);
        generator.bind_mono("f".into(), thunk_ret);
        let wrapped = node(
            2,
            CompKind::Force(block(node(3, CompKind::Force(Val::Variable("f".into())))).item),
        );
        let (_, CompKind::If { then, .. }) = generator.if_(
            &Spanned::new(at(1), Val::Bool(true)),
            &wrapped,
            &returning(4, Val::Int(1)),
            None,
        ) else {
            panic!("expected CompKind::If");
        };
        assert!(
            matches!(&then.item, CompKind::Force(Val::Variable(name)) if name.as_ref() == "f"),
            "checked if arm must unwrap sentinel Force(Thunk): {:?}",
            then.item
        );
        solved(generator);

        let mut generator = self::generator();
        let unit = generator.u.unit();
        let ret_unit = generator.produces(unit);
        let handler = generator.u.fun(unit, ret_unit);
        let thunk_handler = generator.u.thunk(handler);
        generator.bind_mono("h".into(), thunk_handler);
        let arm = CaseArm {
            tag: Spanned::synthetic("a".into()),
            body: Arc::new(node(
                2,
                CompKind::Force(block(node(3, CompKind::Force(Val::Variable("h".into())))).item),
            )),
        };
        let scrutinee = Spanned::new(
            at(1),
            Val::Variant {
                label: "a".into(),
                payload: Box::new(Val::Unit),
            },
        );
        let (_, CompKind::Case { arms, .. }) = generator.case(&scrutinee, &[arm], None) else {
            panic!("expected CompKind::Case");
        };
        assert!(
            matches!(&arms[0].body.item, CompKind::Force(Val::Variable(name)) if name.as_ref() == "h"),
            "checked case arm must unwrap sentinel Force(Thunk): {:?}",
            arms[0].body.item
        );
        solved(generator);
    }
}
