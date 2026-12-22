//! [`Env`], the finite map a thunk captures.

use super::Value;
use crate::ir::Occ;
use crate::syntax::Name;
use crate::ty::Scheme;
use either::Either;
use rustc_hash::FxBuildHasher;
use std::sync::Arc;
use triomphe::ThinArc;

/// A value and its scheme are installed together.
#[derive(Debug, Clone)]
pub struct Binding {
    pub value: Value,
    pub(crate) scheme: Option<Arc<Scheme>>,
}

type LargeMap =
    imbl::GenericHashMap<Name, Binding, FxBuildHasher, imbl::shared_ptr::DefaultSharedPtr>;
const SMALL: usize = 8;

#[derive(Debug, Clone)]
enum Entries {
    Empty,
    /// Sorted by name, distinct, one allocation, length in the header.
    Small(ThinArc<(), (Name, Binding)>),
    Large(Arc<LargeMap>),
}
impl Entries {
    fn parts(&self) -> Either<&[(Name, Binding)], &LargeMap> {
        match self {
            Self::Empty => Either::Left(&[]),
            Self::Small(entries) => Either::Left(&entries.slice),
            Self::Large(entries) => Either::Right(entries),
        }
    }
}
fn small_or_large(entries: Vec<(Name, Binding)>) -> Entries {
    if entries.is_empty() {
        Entries::Empty
    } else if entries.len() > SMALL {
        Entries::Large(Arc::new(entries.into_iter().collect()))
    } else {
        Entries::Small(ThinArc::from_header_and_iter((), entries.into_iter()))
    }
}

/// ρ alone; Σ's fallback is `shell::runtime::lookup`.
#[derive(Debug, Clone)]
pub struct Env(Entries);
const _: () = assert!(std::mem::size_of::<Env>() <= 16, "Env must fit in 16 bytes");

impl Env {
    pub const EMPTY: Self = Self(Entries::Empty);
    pub fn new() -> Self {
        Self::EMPTY
    }

    /// The allocation's identity while it lives; `None` for ∅.
    pub(crate) fn addr(&self) -> Option<std::num::NonZeroUsize> {
        let addr = match &self.0 {
            Entries::Empty => return None,
            Entries::Small(entries) => entries.slice.as_ptr().addr(),
            Entries::Large(entries) => Arc::as_ptr(entries).addr(),
        };
        std::num::NonZeroUsize::new(addr)
    }
    /// Refused with the first name bound twice.
    pub(crate) fn from_bindings(bindings: Vec<(Name, Binding)>) -> Result<Self, Name> {
        let mut seen = std::collections::HashSet::with_capacity(bindings.len());
        for (name, _) in &bindings {
            if !seen.insert(name) {
                return Err(name.clone());
            }
        }
        let mut bindings = bindings;
        bindings.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        Ok(Self(small_or_large(bindings)))
    }

    pub(crate) fn len(&self) -> usize {
        match self.0.parts() {
            Either::Left(entries) => entries.len(),
            Either::Right(entries) => entries.len(),
        }
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.binding(name).map(|b| &b.value)
    }
    pub(crate) fn binding(&self, name: &str) -> Option<&Binding> {
        match self.0.parts() {
            Either::Left(entries) => entries
                .binary_search_by(|(n, _)| n.as_ref().cmp(name))
                .ok()
                .map(|i| &entries[i].1),
            Either::Right(entries) => entries.get(name),
        }
    }
    pub(crate) fn bind(&mut self, name: Name, binding: Binding) {
        if let Either::Left(a) = self.0.parts() {
            let (i, j) = match a.binary_search_by(|(n, _)| n.as_ref().cmp(name.as_ref())) {
                Ok(i) => (i, i + 1),
                Err(i) => (i, i),
            };
            if a.len() - (j - i) < SMALL {
                let len = a[..i].len() + 1 + a[j..].len();
                let mut entries = a[..i]
                    .iter()
                    .cloned()
                    .chain(std::iter::once((name, binding)))
                    .chain(a[j..].iter().cloned());
                // ThinArc requires ExactSizeIterator; Chain has only a size hint.
                self.0 = Entries::Small(ThinArc::from_header_and_iter(
                    (),
                    (0..len).map(|_| {
                        entries
                            .next()
                            .expect("the binding splice has its computed length")
                    }),
                ));
                return;
            }
        }
        self.extend(std::iter::once((name, binding)));
    }
    /// A later entry shadows an earlier one, in this call or already in ρ.
    pub(crate) fn extend(&mut self, entries: impl ExactSizeIterator<Item = (Name, Binding)>) {
        if entries.len() == 0 {
            return;
        }
        match self.0.parts() {
            Either::Left(a) => {
                let mut merged = Vec::with_capacity(a.len() + entries.len());
                merged.extend(a.iter().cloned());
                for (name, binding) in entries {
                    match merged.binary_search_by(|(n, _)| n.as_ref().cmp(name.as_ref())) {
                        Ok(i) => merged[i] = (name, binding),
                        Err(i) => merged.insert(i, (name, binding)),
                    }
                }
                self.0 = small_or_large(merged);
            }
            Either::Right(_) => {
                let Entries::Large(map) = &mut self.0 else {
                    unreachable!("large entries")
                };
                let map = Arc::make_mut(map);
                for (name, binding) in entries {
                    map.insert(name, binding);
                }
            }
        }
    }
    pub(crate) fn unset(&mut self, name: &str) -> Option<Value> {
        match self.0.parts() {
            Either::Left(a) => {
                let i = a.binary_search_by(|(n, _)| n.as_ref().cmp(name)).ok()?;
                let mut kept = a.to_vec();
                let (_, binding) = kept.remove(i);
                self.0 = small_or_large(kept);
                Some(binding.value)
            }
            Either::Right(_) => {
                let Entries::Large(map) = &mut self.0 else {
                    unreachable!("large entries")
                };
                let map = Arc::make_mut(map);
                let value = map.remove(name)?.value;
                if map.is_empty() {
                    self.0 = Entries::Empty;
                }
                Some(value)
            }
        }
    }
    /// Restriction is the identity when it drops no binding.
    pub(crate) fn restrict(&self, occ: &Occ) -> Self {
        if occ.len() >= self.len() && self.names().all(|name| occ.contains(name)) {
            return self.clone();
        }
        let hits = occ
            .names()
            .filter_map(|n| self.binding(n).map(|b| (n.clone(), b.clone())))
            .collect();
        Self(small_or_large(hits))
    }
    pub(crate) fn names(&self) -> impl Iterator<Item = &Name> {
        self.iter().map(|(name, _)| name)
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Name, &Binding)> {
        match self.0.parts() {
            Either::Left(entries) => {
                Either::Left(entries.iter().map(|(name, binding)| (name, binding)))
            }
            Either::Right(entries) => Either::Right(entries.iter()),
        }
    }
    /// Whether both are one allocation (or both ∅).
    #[cfg(test)]
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Entries::Empty, Entries::Empty) => true,
            (Entries::Small(a), Entries::Small(b)) => {
                std::ptr::eq(&raw const a.slice, &raw const b.slice)
            }
            (Entries::Large(a), Entries::Large(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
impl Default for Env {
    fn default() -> Self {
        Self::EMPTY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::test_occ;

    fn binding(n: usize) -> Binding {
        Binding {
            value: Value::int(n.try_into().unwrap()),
            scheme: None,
        }
    }

    fn pairs(count: usize) -> Vec<(Name, Binding)> {
        (0..count)
            .rev()
            .map(|n| (format!("k{n:02}").into(), binding(n)))
            .collect()
    }

    /// Small or large, an environment holds what was bound, last bound first,
    /// and shares what it can with what it came from.
    #[test]
    fn an_env_of_any_size_holds_what_it_is_given() {
        for count in [0, 1, SMALL, SMALL + 1, SMALL * 4] {
            let given = pairs(count);
            let env = Env::from_bindings(given.clone()).unwrap();
            let mut extended = Env::EMPTY;
            extended.extend(given.clone().into_iter());
            assert_eq!((env.len(), extended.len()), (count, count));
            assert_eq!(env.addr().is_none(), count == 0);
            for (name, binding) in &given {
                assert_eq!(env.get(name), Some(&binding.value));
                assert_eq!(extended.get(name), Some(&binding.value));
            }
            assert_eq!(env.get("absent"), None);

            let mut grown = env.clone();
            assert_eq!(grown.addr(), env.addr());
            grown.bind("k00".into(), binding(99));
            assert_eq!(grown.get("k00"), Some(&Value::int(99)));
            assert_eq!(env.get("k00").is_some(), count > 0);
            assert_ne!(env.get("k00"), grown.get("k00"));

            for (name, _) in &given {
                assert!(extended.unset(name).is_some());
            }
            assert!(extended.is_empty() && extended.addr().is_none());
        }
    }

    #[test]
    fn from_bindings_refuses_the_first_duplicate() {
        for count in [1, SMALL + 1] {
            let mut given = pairs(count);
            let first = given[0].0.clone();
            given.push((first.clone(), binding(0)));
            given.extend([("later".into(), binding(0)), ("later".into(), binding(0))]);
            assert_eq!(Env::from_bindings(given).unwrap_err(), first);
        }
    }

    #[test]
    fn restrict_is_the_identity_when_it_drops_nothing() {
        for count in [2, SMALL + 1] {
            let env = Env::from_bindings(pairs(count)).unwrap();
            let all: Vec<_> = env.names().map(AsRef::as_ref).chain(["absent"]).collect();
            assert!(env.restrict(&test_occ(&all)).ptr_eq(&env));
            let narrowed = env.restrict(&test_occ(&["k01", "absent"]));
            assert_eq!(
                narrowed.names().map(AsRef::as_ref).collect::<Vec<&str>>(),
                ["k01"]
            );
            assert!(env.restrict(&test_occ(&[])).ptr_eq(&Env::EMPTY));
        }
    }
}
