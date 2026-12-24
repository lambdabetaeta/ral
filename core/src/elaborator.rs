//! Elaboration: surface AST into the call-by-push-value IR of [`crate::ir`].
//!
//! In value positions, computations are hoisted into `Bind`s with fresh
//! temporaries. Branches and pipeline stages keep their hoists inside their
//! own computations.
//!
//! A lexically bound bare head is forced and applied; an unbound bare head
//! lowers to `Exec`.

use crate::ir::{
    CaseArm, CommandName, CommandWord, Comp, CompKind, Exec, GroupNode, MapEntryV, Module, Phrase,
    Unchecked, Val, ValListElem, synthetic,
};
use crate::path::Abbrev;
use crate::source::Span;
use crate::source::Spanned;
use crate::source::WithSpan;
use crate::syntax::ast::{
    self, Ast, Head, IfBranch, ListElem, MapEntry, RecordEntry, ScopeAst, Stmt, Word, WordLiteral,
};
use crate::syntax::{Name, Pattern, Redirects, Written};
pub use error::{ElaborateError, ElaborateErrorKind, Idle};
use group::Def;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// The path of a `use`, as written.
#[derive(Debug, Clone, Copy)]
pub enum UsePath<'a> {
    Text(&'a str),
    Abbrev(&'a Abbrev),
}

/// Links the module a written `use` path names. `at` is the path's span;
/// `script` is the containing file, if any.
pub type Loader<'a, E> =
    &'a mut (dyn FnMut(Span, UsePath<'_>, Option<&Path>) -> Result<Arc<Module>, E> + Send);

/// Why [`elaborate`] produced no phrases.
#[derive(Debug, Clone)]
pub enum Refusal<E> {
    /// The elaborator's own errors: never empty, in source order.
    Static(Vec<ElaborateError>),
    /// The module loader refused a written `use` path at `at`.
    Use { at: Span, refusal: E },
}

/// State threaded through the elaboration pass.
struct Elaborator<'a, E> {
    /// Fresh-name counter for `gensym`.
    counter: usize,
    /// Bound names, innermost last; the base frame holds the caller's bindings,
    /// the one above it the top-level statements' own.
    lexical_scopes: Vec<HashSet<Name>>,
    /// The stretches being elaborated, innermost last.
    stretches: Vec<StretchGraph>,
    /// Attached to every emitted `Comp`; narrowed and restored by `with_span`,
    /// which every traversal that knows a tighter byte range wraps its body in.
    current_span: Option<Span>,
    /// Native self-location, both the module anchor and `$SCRIPT`'s source.
    script: Option<&'a Path>,
    loader: Loader<'a, E>,
    /// Every error so far, in order of elaboration.
    errors: Vec<ElaborateError>,
    /// The loader's refusal, and the path it was for.
    failed_use: Option<(Span, E)>,
}

/// A stretch under elaboration (SPEC §5.7): the references that resolve to
/// its members are the edges of its dependency graph.
struct StretchGraph {
    /// The frame of `lexical_scopes` the stretch binds into.
    frame: usize,
    /// Each member's index, by name.
    members: HashMap<Name, usize>,
    /// The member being elaborated.
    current: usize,
    /// `edges[i]`: the members member `i` refers to.
    edges: Vec<Vec<usize>>,
    /// The names that block definitions further down the list, past the
    /// stretch, define.
    later: HashSet<Name>,
}

/// Wrap a `CompKind` using the elaborator's current span.
macro_rules! comp {
    ($self:expr, $kind:expr) => {
        Spanned::with_span($self.current_span, $kind)
    };
}

impl<E> WithSpan for Elaborator<'_, E> {
    fn span_slot(&mut self) -> &mut Option<Span> {
        &mut self.current_span
    }
}

impl<'a, 's, E> Elaborator<'a, E> {
    /// `bindings` are names already live in the caller (REPL definitions, say);
    /// `script` is the file the source was read from, if any.
    fn new_with_bindings(
        bindings: impl IntoIterator<Item = Name>,
        script: Option<&'a Path>,
        loader: Loader<'a, E>,
    ) -> Self {
        Self {
            counter: 0,
            lexical_scopes: vec![bindings.into_iter().collect(), HashSet::new()],
            stretches: Vec::new(),
            current_span: None,
            script,
            loader,
            errors: Vec::new(),
            failed_use: None,
        }
    }

    /// Elaborate `$name`. `$SCRIPT` is a literal fixed by the source file.
    fn variable_val(&mut self, name: &str) -> Val {
        if name != "SCRIPT" {
            self.refer(name);
            return Val::Variable(name.into());
        }
        if let Some(s) = &self.script {
            return Val::String(crate::path::shown(s).into());
        }
        // The refusal of a binder of `SCRIPT` answers for its uses.
        if !(self.errors.iter()).any(|error| error.item == ElaborateErrorKind::ScriptBound) {
            self.refuse(self.current_span, ElaborateErrorKind::ScriptUnavailable);
        }
        Val::Unit
    }

    /// A name for a hoisted temporary.
    fn gensym(&mut self) -> Name {
        self.counter += 1;
        synthetic("var", self.counter)
    }

    /// Record an error.  Elaboration goes on, so that a unit shows all of them.
    fn refuse(&mut self, span: Option<Span>, error: ElaborateErrorKind) {
        self.errors.push(Spanned::with_span(span, error));
    }

    /// Introduce names in the innermost scope, rejecting `SCRIPT` at the binder span.
    fn bind(&mut self, span: Option<Span>, names: impl IntoIterator<Item = Name>) {
        for name in names {
            if &*name == "SCRIPT" {
                self.refuse(span, ElaborateErrorKind::ScriptBound);
            }
            self.lexical_scopes
                .last_mut()
                .expect("lexical_scopes is initialised non-empty and never popped past 1")
                .insert(name);
        }
    }

    fn bind_pattern(&mut self, pat: &Spanned<Pattern>) {
        self.bind(pat.span, pat.item.names().into_iter().cloned());
    }

    /// Run `f` with a fresh lexical frame.
    fn with_new_scope<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved_span = self.current_span;
        self.lexical_scopes.push(HashSet::new());
        let out = f(self);
        self.lexical_scopes.pop();
        self.current_span = saved_span;
        out
    }

    fn is_bound(&self, name: &str) -> bool {
        self.lexical_scopes
            .iter()
            .rev()
            .any(|scope| scope.contains(name))
    }

    /// Note a reference to `name`: refused if a block further down the list
    /// defines it past the stretch and the body does not bind it above; an
    /// edge if it resolves to a member of the stretch under elaboration.  Each
    /// list has a frame of its own, so a frame below a stretch's is outside it.
    fn refer(&mut self, name: &str) {
        let frame = self.lexical_scopes.iter().rposition(|s| s.contains(name));
        if self
            .stretches
            .iter()
            .any(|s| s.later.contains(name) && frame.is_none_or(|f| f < s.frame))
        {
            let name = name.into();
            self.refuse(
                self.current_span,
                ElaborateErrorKind::BlockPastStatement { name },
            );
        }
        let Some(frame) = frame else {
            return;
        };
        if let Some(stretch) = self.stretches.iter_mut().rev().find(|s| s.frame == frame)
            && let Some(&member) = stretch.members.get(name)
        {
            stretch.edges[stretch.current].push(member);
        }
    }

    /// Yield the `Val` the parent consumes: `Return(v)` passes through, and
    /// anything else is bound to a fresh `%varN` pushed onto `binds`.
    fn hoist(&mut self, comp: Comp, binds: &mut Vec<(Pattern, Comp)>) -> Val {
        if let CompKind::Return(v) = comp.item {
            v
        } else {
            let name = self.gensym();
            binds.push((Pattern::Name(name.clone()), comp));
            Val::Variable(name)
        }
    }

    /// The value a bare word denotes, by the shape rules of
    /// [`WordLiteral::classify`].
    ///
    /// Eager and type-blind: a numeric-looking word meant as argv data is read
    /// as a number, and stringifies back unchanged only where its source was
    /// already canonical (`007` ⇒ `7`, `1.50` ⇒ `1.5`).
    fn word_val(&mut self, s: &str) -> Val {
        match WordLiteral::classify(s) {
            Some(WordLiteral::Bool(b)) => Val::Bool(b),
            Some(WordLiteral::Int(n)) => Val::Int(n),
            Some(WordLiteral::Float(f)) => Val::Float(f),
            Some(WordLiteral::TooLarge(shape)) => {
                let numeral = s.into();
                self.refuse(
                    self.current_span,
                    ElaborateErrorKind::NumeralTooLarge { numeral, shape },
                );
                Val::Unit
            }
            None => Val::String(s.into()),
        }
    }

    #[allow(clippy::wrong_self_convention)]
    fn to_val(&mut self, ast: &Ast<'s>, binds: &mut Vec<(Pattern, Comp)>) -> Val {
        let comp = self.elab_expr(ast, binds);
        self.hoist(comp, binds)
    }
}

/// Fold `binds` into a chain of `Comp::Bind` nodes around `inner`, the first
/// binding outermost so the chain runs in the order the hoists were pushed.
fn wrap_binds(span: Option<Span>, binds: Vec<(Pattern, Comp)>, inner: Comp) -> Comp {
    binds
        .into_iter()
        .rev()
        .fold(inner, |rest, (pattern, comp)| {
            Spanned::with_span(span, CompKind::bind(pattern, comp, rest))
        })
}

/// Whether `body`, run after `binds`, forces nothing, so that it can neither
/// read nor write.
fn forces_nothing(binds: &[(Pattern, Comp)], body: &Comp) -> bool {
    fn inert(comp: &Comp) -> bool {
        match &comp.item {
            CompKind::Return(_) | CompKind::Prim(_) | CompKind::Abbrev(_) => true,
            CompKind::If { then, else_, .. } => inert(then) && inert(else_),
            CompKind::Bind { comp, rest, .. } => inert(comp) && inert(rest),
            _ => false,
        }
    }
    binds.iter().map(|(_, comp)| comp).chain([body]).all(inert)
}

/// The text of the value a bare word denotes: `007` is `7`.
pub(crate) fn word_text(s: &str) -> Cow<'_, str> {
    match WordLiteral::classify(s) {
        Some(WordLiteral::Int(n)) => n.to_string().into(),
        Some(WordLiteral::Float(f)) => f.to_string().into(),
        Some(WordLiteral::Bool(_) | WordLiteral::TooLarge(_)) | None => s.into(),
    }
}

/// Elaborate a top-level statement sequence into unchecked phrases.
///
/// Each `let` becomes a `Define`, the members of a recursive group sharing
/// one `Rec` group, and everything else a `Run`.
///
/// The names in scope are exactly `bindings`, those live in the calling
/// environment (the prelude's and a REPL's accumulated definitions, say).
/// `script` is the file the source was read from, `None` for a virtual source;
/// shown, it is the value `$SCRIPT` resolves to. `loader` links each written
/// `use` path, anchored at the native `script` path.
///
/// # Errors
/// Every [`ElaborateError`] of the unit; failing any, a module the loader
/// refuses.
pub fn elaborate<E>(
    ast: &[Stmt<'_>],
    bindings: impl IntoIterator<Item = Name>,
    script: Option<&Path>,
    loader: Loader<'_, E>,
) -> Result<Unchecked, Refusal<E>> {
    let mut elaborator = Elaborator::new_with_bindings(bindings, script, loader);
    let mut phrases = Vec::new();
    let parts = group::parts(ast);
    for (k, part) in parts.iter().enumerate() {
        match part {
            group::Part::Stmt(stmt) => phrases.push(elaborator.toplevel_phrase(stmt)),
            group::Part::Stretch(defs) => {
                let bindings = elaborator.elab_stretch(defs, &parts[k + 1..]);
                phrases.extend(bindings.into_iter().map(|(span, name, rhs)| {
                    let define = Phrase::Define {
                        pattern: Arc::new(Pattern::Name(name)),
                        comp: Arc::new(rhs),
                        schemes: (),
                    };
                    Spanned::with_span(span, define)
                }));
            }
        }
    }
    let mut errors = elaborator.errors;
    if !errors.is_empty() {
        errors.sort_by_key(|error| error.span.map(|span| span.start));
        return Err(Refusal::Static(errors));
    }
    match elaborator.failed_use {
        Some((at, refusal)) => Err(Refusal::Use { at, refusal }),
        None => Ok(phrases),
    }
}

mod branches;
mod calls;
mod error;
mod expr;
mod group;
mod statements;

#[cfg(test)]
mod tests;
