//! Σ: native bindings and the frozen prelude.

use super::{Binding, Env, Value, View};
use crate::ty::{Binders, Ty};
use rustc_hash::FxBuildHasher;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) type NativeMap = HashMap<String, Binding, FxBuildHasher>;
pub(crate) type PreludeMap = HashMap<String, Binding, FxBuildHasher>;

/// Native bindings and a shared baked prelude. Forks share the runtime's signature.
#[derive(Debug, Clone, Default)]
pub struct Signature {
    natives: NativeMap,
    prelude: Arc<PreludeMap>,
}

impl Signature {
    /// Σ alone: prelude first, since a prelude name shadows a native of the
    /// same spelling.
    pub(crate) fn binding(&self, name: &str) -> Option<&Binding> {
        self.prelude.get(name).or_else(|| self.natives.get(name))
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Value> {
        self.binding(name).map(|b| &b.value)
    }

    /// The native tier alone, ignoring a prelude name of the same spelling.
    pub(crate) fn native(&self, name: &str) -> Option<&Value> {
        self.natives.get(name).map(|b| &b.value)
    }

    /// The prelude [`Binding`] for `name`, with its inferred scheme.
    pub(crate) fn prelude_binding(&self, name: &str) -> Option<&Binding> {
        self.prelude.get(name)
    }

    /// Seed the native tier — a value manifest row's `Value`, or a
    /// language-given constant.  Each keeps the type its row declares; a
    /// boundary row has none.  Called only at boot, beside builtin-table
    /// installation.
    pub(crate) fn install_natives(&mut self, entries: impl IntoIterator<Item = (String, Value)>) {
        self.natives
            .extend(entries.into_iter().map(|(name, value)| {
                let scheme = match value.view() {
                    View::Builtin(entry) => {
                        (!entry.decl.is_boundary()).then(|| entry.decl.scheme().clone())
                    }
                    View::Bool(_) => Some(Binders::close(|_| Ty::bool())),
                    _ => None,
                };
                (name, Binding { value, scheme })
            }));
    }

    /// Install the shared prelude map.
    pub(crate) fn install_prelude(&mut self, prelude: Arc<PreludeMap>) {
        self.prelude = prelude;
    }
}

/// The names a session sees bound, each once: `env`'s, then the prelude's that
/// nothing shadows.
pub(crate) fn visible<'a>(
    env: &'a Env,
    sig: &'a Signature,
) -> impl Iterator<Item = (&'a str, &'a Binding)> {
    let prelude = sig.prelude.iter().map(|(name, it)| (name.as_str(), it));
    env.iter()
        .map(|(name, it)| (name.as_ref(), it))
        .chain(prelude.filter(|(name, _)| env.binding(name).is_none()))
}

/// Lookup order: lexical bindings, prelude, then natives.
pub(crate) fn lookup<'a>(name: &str, env: &'a Env, sig: &'a Signature) -> Option<&'a Value> {
    env.get(name).or_else(|| sig.get(name))
}
