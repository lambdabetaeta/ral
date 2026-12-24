use super::{
    Arc, Ast, CommandName, CommandWord, Comp, CompKind, ElaborateErrorKind, Elaborator, Exec, Head,
    Pattern, Redirects, Spanned, Val, ValListElem, WithSpan, Word, Written,
};
use crate::syntax::ast::WordLiteral;

impl<'s, E> Elaborator<'_, E> {
    fn exec(&self, head: CommandWord, argv: Box<[ValListElem]>, redirects: Redirects<Val>) -> Comp {
        comp!(
            self,
            CompKind::Exec(Exec {
                head,
                argv,
                redirects,
                site: None,
            })
        )
    }

    /// A head applied to `args`, with the stage's trailing `redirects`.
    pub(super) fn elab_call(
        &mut self,
        head: &Spanned<Head<'s>>,
        args: &[Spanned<Ast<'s>>],
        redirects: &Written<Ast<'s>>,
        binds: &mut Vec<(Pattern, Comp)>,
    ) -> Comp {
        // A value head runs before the arguments' hoists, whatever its type.
        let value_head = if let Head::Value(value) = &head.item {
            Some(self.with_span(head.span, |this| {
                let value = this.to_val(value, binds);
                comp!(this, CompKind::Force(value))
            }))
        } else {
            None
        };

        // Only an argument-position spread splices here: a list-literal
        // argument `f [...$xs]` stays one arg carrying its own spread.
        let argv = args
            .iter()
            .map(|a| match &a.item {
                Ast::Spread(inner) => ValListElem::Spread(Spanned::with_span(
                    a.span,
                    self.with_span(a.span, |this| this.to_val(&inner.item, binds)),
                )),
                other => ValListElem::Single(Spanned::with_span(
                    a.span,
                    self.with_span(a.span, |this| this.command_word(other, binds)),
                )),
            })
            .collect();
        let redirect_vals = self.lower_redirects(redirects, binds);

        match &head.item {
            Head::ExternalName(s) => self.exec(
                CommandWord::External(CommandName::Bare((*s).into())),
                argv,
                redirect_vals,
            ),
            Head::Bare(s) if self.is_bound(s) => {
                // The `Force` is what makes the `Force` rule run a
                // bound block inside the redirect frame wrapped
                // around it.
                let head_comp = self.with_span(head.span, |this| {
                    this.refer(s);
                    comp!(this, CompKind::Force(Val::Variable((*s).into())))
                });
                self.apply_head(head_comp, argv, redirect_vals)
            }
            Head::Bare(s) => {
                self.with_span(head.span, |this| this.refer(s));
                self.exec(
                    CommandWord::Name(CommandName::Bare((*s).into())),
                    desugar_zero_arg_exit(s, argv),
                    redirect_vals,
                )
            }
            Head::Path(path) => self.exec(
                CommandWord::Name(CommandName::Path((*path).to_owned())),
                argv,
                redirect_vals,
            ),
            Head::Abbrev(path) => self.exec(
                CommandWord::Name(CommandName::Abbrev(path.clone())),
                argv,
                redirect_vals,
            ),
            Head::Value(_) => {
                let head_comp = value_head.expect("lowered above for Head::Value");
                self.apply_head(head_comp, argv, redirect_vals)
            }
        }
    }

    /// Apply a forced value head. Zero arguments yield the head computation;
    /// `App` requires at least one argument and rejects argv spreads.
    fn apply_head(
        &mut self,
        head_comp: Comp,
        argv: Box<[ValListElem]>,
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

    /// Lower each redirect's operand, hoisting an effectful one into `binds`
    /// like any other value.
    pub(super) fn lower_redirects(
        &mut self,
        redirects: &Written<Ast<'s>>,
        binds: &mut Vec<(Pattern, Comp)>,
    ) -> Redirects<Val> {
        redirects.map(|a| self.command_word(a, binds))
    }

    /// An argument or a redirect's operand: a numeral too large for its kind
    /// is there the text written, since IDs and hashes can be all digits.
    fn command_word(&mut self, ast: &Ast<'s>, binds: &mut Vec<(Pattern, Comp)>) -> Val {
        match ast {
            Ast::Word(Word::Plain(s))
                if matches!(WordLiteral::classify(s), Some(WordLiteral::TooLarge(_))) =>
            {
                Val::String((*s).into())
            }
            _ => self.to_val(ast, binds),
        }
    }
}

/// Fill the required `Int` status with `0` for bare `exit` and `quit`.
fn desugar_zero_arg_exit(name: &str, argv: Box<[ValListElem]>) -> Box<[ValListElem]> {
    if argv.is_empty() && (name == "exit" || name == "quit") {
        Box::new([ValListElem::Single(Spanned::synthetic(Val::Int(0)))])
    } else {
        argv
    }
}
