//! Persistent handler and lexical binding operations.

use super::Shell;
use crate::shell::runtime::visible;
use crate::shell::runtime::{Binding, Env, Error, FrameHandle, HandlerEntry, Value};
use crate::syntax::Name;
use crate::ty::Scheme;
use std::sync::Arc;

impl Shell {
    /// Install `thunk` as the persistent handler for `name`, replacing any existing one.
    /// The frame survives scope exit until removed or replaced. The caller
    /// supplies a block of the handler map's arm type.
    ///
    /// # Errors
    /// As [`HandlerEntry::vet`].
    ///
    /// # Panics
    /// If the thunk passes validation while an evaluator machine is running.
    pub fn install_handler(&mut self, name: String, thunk: Value) -> Result<FrameHandle, Error> {
        HandlerEntry::vet(name, thunk).map(|entry| self.commit_handler(entry))
    }

    /// The committing half: replace any persistent handler of the same name.
    ///
    /// # Panics
    /// If an evaluator machine is running.
    pub fn commit_handler(&mut self, entry: HandlerEntry) -> FrameHandle {
        self.assert_handler_edits_allowed();
        self.dynamic_env.handlers.remove_handler(&entry.name);
        self.dynamic_env.handlers.push_handler(vec![entry])
    }

    /// Remove the handler frame [`Self::install_handler`] minted, reporting whether
    /// it was still there: a frame the user replaced has a new handle.
    ///
    /// # Panics
    /// If an evaluator machine is running.
    pub fn remove_handler_frame(&mut self, handle: FrameHandle) -> bool {
        self.assert_handler_edits_allowed();
        self.dynamic_env.handlers.remove_by_handle(handle).is_some()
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

    /// Every scoped and persistent handler name, for tab completion.
    /// The handler-stack counterpart of
    /// [`Self::builtin_names`].
    pub fn handler_names(&self) -> impl Iterator<Item = &str> {
        self.dynamic_env.handlers.entries().map(|e| e.name.as_ref())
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
            handled: self.dynamic_env.handlers.handled_names(),
            builtins: self.session.runtime.builtins.manifest().clone(),
        }
    }

    /// Remove the persistent handler for `name`, reporting whether it was present.
    ///
    /// # Panics
    /// If an evaluator machine is running.
    pub fn remove_handler(&mut self, name: &str) -> bool {
        self.assert_handler_edits_allowed();
        self.dynamic_env.handlers.remove_handler(name).is_some()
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
            .any(|f| f.is_handler_for(name))
    }

    pub(crate) fn lookup_handler(
        &self,
        name: &str,
    ) -> Option<crate::shell::runtime::HandlerLookup> {
        self.dynamic_env.handlers.lookup(name)
    }
}
