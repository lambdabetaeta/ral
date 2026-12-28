use super::{
    Arc, Ast, CommandWord, Comp, CompKind, ElaborateErrorKind, Elaborator, Exec, Head, Operand,
    Pattern, Redirect, Redirects, Spanned, Val, ValListElem, WithSpan,
};
use either::Either;

impl<'s, E> Elaborator<'_, E> {
    /// A command; a bare `exit` or `quit` gets its required status, `0`.
    fn exec(
        &self,
        head: CommandWord,
        mut argv: Vec<ValListElem>,
        redirects: Redirects<Val>,
    ) -> Comp {
        if argv.is_empty()
            && let CommandWord::Name(name) = &head
            && matches!(&**name, "exit" | "quit")
        {
            argv.push(ValListElem::Single(Spanned::synthetic(Val::Int(0))));
        }
        comp!(
            self,
            CompKind::Exec(Exec {
                head,
                argv: argv.into(),
                redirects,
                site: None,
            })
        )
    }

    /// A head, then its operands, hoisted as written.
    pub(super) fn elab_call(
        &mut self,
        head: &Spanned<Head<'s>>,
        operands: &[Operand<'s>],
        binds: &mut Vec<(Pattern, Comp)>,
    ) -> Comp {
        let head = self.elab_head(head, binds);
        self.elab_operands(head, operands, binds)
    }

    /// The command a head names, or the computation it applies.
    pub(super) fn elab_head(
        &mut self,
        head: &Spanned<Head<'s>>,
        binds: &mut Vec<(Pattern, Comp)>,
    ) -> Either<CommandWord, Comp> {
        self.with_span(head.span, |this| match &head.item {
            Head::Bare(s) => {
                this.refer(s);
                if this.is_bound(s) {
                    // The `Force` is what makes the `Force` rule run a
                    // bound block inside the redirect frame wrapped
                    // around it.
                    Either::Right(comp!(this, CompKind::Force(Val::Variable((*s).into()))))
                } else {
                    Either::Left(CommandWord::Name((*s).into()))
                }
            }
            Head::Program { text, written } => Either::Left(CommandWord::Program {
                text: this.spanned_val(text, binds),
                written: (*written).into(),
            }),
            Head::Value(value) => {
                let value = this.to_val(value, binds);
                Either::Right(comp!(this, CompKind::Force(value)))
            }
        })
    }

    pub(super) fn elab_operands(
        &mut self,
        head: Either<CommandWord, Comp>,
        operands: &[Operand<'s>],
        binds: &mut Vec<(Pattern, Comp)>,
    ) -> Comp {
        // Only an argument-position spread splices here: a list-literal
        // argument `f [...$xs]` stays one arg carrying its own spread.
        let mut argv = Vec::new();
        let mut redirects = Redirects::default();
        for operand in operands {
            match operand {
                Operand::Arg(arg) => {
                    argv.push(ValListElem::Single(self.spanned_val(arg, binds)));
                }
                Operand::Spread(list) => {
                    argv.push(ValListElem::Spread(self.spanned_val(list, binds)));
                }
                Operand::Redirect(redirect) => self.lower_redirect(redirect, &mut redirects, binds),
            }
        }

        match head {
            Either::Left(head) => self.exec(head, argv, redirects),
            Either::Right(head) => self.apply_head(head, argv, redirects),
        }
    }

    /// Apply a forced value head. Zero arguments yield the head computation;
    /// `App` requires at least one argument and rejects argv spreads.
    fn apply_head(
        &mut self,
        head_comp: Comp,
        argv: Vec<ValListElem>,
        redirects: Redirects<Val>,
    ) -> Comp {
        let args: Box<[Spanned<Val>]> = argv
            .into_iter()
            .map(|elem| match elem {
                ValListElem::Single(arg) => arg,
                ValListElem::Spread(arg) => {
                    self.refuse(arg.span, ElaborateErrorKind::SpreadIntoApplication);
                    arg
                }
            })
            .collect();
        let app = if args.is_empty() {
            head_comp
        } else {
            comp!(
                self,
                CompKind::App {
                    head: Arc::new(head_comp),
                    args,
                }
            )
        };
        self.wrap_redirect(app, redirects)
    }

    /// Attach trailing `redirects` to `body` as a [`CompKind::Redirect`] frame.
    /// `Exec` carries its own redirects instead.
    pub(super) fn wrap_redirect(&self, body: Comp, redirects: Redirects<Val>) -> Comp {
        if redirects.is_empty() {
            return body;
        }
        comp!(
            self,
            CompKind::Redirect {
                body: Arc::new(body),
                redirects,
            }
        )
    }

    /// Bind `redirect`'s stream among `redirects`, hoisting its operand like
    /// any other value.
    pub(super) fn lower_redirect(
        &mut self,
        redirect: &Redirect<Ast<'s>>,
        redirects: &mut Redirects<Val>,
        binds: &mut Vec<(Pattern, Comp)>,
    ) {
        redirects
            .bind(redirect.map(|operand| self.to_val(operand, binds)))
            .expect("the parser refuses a stream redirected twice");
    }
}
