//! Joins, cases, pipelines, redirects and capture.

use super::{BindMode, Demand, Expected, Generator, called_head, coerced, tail};
use crate::fact::ErrorRecord;
use crate::ir::{CaseArm, Comp, CompKind, Val};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::{Redirects, StderrTarget, StdinSource, WriteMode};
use crate::ty::{Head, Kind, Label, Ty, Typed as _};
use crate::typecheck::builtins::exit_case_ty;
use crate::typecheck::error::{Join, Reason, TypeErrorKind};
use crate::typecheck::unify::{CompHead, CompId, GradeHead, GradeId, TyId};
use std::sync::Arc;

impl Generator {
    /// Checks `parts`, each with where it ends if it is written in place, against
    /// one target.  They answer to the context if that settled the result; else
    /// those after the first answer to their peers, in a `form` of `many` parts
    /// or two, or in the one of that form which this one continues.  Where the
    /// parts are producers, so is the target.
    fn join<P, T>(
        &mut self,
        (form, many): (Join, bool),
        expected: Expected<'_>,
        parts: impl IntoIterator<Item = (Option<Span>, P)>,
        mut check: impl FnMut(&mut Self, P, Demand<'_>) -> T,
    ) -> (CompId, Vec<T>) {
        let own = Reason::Join { form, many };
        let outer = expected
            .filter(|demand| matches!(demand.why, Reason::Join { form: of, .. } if *of == form));
        let peers = outer.map_or(&own, |demand| demand.why);
        let mut demand = expected.unwrap_or_else(|| Demand::new(self.u.fresh_comp(), peers));
        let settled = match self.u.inspect_comp(demand.target) {
            CompHead::Fun(..) => true,
            CompHead::Return(_, ty) => self.u.inspect_ty_head(ty).is_some(),
            CompHead::Free => false,
        };
        if form.parts_are_producers() && !settled {
            let payload = self.u.fresh_ty();
            let producer = self.produces(payload);
            self.equate_comp(demand.target, producer, peers);
            // A context silent on the grade has nothing against a part.
            if outer.is_none()
                && matches!(
                    self.u.inspect_comp(demand.target),
                    CompHead::Return(GradeHead::Free(_), _)
                )
            {
                demand = Demand::new(demand.target, peers);
            }
        }
        let mut nodes = Vec::new();
        for (end, part) in parts {
            let errors = self.errors.len();
            nodes.push(check(self, part, demand));
            if !settled {
                demand.why = peers;
            }
            if self.errors.len() == errors {
                demand.by = end;
            }
        }
        (demand.target, nodes)
    }

    /// `arm` as a block of `params` whose tail meets `demand`.
    pub(super) fn check_arm(
        &mut self,
        arm: &Spanned<&Val>,
        params: &[TyId],
        demand: Demand<'_>,
        thunk_why: &Reason,
        params_why: Option<&Reason>,
    ) -> Val {
        match arm.item {
            Val::Thunk(block) => self.with_span(arm.span, |this| {
                let node =
                    this.scope(|this| this.check_block(block.shape(), params, params_why, demand));
                Val::thunk(Arc::new(node))
            }),
            _ => self.check_held(arm, params, demand, thunk_why, params_why),
        }
    }

    /// A held thunk's parameters meet `params`; its tail meets `demand`.
    fn check_held(
        &mut self,
        arm: &Spanned<&Val>,
        params: &[TyId],
        demand: Demand<'_>,
        thunk_why: &Reason,
        params_why: Option<&Reason>,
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
                    && matches!(this.u.inspect_comp(demand.target), CompHead::Return(..))
                {
                    let payload = this.u.fresh_ty();
                    this.produces(payload)
                } else {
                    this.u.fresh_comp()
                };
                let shape = this.u.arrows(params.iter().copied(), tail);
                if this.equate_comp(shape, got, params_why.unwrap_or(demand.why)) {
                    this.equate_comp_as(demand.target, tail, demand.why);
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
        demand: Demand<'_>,
    ) -> Comp {
        let Demand {
            target: tail, why, ..
        } = demand;
        match (params.split_first(), &block.item, shape) {
            (None, CompKind::Lam { .. }, Some(shape))
                if matches!(self.u.inspect_comp(tail), CompHead::Return(..)) =>
            {
                self.check(block, tail, shape)
            }
            (None, _, _) => self.comp_in(block, Some(demand)).1,
            (Some((&param_ty, rest)), CompKind::Lam { param, body }, _) => {
                let ((), item) = self.lam(param, param_ty, |this| {
                    ((), this.check_block(body, rest, shape, demand))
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
        let surface = cond.span.is_some();
        let form = match &then.item {
            _ if surface => Join::If,
            CompKind::Return(Val::Bool(true)) => Join::Or,
            _ => Join::And,
        };
        let next = tail(else_, false);
        let elsif = matches!(next.item, CompKind::If { .. }) && next.span == self.u.at;
        let parts = [then, else_].map(|arm| (tail(arm, false).span, arm));
        let (target, nodes) = self.join((form, elsif), expected, parts, |this, arm, demand| {
            Arc::new(this.check_if_arm(arm, demand, surface))
        });
        let [then, else_] = nodes.try_into().expect("a node for each part");
        (
            target,
            CompKind::If {
                cond: Spanned::with_span(cond.span, cond_node),
                then,
                else_,
            },
        )
    }

    fn check_if_arm(&mut self, arm: &Comp, demand: Demand<'_>, surface: bool) -> Comp {
        self.scope(|this| match &arm.item {
            CompKind::Force(Val::Thunk(node)) if surface => {
                this.with_span(arm.span, |this| this.comp_in(node.shape(), Some(demand)).1)
            }
            CompKind::Force(held) if surface => this.with_span(arm.span, |this| {
                let (ty, node) = this.val(held, arm.span);
                let got = this.forced(held, ty, &Reason::IfArm);
                this.meet(arm, got, Some(demand));
                Spanned::with_span(arm.span, CompKind::Force(node))
            }),
            _ => this.comp_in(arm, Some(demand)).1,
        })
    }

    pub(in crate::typecheck) fn case(
        &mut self,
        scrutinee: &Spanned<Val>,
        arms: &[CaseArm],
        rest: Option<&Comp>,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let (scrut_ty, scrut_node) = self.field_val(scrutinee);
        let row = self.u.fresh_row();
        let variant = self.u.variant(row);
        self.with_span(scrutinee.span, |this| {
            this.equate(scrut_ty, variant, &Reason::CaseScrutinee);
        });
        let payloads: Vec<_> = arms.iter().map(|_| self.u.fresh_ty()).collect();
        let labels: Vec<_> = arms
            .iter()
            .map(|arm| Label::Case(arm.tag.item.clone()))
            .collect();
        // A `_:` arm leaves the row open to the tags the arms do not name.
        let others = match rest {
            Some(_) => self.u.fresh_row(),
            None => self.u.empty_row(),
        };
        let covered = labels
            .iter()
            .zip(&payloads)
            .rev()
            .fold(others, |row, (label, &payload)| {
                self.u.extend_row(label.clone(), payload, row)
            });
        // Coverage also pushes each payload into its arm before generation.
        self.equate_row(row, covered, |u| {
            let (produced, open) = u.row_labels(row);
            Reason::CaseCoverage {
                produced,
                open,
                arms: labels,
                rest: rest.is_some(),
            }
        });
        // The `_:` arm receives the variant as it came.
        let parts: Vec<_> = (arms.iter().zip(payloads))
            .map(|(arm, payload)| (&*arm.body, payload, &Reason::CaseArmHandler))
            .chain(rest.map(|rest| (rest, variant, &Reason::CaseRestHandler)))
            .map(|part| (tail(part.0, true).span, part))
            .collect();
        let (target, nodes) = self.join(
            (Join::Case, parts.len() > 2),
            expected,
            parts,
            |this, (arm, argument, named), demand| {
                Arc::new(this.check_case_arm(arm, argument, named, demand))
            },
        );
        let mut nodes = nodes.into_iter();
        let checked_arms = (arms.iter().zip(&mut nodes))
            .map(|(arm, body)| CaseArm {
                tag: arm.tag.clone(),
                body,
            })
            .collect();
        (
            target,
            CompKind::Case {
                scrutinee: scrut_node,
                arms: checked_arms,
                rest: nodes.next(),
            },
        )
    }

    /// `arm` as a function of `argument`; `named` refuses one that only names a
    /// function.
    fn check_case_arm(
        &mut self,
        arm: &Comp,
        argument: TyId,
        named: &Reason,
        demand: Demand<'_>,
    ) -> Comp {
        self.scope(|this| match &arm.item {
            CompKind::Force(Val::Thunk(node)) => this.with_span(arm.span, |this| {
                this.check_block(node.shape(), &[argument], Some(&Reason::CaseArm), demand)
            }),
            CompKind::Force(held) => {
                let node = this.check_held(
                    &Spanned::with_span(arm.span, held),
                    &[argument],
                    demand,
                    named,
                    Some(named),
                );
                Spanned::with_span(arm.span, CompKind::Force(node))
            }
            _ => this.with_span(arm.span, |this| {
                this.check_block(arm, &[argument], Some(&Reason::CaseArm), demand)
            }),
        })
    }

    /// `try`, or `exits` where there are `codes`. Both parts are producers.
    pub(in crate::typecheck) fn try_(
        &mut self,
        codes: Option<&Spanned<Val>>,
        body: &Spanned<Val>,
        handler: &Spanned<Val>,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let codes = codes.map(|codes| {
            self.with_span(codes.span, |this| {
                let (found, node) = this.val(&codes.item, codes.span);
                let status = this.u.fresh_kinded(Kind::Numeric);
                let statuses = this.u.list(status);
                this.equate(statuses, found, &Reason::ExitCodes);
                Spanned::with_span(codes.span, node)
            })
        });
        let (caught, why) = match codes {
            Some(_) => (Ty::int(), Reason::ExitsHandler),
            None => (ErrorRecord::ty(), Reason::TryHandler),
        };
        let caught = self.u.embed_ty(&caught);
        // The elaborator puts the handler it makes for `?` where the left side is.
        let chain = |body: &Spanned<Val>, handler: &Spanned<Val>| body.span == handler.span;
        let form = match codes {
            Some(_) => Join::Exits,
            None if chain(body, handler) => Join::Chain,
            None => Join::Try,
        };
        let more = matches!(&handler.item, Val::Thunk(block)
            if matches!(&tail(block.shape(), true).item, CompKind::Try { body, handler, .. }
                if chain(body, handler)));
        let end = match &body.item {
            Val::Thunk(block) => tail(block.shape(), false).span,
            _ => None,
        };
        let parts = [
            (end, (body, &[][..], &Reason::ScopeBody, None)),
            (None, (handler, &[caught][..], &why, Some(&why))),
        ];
        let (target, nodes) = self.join(
            (form, more),
            expected,
            parts,
            |this, (arm, params, thunk_why, params_why), demand| {
                let node = this.check_arm(&arm.as_ref(), params, demand, thunk_why, params_why);
                Spanned::with_span(arm.span, node)
            },
        );
        let [body, handler] = nodes.try_into().expect("a node for each part");
        let node = CompKind::Try {
            codes,
            body,
            handler,
        };
        (target, node)
    }

    pub(in crate::typecheck) fn guard(
        &mut self,
        acquire: &Spanned<Val>,
        body: &Spanned<Val>,
        release: &Spanned<Val>,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let (acquired, _, acquire) = self.scope_body(acquire, None);
        let (resource, mode) = self.bind_rhs(acquired, None);
        let acquire = match mode {
            BindMode::Run => acquire,
            mode => {
                let span = acquire.span;
                acquire.map(|held| {
                    let forced = Spanned::with_span(span, CompKind::Force(held));
                    Val::thunk(Arc::new(coerced(forced, mode, &mut self.synth_counter)))
                })
            }
        };
        let (target, _, body) = self.body_block(
            body,
            expected,
            &[resource],
            &Reason::GuardBody,
            &Reason::GuardBody,
        );
        let exit_case = self.u.embed_ty(&exit_case_ty(Ty::unit()));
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
            let node = self.check(stage, producer, &Reason::PipelineStageShape);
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
        let unit = self.u.unit();
        let expected = self.u.ret(grade, unit);
        self.equate_comp_with(producer, expected, || Reason::PipelineStageWrites {
            stage: called_head(stage),
            next: called_head(next),
        });
    }

    /// `cty`, the type of `body`, under `redirects`.
    pub(super) fn redirected(
        &mut self,
        body: &Comp,
        cty: CompId,
        redirects: &Redirects<Val>,
    ) -> CompId {
        let grade = self.u.fresh_grade();
        let ty = self.u.fresh_ty();
        let why = Reason::RedirectShape(first_written(redirects));
        let demand = Demand::new(self.u.ret(grade, ty), &why);
        self.meet(body, cty, Some(demand));
        if redirects.stdout.is_some() {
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
        let (cty, node) = self.comp(body);
        (
            self.redirected(body, cty, &redirects),
            CompKind::Redirect {
                body: Arc::new(node),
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

/// How the first of `redirects`, standard input's before the others, is written.
fn first_written<T>(redirects: &Redirects<T>) -> &'static str {
    match (&redirects.stdin, &redirects.stdout, &redirects.stderr) {
        (Some(StdinSource::File(_)), ..) => "<",
        (Some(StdinSource::Here(_)), ..) => "<<",
        (_, Some((WriteMode::Write, _)), _) => ">",
        (_, Some((WriteMode::Append, _)), _) => ">>",
        (_, Some((WriteMode::Stream, _)), _) => ">~",
        (.., Some(StderrTarget::Stdout)) => "2>&1",
        (.., Some(StderrTarget::File(WriteMode::Append, _))) => "2>>",
        _ => "2>",
    }
}

fn stage_root_stdin_feed(stage: &Comp) -> Option<&'static str> {
    let redirects = match &Generator::discard_tail(stage).item {
        CompKind::Exec(exec) => &exec.redirects,
        CompKind::Redirect { redirects, .. } => redirects,
        _ => return None,
    };
    (redirects.stdin.is_some()).then(|| first_written(redirects))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{CommandWord, Prim};
    use crate::source::{FileId, Span};
    use crate::syntax::Pattern;
    use crate::test_helper::core_schemes;
    use crate::typecheck::Unit;
    use crate::typecheck::generate::exec_node;
    use crate::typecheck::generate::tests::{generator, refused, solved};
    use crate::typecheck::tests::{accepts, check, refuses};

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    fn node(start: u32, item: CompKind) -> Comp {
        Spanned::new(at(start), item)
    }

    fn returning(start: u32, value: Val) -> Comp {
        node(start, CompKind::Return(value))
    }

    fn command(start: u32) -> Comp {
        node(
            start,
            exec_node(
                &CommandWord::Program {
                    text: Spanned::new(at(start), Val::String("emit".into())),
                    written: "emit".into(),
                },
                Box::default(),
                Redirects::default(),
                None,
            ),
        )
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
            generator.case(
                &Spanned::new(at(1), Val::Variable("v".into())),
                &arms,
                None,
                None,
            );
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
        assert_eq!(u.shown_comp(cty), "Returns Bytes");
    }

    /// A join blames its later part against its peers, or against the context
    /// that settled it first; an arm that is a forced literal is refused as a
    /// force, and one that is a name, as a head.
    #[test]
    fn a_joins_part_is_blamed_where_it_disagrees() {
        const BRANCH: &str = "its branches return an Int and text (String)";
        const FORCE: &str = "the `!` operator runs a block";
        refuses(
            Unit::Script,
            &[
                ("if true { $[1] } else { 's' }", "T0011", BRANCH, "'s'"),
                (
                    "if true { $[1] } else { case `a () [`a: { |_| $[2] }, `b: { |_| 's' }] }",
                    "T0011",
                    BRANCH,
                    "'s'",
                ),
                (
                    "case `a () [`a: { |_| $[1] }, `b: { |_| 's' }]",
                    "T0011",
                    "its arms return an Int and text (String)",
                    "'s'",
                ),
                ("if true { !'ls' } else { () }", "T0010", FORCE, "!'ls'"),
                ("case `a () [`a: $[{ !'ls' }]]", "T0010", FORCE, "!'ls'"),
                (
                    "let s = 'ls'; if true { !$s } else { () }",
                    "T0072",
                    "`s` is bound",
                    "!$s",
                ),
                // The payload is known when the arm is checked.
                (
                    "case `a hello [`a: { |p| !$p }]",
                    "T0072",
                    "`p` is bound",
                    "!$p",
                ),
            ],
        );
    }

    /// `{ !$f }` in an arm is `$f` in an arm: checking leaves no thunk between.
    #[test]
    fn an_arm_forcing_a_name_is_that_force() {
        let src = "let f = { $[1] }; if true { !$f } else { $[2] }; case `a () [`a: { |_| () }]";
        let top = check(Unit::Script, core_schemes(), src).unwrap();
        let crate::ir::Phrase::Run(comp) = &top.phrases[1].item else {
            panic!("expected the `if`")
        };
        let CompKind::If { then, .. } = &comp.item else {
            panic!("expected the `if`: {comp:?}")
        };
        assert_eq!(then.item, CompKind::Force(Val::Variable("f".into())));
    }

    #[test]
    fn a_scope_forms_operand_is_blamed_where_it_is_written() {
        const BODY: &str = "run a body block";
        refuses(
            Unit::Script,
            &[
                ("try 42 { |e| echo b }", "T0010", BODY, "42"),
                ("guard 42 { |_| () } { |_ _| () }", "T0010", BODY, "42"),
            ],
        );
    }

    /// A `_:` arm meets the variant itself, and no tag is missing beside it.
    #[test]
    fn a_rest_arm_is_judged_at_the_variant() {
        refuses(
            Unit::Script,
            &[
                (
                    "let v = $[`ok 1]; case $v [`ok: { |_| () }, _: $upper]",
                    "T0010",
                    "on the variant itself",
                    "$upper",
                ),
                (
                    "let f = { |v| case $v [`a: { |_| () }] }; \
                     let g = { |v| f $v; case $v [`b: { |_| () }, _: { |_| () }] }",
                    "T0030",
                    "this `case` has an arm for `` `b ``",
                    "case $v [`b: { |_| () }, _: { |_| () }]",
                ),
                // The arm of a refused scrutinee has nothing more to say.
                (
                    "case 5 [`ok: { |_| () }, _: { |r| case $r [`a: { |_| () }, _: { |_| () }] }]",
                    "T0032",
                    "",
                    "5",
                ),
            ],
        );
    }

    #[test]
    fn a_stage_is_ready_and_its_input_is_the_pipes() {
        refuses(
            Unit::Script,
            &[
                (
                    "upper | cat",
                    "T0011",
                    "`upper` takes 1 argument, `s`, but this call gives it none",
                    "upper",
                ),
                (
                    "echo hi | from-json-at",
                    "T0011",
                    "`from-json-at`",
                    "from-json-at",
                ),
                (
                    "echo hi | from-lines | cat",
                    "T0011",
                    "returns a list instead",
                    "from-lines",
                ),
                ("echo hi | cat << 'x'", "T0070", "replaces", "cat << 'x'"),
                (
                    "let r = [p: 'f']; echo hi | cat < $r[p]",
                    "T0070",
                    "replaces",
                    "cat < $r[p]",
                ),
            ],
        );
        accepts(
            Unit::Script,
            &[
                "let from-json = { echo x }; from-json | cat",
                "echo hi | !{ cat < f; cat }",
            ],
        );
    }

    /// A boundary's result is never `()`: the source, the blamed text, what
    /// the second label stands on, and words of the hint.
    #[test]
    fn no_use_reads_a_boundary_at_unit() {
        for (src, at, also, hint) in [
            (
                "echo '3' | from-json | cat",
                "from-json",
                None,
                "`from-json` writes nothing",
            ),
            (
                "let d = { from-json }; echo '3' | d | cat",
                "d",
                Some("from-json"),
                "`from-json` writes nothing",
            ),
            ("env | cat", "env", None, "`^env | …`"),
            (
                "if true { from-json < f } else { warn no }",
                "warn no",
                Some("from-json < f"),
                "end it in `fail`",
            ),
            (
                "if true { warn no } else { from-json < f }",
                "from-json < f",
                None,
                "end it in `fail`",
            ),
            (
                "try { from-json < f } { |e| warn no }",
                "warn no",
                Some("from-json < f"),
                "`let _ = from-json …`",
            ),
            (
                "let run = { |g| !$g | cat }; run { from-json < f }",
                "from-json < f",
                None,
                "to drop what `from-json` reads",
            ),
            // A field may be `()`: it is `env` that may not.
            (
                "let e = env; let d = from-json < f; return [$e, $d[x], ()]",
                "()",
                Some("env"),
                "use what was read",
            ),
        ] {
            let errors = check(Unit::Script, core_schemes(), src).expect_err(src);
            let [error] = &errors[..] else {
                panic!("{src}: one error expected: {errors:?}");
            };
            let report = error.report();
            assert_eq!(error.kind.code(), "T0074", "{src}: {error:?}");
            assert!(
                report.message.contains("only a `null` is `()`"),
                "{src}: {report:?}"
            );
            let blamed = &src[error.pos.expect("a located error").range()];
            assert_eq!(blamed, at, "{src}: {error:?}");
            let second = (report.also.as_ref())
                .map(|label| &src[label.span.expect("a located label").range()]);
            assert_eq!(second, also, "{src}: {error:?}");
            assert!(
                report.hint.as_deref().is_some_and(|h| h.contains(hint)),
                "{src}: {report:?}"
            );
        }
        accepts(
            Unit::Script,
            &[
                "from-json < f; echo hi",
                "spawn { from-json < f }",
                "if true { from-json < f }",
                "let _ = from-json < f",
                "let run = { |g| !$g | cat }; run { return () }",
            ],
        );
    }
}
