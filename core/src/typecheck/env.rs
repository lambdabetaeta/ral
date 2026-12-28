//! Lexical typing environment.

use super::unify::{SchemeId, TyId};
use crate::ir::Comp;
use crate::syntax::Name;
use crate::ty::Scheme;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// What a binding was made of, beyond its scheme.
pub(super) enum BindingOrigin {
    Plain,
    /// Seeded from an earlier unit's stored scheme.
    Residual(Arc<Scheme>),
    /// A recursive group's member, while the group is checked, and the type of
    /// what it returns where its text shows that it does.
    Recursive(Arc<Comp>, Option<TyId>),
    /// Bound by `let` to what calling this head returned.
    Called(String),
}

#[derive(Default)]
struct NameScope {
    bindings: HashMap<Name, (SchemeId, BindingOrigin)>,
    handled: HashSet<String>,
}

pub(super) struct TyEnv {
    scopes: Vec<NameScope>,
}

impl Default for TyEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl TyEnv {
    pub(super) fn new() -> Self {
        Self {
            scopes: vec![NameScope::default()],
        }
    }

    fn lookup(&self, name: &str) -> Option<(SchemeId, &BindingOrigin)> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.bindings.get(name))
            .map(|(scheme, origin)| (*scheme, origin))
    }

    pub(super) fn lookup_scheme(&self, name: &str) -> Option<SchemeId> {
        self.lookup(name).map(|(scheme, _)| scheme)
    }

    pub(super) fn lookup_residual(&self, name: &str) -> Option<(SchemeId, Option<Arc<Scheme>>)> {
        self.lookup(name).map(|(scheme, origin)| match origin {
            BindingOrigin::Residual(closed) => (scheme, Some(Arc::clone(closed))),
            _ => (scheme, None),
        })
    }

    /// `name`'s definition and result, if it is a member of a group in checking.
    pub(super) fn member(&self, name: &str) -> Option<(&Comp, Option<TyId>)> {
        match self.lookup(name) {
            Some((_, BindingOrigin::Recursive(member, result))) => Some((member, *result)),
            _ => None,
        }
    }

    /// The members of the groups in checking whose text shows that they return.
    pub(super) fn returning(&self) -> impl Iterator<Item = (&Name, &Comp, TyId)> {
        (self.scopes.iter())
            .flat_map(|scope| &scope.bindings)
            .filter_map(|(name, (_, origin))| match origin {
                BindingOrigin::Recursive(member, Some(result)) => Some((name, &**member, *result)),
                _ => None,
            })
    }

    /// The callee of the call the innermost binding of `name` was made of.
    pub(super) fn lookup_called(&self, name: &str) -> Option<&str> {
        match self.lookup(name) {
            Some((_, BindingOrigin::Called(callee))) => Some(callee),
            _ => None,
        }
    }

    /// The names in scope that source text can spell.
    pub(super) fn binding_names(&self) -> impl Iterator<Item = &str> {
        self.scopes
            .iter()
            .flat_map(|scope| scope.bindings.keys().map(AsRef::as_ref))
            .filter(|name| !crate::ir::is_synthetic(name))
    }

    pub(super) fn is_handled(&self, name: &str) -> bool {
        self.scopes.iter().any(|scope| scope.handled.contains(name))
    }

    /// Opened and closed only by `Generator::scope`.
    pub(super) fn push(&mut self) {
        self.scopes.push(NameScope::default());
    }

    pub(super) fn pop(&mut self) {
        self.scopes.pop();
    }

    fn bind_with(&mut self, name: Name, scheme: SchemeId, origin: BindingOrigin) {
        self.scopes
            .last_mut()
            .unwrap()
            .bindings
            .insert(name, (scheme, origin));
    }

    pub(super) fn bind(&mut self, name: Name, scheme: SchemeId) {
        self.bind_with(name, scheme, BindingOrigin::Plain);
    }

    pub(super) fn bind_seeded(
        &mut self,
        name: Name,
        scheme: SchemeId,
        residual: Option<Arc<Scheme>>,
    ) {
        let origin = residual.map_or(BindingOrigin::Plain, BindingOrigin::Residual);
        self.bind_with(name, scheme, origin);
    }

    pub(super) fn bind_recursive(
        &mut self,
        name: Name,
        scheme: SchemeId,
        member: Arc<Comp>,
        result: Option<TyId>,
    ) {
        self.bind_with(name, scheme, BindingOrigin::Recursive(member, result));
    }

    /// Note that the binding of `name` in the innermost scope is what `callee`
    /// returned.
    pub(super) fn note_called(&mut self, name: &str, callee: String) {
        if let Some((_, origin)) = self.scopes.last_mut().unwrap().bindings.get_mut(name) {
            *origin = BindingOrigin::Called(callee);
        }
    }

    pub(super) fn bind_handler(&mut self, name: String) {
        self.scopes.last_mut().unwrap().handled.insert(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{CompKind, Val};

    #[test]
    fn a_member_is_known_until_it_is_shadowed_rebound_or_out_of_scope() {
        let mut u = super::super::Unifier::new();
        let mut scheme = || {
            let ty = u.fresh_ty();
            u.monomorphic(ty)
        };
        let member = Arc::new(Comp::synthetic(CompKind::Return(Val::Unit)));
        let mut env = TyEnv::new();
        env.bind_recursive("f".into(), scheme(), member, None);
        env.bind("g".into(), scheme());
        assert!(env.member("f").is_some());
        assert!(env.member("g").is_none());
        env.push();
        env.bind("f".into(), scheme());
        assert!(env.member("f").is_none());
        env.pop();
        assert!(env.member("f").is_some());
        env.bind("f".into(), scheme());
        assert!(env.member("f").is_none());
    }
}
