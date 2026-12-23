use super::{
    Arc, Ast, CaseArm, Comp, CompKind, ElaborateErrorKind, Elaborator, Idle, IfBranch, Pattern,
    Spanned, Val, WithSpan, ast, forces_nothing, wrap_binds,
};

impl<'s, E> Elaborator<'_, E> {
    /// Nest `if`/`elsif`/`else` into `CompKind::If`, elaborating in source
    /// order.  The first cond always runs, so its hoists join the caller's
    /// `binds`; every later cond's are wrapped inside the `else_` computation
    /// that guards it.
    pub(super) fn elab_if(
        &mut self,
        branches: &[IfBranch<'s>],
        else_: Option<&Spanned<Box<Ast<'s>>>>,
        binds: &mut Vec<(Pattern, Comp)>,
    ) -> Comp {
        let arms: Vec<_> = branches
            .iter()
            .map(|branch| {
                let mut cond_binds = Vec::new();
                let cond = self.with_span(branch.cond.span, |this| {
                    this.to_val(&branch.cond.item, &mut cond_binds)
                });
                let then = match else_ {
                    Some(_) => self.elab_arm(&branch.body),
                    None => self.elab_arm_unit(&branch.body),
                };
                (cond_binds, Spanned::with_span(branch.cond.span, cond), then)
            })
            .collect();
        let else_arm = match else_ {
            Some(e) => self.elab_arm(e),
            None => Arc::new(comp!(self, CompKind::Return(Val::Unit))),
        };

        let mut arms = arms.into_iter();
        let (first_binds, cond, then) = arms.next().expect("if must have at least one branch");
        let rest = arms.rev().fold(else_arm, |rest, (cond_binds, cond, then)| {
            let nested = comp!(
                self,
                CompKind::If {
                    cond,
                    then,
                    else_: rest
                }
            );
            Arc::new(wrap_binds(self.current_span, cond_binds, nested))
        });
        binds.extend(first_binds);
        comp!(
            self,
            CompKind::If {
                cond,
                then,
                else_: rest
            }
        )
    }

    /// Elaborate an arm expression as a plain value without hoisting;
    /// anything effectful would run before the form chose.
    fn elab_arm_val(&mut self, arm: &Spanned<Box<Ast<'s>>>) -> Option<Val> {
        let mut hoisted = Vec::new();
        let comp = self.with_span(arm.span, |this| this.elab_expr(&arm.item, &mut hoisted));
        match comp.item {
            CompKind::Return(val) if hoisted.is_empty() => Some(val),
            _ => {
                let forced = matches!(&*arm.item, Ast::Force(inner)
                    if matches!(*inner.item, Ast::Block(_) | Ast::Lambda { .. }));
                self.refuse(
                    arm.span.or(self.current_span),
                    ElaborateErrorKind::ArmWouldRun { forced },
                );
                None
            }
        }
    }

    /// One branch of an `if` or a `case`: a literal `{ … }` or `{ |p| … }`
    /// unwrapped to its computation, or a held value forced. A literal block
    /// whose body is itself a `Force` keeps `Force(Thunk)` so the checker can
    /// tell `{ !x }` from a bare non-block arm `x`.
    pub(super) fn elab_arm(&mut self, arm: &Spanned<Box<Ast<'s>>>) -> Arc<Comp> {
        match self.elab_arm_val(arm) {
            Some(Val::Thunk(node)) if !matches!(node.shape().item, CompKind::Force(_)) => {
                Arc::clone(node.shape())
            }
            Some(val) => Arc::new(Spanned::with_span(arm.span, CompKind::Force(val))),
            None => Arc::new(Spanned::with_span(arm.span, CompKind::Return(Val::Unit))),
        }
    }

    /// [`Self::elab_arm`] for an arm of an `else`-less `if`, whose result
    /// is discarded so that the form types as `F Unit`: `{ body; () }`, forcing
    /// a thunk in hand under the wrapper.  A non-block literal is left as
    /// `Force(val)` for the checker to refuse.
    fn elab_arm_unit(&mut self, arm: &Spanned<Box<Ast<'s>>>) -> Arc<Comp> {
        let body = match self.elab_arm_val(arm) {
            Some(Val::Thunk(node)) => Arc::clone(node.shape()),
            Some(val @ Val::Variable(_)) => {
                Arc::new(Spanned::with_span(arm.span, CompKind::Force(val)))
            }
            Some(val) => return Arc::new(Spanned::with_span(arm.span, CompKind::Force(val))),
            None => return Arc::new(Spanned::with_span(arm.span, CompKind::Return(Val::Unit))),
        };
        Arc::new(comp!(
            self,
            CompKind::Seq {
                first: body,
                rest: Arc::new(comp!(self, CompKind::Return(Val::Unit))),
            }
        ))
    }

    pub(super) fn elab_case_arm(&mut self, arm: &ast::CaseArm<'s>) -> CaseArm {
        CaseArm {
            tag: Spanned::with_span(arm.tag.span, arm.tag.item.into()),
            body: self.elab_arm(&arm.body),
        }
    }

    /// Keep hoists inside the guarded computation. A surface `{ … }` runs
    /// inline and inherits tail position.
    pub(super) fn elab_guarded(&mut self, ast: &Ast<'s>) -> Comp {
        let mut branch_binds = Vec::new();
        let body = match ast {
            Ast::Block(stmts) => self.with_new_scope(|this| this.stmts_nested(stmts)),
            _ => self.elab_expr(ast, &mut branch_binds),
        };
        wrap_binds(self.current_span, branch_binds, body)
    }

    /// Keep hoists inside the pipeline stage: a value stage reads or writes
    /// the pipe only through them, and without one is refused. `piped` if a
    /// `|` feeds it.
    pub(super) fn elab_stage(&mut self, ast: &Ast<'s>, piped: bool) -> Comp {
        let mut stage_binds = Vec::new();
        let body = self.elab_expr(ast, &mut stage_binds);
        if ast.is_value() && forces_nothing(&stage_binds, &body) {
            let meant = idle(ast, piped, false);
            self.refuse(self.current_span, ElaborateErrorKind::IdleValue(meant));
        }
        wrap_binds(self.current_span, stage_binds, body)
    }

    /// Desugar `a && b` / `a || b` into an `If`.  The RHS runs only
    /// conditionally, so it lowers in an isolated `binds` vector.
    pub(super) fn lower_short_circuit(
        &mut self,
        l: &Spanned<Box<Ast<'s>>>,
        r: &Spanned<Box<Ast<'s>>>,
        binds: &mut Vec<(Pattern, Comp)>,
        junction: Junction,
    ) -> Comp {
        let cond = self.with_span(l.span, |this| this.to_val(&l.item, binds));
        let mut r_binds = Vec::new();
        let r_comp = self.with_span(r.span, |this| this.elab_expr(&r.item, &mut r_binds));
        let rhs = Arc::new(wrap_binds(self.current_span, r_binds, r_comp));
        let short = Arc::new(comp!(
            self,
            CompKind::Return(Val::Bool(junction == Junction::Or))
        ));
        let (then_arm, else_arm) = match junction {
            Junction::And => (rhs, short),
            Junction::Or => (short, rhs),
        };
        comp!(
            self,
            CompKind::If {
                // No surface token holds this cond, so it carries no span and
                // diagnostics fall back to the enclosing one.
                cond: Spanned::synthetic(cond),
                then: then_arm,
                else_: else_arm,
            }
        )
    }
}

/// How the value `written` was meant, if a command was not: `piped` if a `|`
/// feeds it, `to_file` if `>` takes its output.
pub(super) fn idle(written: &Ast<'_>, piped: bool, to_file: bool) -> Idle {
    match written {
        Ast::Return(Some(value)) => idle(&value.item, piped, to_file),
        Ast::Block(_) | Ast::Lambda { .. } => Idle::Block,
        Ast::Variable(_) | Ast::Index { .. } => Idle::Held,
        Ast::Unit | Ast::Return(None) if to_file => Idle::Empty,
        Ast::Literal(text) if to_file && text.is_empty() => Idle::Empty,
        _ if piped => Idle::Piped,
        _ => Idle::Data,
    }
}

/// `&&` runs its right side when the left is true, `||` when it is false.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Junction {
    And,
    Or,
}
