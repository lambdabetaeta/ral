use super::{
    Arc, Ast, Comp, CompKind, Def, ElaborateErrorKind, Elaborator, GroupNode, Idle, Name, Pattern,
    Phrase, Span, Spanned, Stmt, StretchGraph, Val, WithSpan, group, wrap_binds,
};

impl<'s, E> Elaborator<'_, E> {
    /// The `Comp` of a non-`let` statement or a `?` alternative: the hoisting boundary, folding
    /// whatever the subtree pushed into `binds` into a `Comp::Bind` chain.
    pub(super) fn stmt(&mut self, ast: &Ast<'s>) -> Comp {
        let mut binds = Vec::new();
        let comp = self.elab_expr(ast, &mut binds);
        wrap_binds(self.current_span, binds, comp)
    }

    /// Refuse a written text that is not the last of `stmts`: it was likely
    /// meant to run.  Other values are dropped in silence.
    pub(super) fn refuse_dropped_texts(&mut self, stmts: &[Stmt<'s>]) {
        for stmt in stmts.iter().rev().skip(1) {
            if matches!(stmt.item, Ast::Literal(_) | Ast::Interpolation(_)) {
                self.refuse(stmt.span, ElaborateErrorKind::IdleValue(Idle::Dropped));
            }
        }
    }

    /// Elaborate a `let` RHS at its own span, before the pattern enters scope.
    /// In `let x = x`, the RHS sees the outer `x`.
    fn elab_let_rhs(&mut self, value: &Spanned<Box<Ast<'s>>>) -> Comp {
        let mut binds = Vec::new();
        let comp = self.with_span(value.span, |this| this.elab_expr(&value.item, &mut binds));
        // Hoisted temporaries end with the RHS; the user's binding outlives them.
        wrap_binds(self.current_span, binds, comp)
    }

    /// A stretch (SPEC §5.6) as bindings: all its names are bound before any
    /// member elaborates; components come dependencies first, a cyclic one
    /// as one `Rec` group, Levy's `rec x⃗. M⃗`.
    pub(super) fn elab_stretch(
        &mut self,
        defs: &[Def<'_, 's>],
        after: &[group::Part<'_, 's>],
    ) -> Vec<(Option<Span>, Name, Comp)> {
        for def in defs {
            self.bind(def.name.span, [def.name.item.clone()]);
        }
        self.stretches.push(StretchGraph {
            frame: self.lexical_scopes.len() - 1,
            members: defs
                .iter()
                .enumerate()
                .map(|(i, def)| (def.name.item.clone(), i))
                .collect(),
            current: 0,
            edges: vec![Vec::new(); defs.len()],
            later: after
                .iter()
                .flat_map(group::Part::defs)
                .map(|def| def.name.item.clone())
                .collect(),
        });
        let mut rhs: Vec<Option<Comp>> = Vec::with_capacity(defs.len());
        for (i, def) in defs.iter().enumerate() {
            self.stretches.last_mut().expect("pushed above").current = i;
            rhs.push(Some(
                self.with_span(def.span, |this| this.elab_let_rhs(def.value)),
            ));
        }
        let mut edges = self.stretches.pop().expect("pushed above").edges;
        for refs in &mut edges {
            refs.sort_unstable();
            refs.dedup();
        }
        let name = |i: usize| -> Name { defs[i].name.item.clone() };
        let mut bindings = Vec::with_capacity(defs.len());
        for component in group::sccs(&edges) {
            let mut take = |i: usize| rhs[i].take().expect("each member is in one component");
            if let [i] = component[..]
                && !edges[i].contains(&i)
            {
                bindings.push((defs[i].span, name(i), take(i)));
                continue;
            }
            let group = GroupNode::new(
                component
                    .iter()
                    .map(|&i| {
                        let CompKind::Return(Val::Thunk(node)) = &take(i).item else {
                            unreachable!("a block or lambda elaborates to Return(Thunk(_))")
                        };
                        (name(i), Arc::clone(node.shape()))
                    })
                    .collect(),
            );
            bindings.extend(component.iter().enumerate().map(|(index, &i)| {
                let span = defs[i].value.span;
                let rec = Spanned::with_span(
                    span,
                    CompKind::Rec {
                        group: Arc::clone(&group),
                        index,
                    },
                );
                let comp = Spanned::with_span(span, CompKind::Return(Val::thunk(Arc::new(rec))));
                (span, name(i), comp)
            }));
        }
        bindings
    }

    /// One top-level phrase (depth 0): a `let` becomes a `Define`,
    /// anything else a `Run`.
    pub(super) fn toplevel_phrase(&mut self, stmt: &Stmt<'s>) -> Spanned<Phrase<()>> {
        let (pattern, comp) = self.pattern_and_comp(stmt);
        let comp = Arc::new(comp);
        let phrase = match pattern {
            Some(pattern) => Phrase::Define {
                pattern: Arc::new(pattern),
                comp,
                schemes: (),
            },
            None => Phrase::Run(comp),
        };
        Spanned::with_span(stmt.span, phrase)
    }

    /// Right-nest statements into `Bind` and `Seq`; a trailing `let` returns `Unit`.
    pub(super) fn stmts_nested(&mut self, stmts: &[Stmt<'s>]) -> Comp {
        self.refuse_dropped_texts(stmts);
        let mut units = Vec::new();
        let parts = group::parts(stmts);
        for (k, part) in parts.iter().enumerate() {
            match part {
                group::Part::Stmt(stmt) => {
                    let (pattern, comp) = self.pattern_and_comp(stmt);
                    units.push((stmt.span, pattern, comp));
                }
                group::Part::Stretch(defs) => {
                    let bindings = self.elab_stretch(defs, &parts[k + 1..]);
                    units.extend(
                        (bindings.into_iter())
                            .map(|(span, name, rhs)| (span, Some(Pattern::Name(name)), rhs)),
                    );
                }
            }
        }
        let mut rest: Option<Comp> = None;
        for (span, pattern, comp) in units.into_iter().rev() {
            let unit = || Spanned::with_span(span, CompKind::Return(Val::Unit));
            rest = Some(match (pattern, rest) {
                // The last statement is the block's value.
                (None, None) => comp,
                (None, Some(rest)) => {
                    let (first, rest) = (Arc::new(comp), Arc::new(rest));
                    Spanned::with_span(span, CompKind::Seq { first, rest })
                }
                (Some(pattern), rest) => {
                    let rest = rest.unwrap_or_else(unit);
                    Spanned::with_span(span, CompKind::bind(pattern, comp, rest))
                }
            });
        }
        rest.unwrap_or_else(|| comp!(self, CompKind::Return(Val::Unit)))
    }

    /// One statement: its computation, and what binds the result if it is a
    /// `let`. The pattern's names enter scope only after the RHS is elaborated.
    fn pattern_and_comp(&mut self, stmt: &Stmt<'s>) -> (Option<Pattern>, Comp) {
        self.with_span(stmt.span, |this| match &stmt.item {
            Ast::Let { pattern, value } => {
                let rhs = this.elab_let_rhs(value);
                this.bind_pattern(pattern);
                (Some(pattern.item.clone()), rhs)
            }
            other => (None, this.stmt(other)),
        })
    }
}
