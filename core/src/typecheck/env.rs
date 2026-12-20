//! Lexical typing environment.

use super::unify::SchemeId;
use crate::syntax::Name;
use crate::ty::Scheme;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// What a binding was made of, beyond its scheme.
pub(super) enum BindingOrigin {
    Plain,
    /// Seeded from an earlier unit's stored scheme.
    Residual(Arc<Scheme>),
    /// A recursive group's member, while the group is checked.
    Recursive,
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

    pub(super) fn is_recursive_binding(&self, name: &str) -> bool {
        matches!(self.lookup(name), Some((_, BindingOrigin::Recursive)))
    }

    /// The callee of the call the innermost binding of `name` was made of.
    pub(super) fn lookup_called(&self, name: &str) -> Option<&str> {
        match self.lookup(name) {
            Some((_, BindingOrigin::Called(callee))) => Some(callee),
            _ => None,
        }
    }

    pub(super) fn binding_names(&self) -> impl Iterator<Item = &str> {
        self.scopes
            .iter()
            .flat_map(|scope| scope.bindings.keys().map(AsRef::as_ref))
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

    pub(super) fn bind_recursive(&mut self, name: Name, scheme: SchemeId) {
        self.bind_with(name, scheme, BindingOrigin::Recursive);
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

    #[test]
    fn recursive_binding_provenance_respects_shadowing_rebinding_and_scope_exit() {
        let mut u = super::super::Unifier::new();
        let s = |u: &mut super::super::Unifier| {
            let t = u.fresh_ty();
            u.monomorphic(t)
        };
        let mut env = TyEnv::new();
        env.bind_recursive("f".into(), s(&mut u));
        env.bind("g".into(), s(&mut u));
        assert!(env.is_recursive_binding("f"));
        assert!(!env.is_recursive_binding("g"));
        env.push();
        env.bind("f".into(), s(&mut u));
        assert!(!env.is_recursive_binding("f"));
        env.pop();
        assert!(env.is_recursive_binding("f"));
        env.bind("f".into(), s(&mut u));
        assert!(!env.is_recursive_binding("f"));
    }
}
