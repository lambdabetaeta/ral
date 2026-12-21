use super::{AgentAddress, Cell, Shared};
use crate::bus::transaction::{Entered, Silent};
use crate::record::Unavailable;
use ral_core::sync::LockExt;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

pub(super) struct Guard<'a> {
    pub(super) shared: &'a Arc<Shared>,
    cell: Option<MutexGuard<'a, Cell>>,
    _entered: Entered,
    panicking: bool,
    notify: bool,
}

impl<'a> Guard<'a> {
    pub(super) fn lock(shared: &'a Arc<Shared>) -> Result<Self, Unavailable> {
        let entered = Entered::new(shared.id);
        let cell = shared.cell.lock_strict().map_err(|_| shared.poisoned())?;
        Ok(Self {
            shared,
            cell: Some(cell),
            _entered: entered,
            panicking: std::thread::panicking(),
            notify: false,
        })
    }

    pub(super) fn wait(&mut self, duration: Duration) -> Result<(), Unavailable> {
        let cell = self.cell.take().expect("only a held cell can wait");
        let waited = crate::site::site!(Silent::CellWait, &self.shared.signal => wait_timeout(cell, duration));
        let (cell, _) = waited.map_err(|_| self.shared.poisoned())?;
        self.cell = Some(cell);
        Ok(())
    }

    fn mark_compromised(&mut self) -> bool {
        if self.panicking || !std::thread::panicking() || self.cell.is_none() {
            return false;
        }
        self.panicking = true;
        true
    }
}

impl Deref for Guard<'_> {
    type Target = Cell;

    fn deref(&self) -> &Cell {
        self.cell.as_deref().expect("cell guard is held")
    }
}

impl DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Cell {
        self.notify = true;
        self.cell.as_deref_mut().expect("cell guard is held")
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if self.mark_compromised() {
            self.shared.seal_poison();
            self.shared.cancel_poison();
        }
        drop(self.cell.take());
        if self.notify {
            self.shared.notify();
        }
    }
}

pub(super) struct Guards<'a>(Vec<Guard<'a>>);

impl<'a> Guards<'a> {
    pub(super) fn lock(addresses: &'a [AgentAddress]) -> Result<Self, Unavailable> {
        debug_assert!(addresses.windows(2).all(|pair| pair[0].id() < pair[1].id()));
        let mut guards = Self(Vec::with_capacity(addresses.len()));
        for address in addresses {
            guards.0.push(Guard::lock(&address.0)?);
        }
        Ok(guards)
    }
}

impl<'a> Deref for Guards<'a> {
    type Target = [Guard<'a>];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Guards<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for Guards<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let compromised: Vec<_> = self
                .0
                .iter_mut()
                .filter_map(|guard| guard.mark_compromised().then_some(guard.shared))
                .collect();
            if let Some(first) = compromised.first() {
                first.journal.run().seal_roots(
                    compromised
                        .iter()
                        .map(|shared| (shared.root.0, shared.poison_cause())),
                );
            }
            for shared in compromised {
                shared.cancel_poison();
            }
        }
        while let Some(guard) = self.0.pop() {
            drop(guard);
        }
    }
}
