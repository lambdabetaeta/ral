//! ρ seen together with Σ's prelude.

use super::signature::Signature;
use super::{Binding, Env, Value};

impl Env {
    /// ρ then Σ's prelude, projecting each name on first sight.
    pub(crate) fn fold_union<T>(
        &self,
        sig: &Signature,
        project: impl Fn(&Binding) -> T,
    ) -> Vec<(String, T)> {
        let mut seen = std::collections::HashSet::new();
        let mut result = Vec::with_capacity(self.len());
        for (k, b) in self.iter() {
            seen.insert(k.as_ref());
            result.push((k.to_string(), project(b)));
        }
        for name in sig.prelude_names() {
            if !seen.contains(name)
                && let Some(b) = sig.prelude_binding(name)
            {
                result.push((name.to_string(), project(b)));
            }
        }
        result
    }
    pub(crate) fn largest_shallow_size(&self, sig: &Signature) -> usize {
        let session = self.iter().map(|(_, b)| b.value.shallow_size());
        let prelude = sig
            .prelude_names()
            .filter(|name| self.binding(name).is_none())
            .filter_map(|name| sig.prelude_binding(name))
            .map(|b| b.value.shallow_size());
        session.chain(prelude).max().unwrap_or(0)
    }
    pub(crate) fn all_bindings(&self, sig: &Signature) -> Vec<(String, Value)> {
        self.fold_union(sig, |b| b.value.clone())
    }
    pub(crate) fn distinct_name_count(&self, sig: &Signature) -> usize {
        let mut seen: std::collections::HashSet<&str> = self.names().map(AsRef::as_ref).collect();
        seen.extend(sig.prelude_names());
        seen.len()
    }
}
