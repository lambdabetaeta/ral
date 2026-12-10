//! Joins, cases, pipelines, redirects and capture.

use super::{BindMode, Expected, Generator, called_head, captured_string};
use crate::fact::{ErrorRecord, ExitCase};
use crate::ir::{CaseArm, Comp, CompKind, Redirects, StdinSource, Val};
use crate::source::{Span, Spanned, WithSpan};
use crate::ty::{Head, Kind, Label, Typed as _};
use crate::typecheck::builtins::BuiltinDiagnostic;
use crate::typecheck::error::{Reason, StdinFeed, TypeErrorKind};
use crate::typecheck::unify::{CompHead, CompId, GradeId, TyId};
use std::sync::Arc;

/// A block a join or handler slot runs, given `params`.
pub(super) struct JoinArm<'a> {
    value: &'a Val,
    span: Option<Span>,
    params: Vec<TyId>,
    thunk_why: Reason,
    params_why: Option<Reason>,
}

impl<'a> JoinArm<'a> {
    pub(super) fn new(value: &'a Spanned<Val>, params: Vec<TyId>, why: Reason) -> Self {
        Self::in_hand(&value.item, value.span, params, why)
    }

    pub(super) fn in_hand(
        value: &'a Val,
        span: Option<Span>,
        params: Vec<TyId>,
        why: Reason,
    ) -> Self {
        let params_why = (!params.is_empty()).then(|| why.clone());
        Self {
            value,
            span,
            params,
            thunk_why: why,
            params_why,
        }
    }

    pub(super) fn with_reasons(
        value: &'a Val,
        span: Option<Span>,
        params: Vec<TyId>,
        thunk_why: Reason,
        params_why: Reason,
    ) -> Self {
        Self {
            value,
            span,
            params,
            thunk_why,
            params_why: Some(params_why),
        }
    }
}

impl Generator {
    /// Each arm meets the target, the context's expectation or else a fresh
    /// computation. If the context fixed the head of the target's value, every
    /// arm answers to the context; otherwise the first arm shapes the target
    /// and each later arm answers to its peers, under `join`.
    pub(super) fn join_arms(
        &mut self,
        arms: &[JoinArm<'_>],
        expected: Expected<'_>,
        join: &Reason,
    ) -> (CompId, Vec<Val>) {
        let (target, first) = expected.unwrap_or_else(|| (self.u.fresh_comp(), join));
        let fixed = matches!(
            self.u.inspect_comp(target),
            CompHead::Return(_, value) if self.u.inspect_ty_head(value).is_some()
        );
        let later = if fixed { first } else { join };
        let nodes = arms
            .iter()
            .enumerate()
            .map(|(i, arm)| self.check_arm(arm, target, if i == 0 { first } else { later }))
            .collect();
        (target, nodes)
    }

    /// `arm` as a block of its parameters whose tail meets `target` under `why`.
    pub(super) fn check_arm(&mut self, arm: &JoinArm<'_>, target: CompId, why: &Reason) -> Val {
        self.with_span(arm.span, |this| match arm.value {
            Val::Thunk(block) => {
                let node = this.scope(|this| {
                    this.check_block(
                        block.shape(),
                        &arm.params,
                        arm.params_why.as_ref(),
                        target,
                        why,
                    )
                });
                Val::thunk(Arc::new(node))
            }
            held => {
                let (ty, node) = this.val(held, arm.span);
                if this.u.inspect_ty_head(ty).is_some_and(|h| h != Head::Thunk) {
                    let tail = this.u.fresh_comp();
                    let shape = this.u.arrows(arm.params.iter().copied(), tail);
                    let thunk = this.u.thunk(shape);
                    this.equate(ty, thunk, arm.thunk_why.clone());
                } else {
                    let got = this.u.fresh_comp();
                    let got_thunk = this.u.thunk(got);
                    this.equate(ty, got_thunk, arm.thunk_why.clone());
                    let tail = if arm.params_why.is_some()
                        && matches!(this.u.inspect_comp(target), CompHead::Return(..))
                    {
                        let payload = this.u.fresh_ty();
                        this.produces(payload)
                    } else {
                        this.u.fresh_comp()
                    };
                    let shape = this.u.arrows(arm.params.iter().copied(), tail);
                    let shape_why = arm.params_why.as_ref().unwrap_or(why);
                    if this.equate_comp(shape, got, shape_why.clone()) {
                        this.equate_comp_as(target, tail, why);
                    }
                }
                node
            }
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
        then: &Spanned<Val>,
        else_: &Spanned<Val>,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let cond_node = self.with_span(cond.span, |this| {
            let (cond_ty, cond_node) = this.val(&cond.item, cond.span);
            let bool_ = this.u.bool();
            this.equate(cond_ty, bool_, Reason::IfCond);
            cond_node
        });
        let arms = [then, else_].map(|arm| JoinArm::new(arm, vec![], Reason::IfBranches));
        let (cty, nodes) = self.join_arms(&arms, expected, &Reason::IfBranches);
        let mut nodes = nodes.into_iter();
        (
            cty,
            CompKind::If {
                cond: Spanned::with_span(cond.span, cond_node),
                then: Spanned::with_span(then.span, nodes.next().expect("then arm")),
                else_: Spanned::with_span(else_.span, nodes.next().expect("else arm")),
            },
        )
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
            this.equate(scrut_ty, variant, Reason::CaseScrutinee);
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
        let join_arms: Vec<_> = arms
            .iter()
            .zip(payloads)
            .map(|(arm, payload)| {
                let why = match arm.body.item {
                    Val::Thunk(_) => Reason::CaseArms,
                    _ => Reason::CaseArmHandler,
                };
                JoinArm::new(&arm.body, vec![payload], why)
            })
            .collect();
        let (joined, nodes) = self.join_arms(&join_arms, expected, &Reason::CaseArms);
        (
            joined,
            CompKind::Case {
                scrutinee: Spanned::with_span(scrutinee.span, scrut_node),
                arms: arms
                    .iter()
                    .zip(nodes)
                    .map(|(arm, body)| CaseArm {
                        tag: arm.tag.clone(),
                        body: Spanned::with_span(arm.body.span, body),
                    })
                    .collect(),
            },
        )
    }

    pub(in crate::typecheck) fn try_(
        &mut self,
        body: &Val,
        handler: &Val,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let err_ty = self.u.embed_ty(&ErrorRecord::ty());
        let arms = [
            JoinArm::in_hand(body, None, vec![], Reason::ScopeBody),
            JoinArm::in_hand(handler, None, vec![err_ty], Reason::TryHandler),
        ];
        let (cty, nodes) = self.join_arms(&arms, expected, &Reason::TryArms);
        let mut nodes = nodes.into_iter();
        (
            cty,
            CompKind::Try {
                body: nodes.next().expect("try body"),
                handler: nodes.next().expect("try handler"),
            },
        )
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
            BindMode::Capture => {
                let forced = Spanned::with_span(span, CompKind::Force(acquire));
                let captured = captured_string(forced, &mut self.synth_counter);
                Val::thunk(Arc::new(Spanned::with_span(span, captured)))
            }
            BindMode::Run => acquire,
        };
        let (target, _, body) = self.body_block(
            body,
            expected,
            vec![resource],
            &Reason::GuardBody,
            &Reason::GuardBody,
        );
        let exit_case = self.u.embed_ty(&ExitCase::<ErrorRecord>::ty());
        let (_, _, release) = self.body_block(
            release,
            None,
            vec![resource, exit_case],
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
        self.equate_comp(
            producer,
            expected,
            Reason::PipelineStageWrites {
                stage: called_head(stage),
                next: called_head(next),
            },
        );
    }

    fn stage_decoder(&self, stage: &Comp) -> Option<String> {
        self.direct_builtin(Self::discard_tail(stage))
            .and_then(|(_, entry)| {
                (entry.diagnostic == BuiltinDiagnostic::Decoder).then(|| entry.name.to_string())
            })
    }

    pub(super) fn redirected(&mut self, cty: CompId, stdout: bool) -> CompId {
        let (grade, ty) = self.force_return_shape(cty, Reason::RedirectShape);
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
            self.equate(ty, scalar, Reason::RedirectOperand);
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
        self.equate_comp(cty, cmd, Reason::Capture);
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
    use crate::ir::{Argv, CommandName, CommandWord, Key, Pattern, Prim, WriteMode};
    use crate::source::FileId;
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
                Argv::default(),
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
            body: block(node(
                2,
                CompKind::Lam {
                    param: "payload".into(),
                    body: Arc::new(body),
                },
            )),
        }
    }

    /// The one error of a refused unit, as its span and reason.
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
                then: block(returning(2, Val::Int(1))),
                else_: block(returning(3, Val::String("s".into()))),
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
        generator.if_(&cond, &block(returning(2, Val::Int(1))), &block(case), None);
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
        let then = block(node(2, CompKind::Force(Val::Variable("f".into()))));
        let else_ = block(command(3));
        let (cty, item) = generator.if_(&cond, &then, &else_, None);
        let (bound, mode) = generator.bind_rhs(cty, None);
        assert!(matches!(item, CompKind::If { .. }));
        let u = solved(generator);
        assert_eq!(producer(&u, cty), "Command");
        assert_eq!(u.shown_ty(bound), "String");
        assert_eq!(mode, BindMode::Capture);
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
                    Argv::default(),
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
                    Argv::default(),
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
}
