//! Children remain owned until their threads have joined.

use crate::bus::{AgentAddress, WORKER_PANIC_PREFIX, panic_msg};
use crate::record::AgentId;
use std::thread::JoinHandle;

#[derive(Default)]
pub(crate) struct Nursery(Vec<(AgentAddress, Option<Joined<Teardown>>)>);
impl Nursery {
    pub(crate) fn children(&self) -> impl Iterator<Item = &AgentAddress> {
        self.0.iter().map(|(address, _)| address)
    }

    pub(crate) fn adopt(&mut self, address: AgentAddress, thread: Joined<Teardown>) {
        self.0.push((address, Some(thread)));
    }

    pub(crate) fn retain(&mut self, address: AgentAddress) {
        self.0.push((address, None));
    }

    pub(crate) fn contains(&self, id: AgentId) -> bool {
        self.0.iter().any(|(address, _)| address.id() == id)
    }

    pub(crate) fn named(&self, name: &str) -> Option<&AgentAddress> {
        self.0
            .iter()
            .rev()
            .find_map(|(address, _)| (address.name() == name).then_some(address))
    }

    pub(crate) fn holds(&self, id: AgentId) -> bool {
        self.0
            .iter()
            .any(|(handle, thread)| handle.id() == id && thread.is_some())
    }

    pub(crate) fn join(&mut self, id: AgentId) -> Vec<String> {
        let Some(thread) = self
            .0
            .iter_mut()
            .find(|(handle, _)| handle.id() == id)
            .and_then(|(_, thread)| thread.take())
        else {
            return Vec::new();
        };
        Teardown::from_join(thread.join()).failures
    }

    pub(super) fn unjoined_names(&self) -> Vec<String> {
        self.unjoined()
            .map(|address| address.name().to_owned())
            .collect()
    }

    fn unjoined(&self) -> impl Iterator<Item = &AgentAddress> {
        self.0
            .iter()
            .filter_map(|(handle, thread)| thread.is_some().then_some(handle))
    }

    /// An unjoined helper owes a report or has unreadable debt.
    pub(crate) fn owing(&self) -> bool {
        self.unjoined().any(AgentAddress::owes)
    }

    pub(crate) fn join_all(&mut self) -> Vec<String> {
        self.0
            .iter_mut()
            .filter_map(|(_, thread)| thread.take())
            .flat_map(|thread| Teardown::from_join(thread.join()).failures)
            .collect()
    }
}

#[must_use]
pub(crate) struct Joined<T>(Option<JoinHandle<T>>);
impl<T> Joined<T> {
    pub(crate) fn new(thread: JoinHandle<T>) -> Self {
        Self(Some(thread))
    }

    pub(crate) fn join(mut self) -> std::thread::Result<T> {
        self.0.take().expect("a thread is joined once").join()
    }
}
impl<T> Drop for Joined<T> {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) struct Teardown {
    pub(crate) failures: Vec<String>,
}

impl Teardown {
    pub(crate) fn from_join(result: std::thread::Result<Self>) -> Self {
        result.unwrap_or_else(|payload| Self {
            failures: vec![format!("{WORKER_PANIC_PREFIX}{}", panic_msg(&payload))],
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
