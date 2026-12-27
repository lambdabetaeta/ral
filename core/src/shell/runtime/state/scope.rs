//! Persistent handler and lexical binding operations.

use super::Shell;
use crate::shell::runtime::visible;
use crate::shell::runtime::{Binding, Env, HandlerFrame, HandlerLookup, Value};
use crate::syntax::Name;
use crate::ty::Scheme;
use std::sync::Arc;

impl Shell {
    /// Install `thunk` as the persistent handler for `name`, replacing any existing one.
    /// The frame survives scope exit until removed or replaced. The caller
    /// supplies a thunk or builtin of the handler map's arm type.
    ///
    /// # Panics
    /// If an evaluator machine is running.
    pub fn install_handler(&mut self, name: String, thunk: Value) {
        self.remove_handler(&name);
        let frame = HandlerFrame::Persistent((name, thunk));
        self.dynamic_env.handlers.push(frame);
    }

    /// Bind `name` to `value` with its host-declared closed scheme.
    /// The host must supply the scheme that describes `value`.
    pub fn set_var(&mut self, name: Name, value: Value, scheme: Arc<Scheme>) {
        self.env.bind(
            name,
            Binding {
                value,
                scheme: Some(scheme),
            },
        );
    }

    /// Record a session definition: start or renew a non-baseline lease and,
    /// when armed, queue a notice if the value meets the shallow-size threshold.
    pub(crate) fn note_define(&mut self, name: &str, binding: &Binding) {
        self.session.bindings.note_install(name);
        if let Some(lease) = self.session.bindings.lease() {
            let bytes = binding.value.shallow_size() as u64;
            if bytes >= lease.large_binding_bytes {
                self.session
                    .bindings
                    .queue_large_binding_notice(name.to_string(), bytes);
            }
        }
    }

    /// Look up `name` in lexical scope, then the prelude and natives.
    pub fn scope_lookup(&self, name: &str) -> Option<&Value> {
        crate::shell::runtime::lookup(name, &self.env, self.sig())
    }

    /// Every lexical binding across the whole scope chain, innermost
    /// shadowing outermost.
    pub fn bindings(&self) -> Vec<(String, Value)> {
        visible(&self.env, self.sig())
            .map(|(name, bound)| (name.to_owned(), bound.value.clone()))
            .collect()
    }

    /// The largest shallow byte estimate among visible bindings, by reference.
    pub(crate) fn largest_binding_shallow_size(&self) -> usize {
        let sizes = visible(&self.env, self.sig()).map(|(_, bound)| bound.value.shallow_size());
        sizes.max().unwrap_or(0)
    }

    /// Every scoped and persistent handler name, innermost first: a shadowed
    /// one appears once per frame that binds it.
    pub fn handler_names(&self) -> impl Iterator<Item = &str> {
        let frames = self.dynamic_env.handlers.iter().rev();
        frames.flat_map(|frame| frame.arms().iter().map(|(name, _)| name.as_str()))
    }

    /// The next run's check seed, read off the live session: every scope
    /// binding with its installed scheme, plus installed handler names.
    pub fn session_schemes(&self) -> crate::typecheck::SessionSchemes {
        self.schemes_over(&self.env)
    }

    /// What a source over `env` is checked against: `env`'s bindings, then
    /// Σ's prelude, each with its scheme, beside the handlers in force. `env`
    /// is the session's or empty.
    pub(crate) fn schemes_over(&self, env: &Env) -> crate::typecheck::SessionSchemes {
        crate::typecheck::SessionSchemes {
            bindings: visible(env, self.sig())
                .map(|(name, bound)| {
                    let scheme = (bound.scheme.as_ref())
                        .expect("a session binding carries its checker's scheme");
                    (name.into(), Arc::clone(scheme))
                })
                .collect(),
            handled: self.handler_names().map(str::to_owned).collect(),
            builtins: self.session.runtime.builtins.manifest().clone(),
        }
    }

    /// Remove the persistent handler for `name`, reporting whether it was present.
    ///
    /// # Panics
    /// If an evaluator machine is running.
    pub fn remove_handler(&mut self, name: &str) -> bool {
        self.assert_handler_edits_allowed();
        let frames = &mut self.dynamic_env.handlers;
        let found = frames.iter().rposition(|f| f.is_persistent_for(name));
        found.map(|at| frames.remove(at)).is_some()
    }

    fn assert_handler_edits_allowed(&self) {
        assert!(
            self.local.machine_depth == 0,
            "cannot install or remove persistent handlers while an evaluator machine is running"
        );
    }

    /// True if a persistent handler frame is installed for `name`.
    /// Scoped `within` frames do not count, even with the same shape.
    pub fn has_handler(&self, name: &str) -> bool {
        self.dynamic_env
            .handlers
            .iter()
            .any(|f| f.is_persistent_for(name))
    }

    /// Search innermost first, trying each frame's named arm before its
    /// catch-all, then the argv builtins. A catch-all skips an argv builtin.
    pub(crate) fn lookup_handler(&self, name: &str) -> Option<HandlerLookup> {
        let builtin = self.session.runtime.builtins.argv(name);
        let frames = self.dynamic_env.handlers.iter().rev();
        let arm = frames.enumerate().find_map(|(hidden, frame)| {
            let named = frame.arms().iter().find(|(bound, _)| bound == name);
            let thunk = match (named, builtin) {
                (Some((_, thunk)), _) => thunk,
                (None, None) => frame.catch_all()?,
                (None, Some(_)) => return None,
            };
            Some(HandlerLookup::Arm {
                thunk: thunk.clone(),
                catch_all: named.is_none(),
                depth: hidden + 1,
            })
        });
        arm.or_else(|| builtin.cloned().map(HandlerLookup::ArgvBuiltin))
    }
}
