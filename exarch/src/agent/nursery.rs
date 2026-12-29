//! Children remain owned until their threads have joined.

use crate::bus::{AgentAddress, WORKER_PANIC_PREFIX, panic_msg};
use crate::record::AgentId;
use std::thread::JoinHandle;

#[derive(Default)]
pub(crate) struct Nursery(Vec<(AgentAddress, Option<ChildThread>)>);
impl Nursery {
    pub(crate) fn children(&self) -> impl DoubleEndedIterator<Item = &AgentAddress> {
        self.0.iter().map(|(address, _)| address)
    }

    pub(crate) fn adopt(&mut self, address: AgentAddress, thread: ChildThread) {
        self.0.push((address, Some(thread)));
    }

    pub(crate) fn retain(&mut self, address: AgentAddress) {
        self.0.push((address, None));
    }

    pub(crate) fn named(&self, name: &str) -> Option<&AgentAddress> {
        self.0
            .iter()
            .rev()
            .find_map(|(address, _)| (address.name() == name).then_some(address))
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
        thread.join()
    }

    pub(super) fn unjoined_names(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|(_, thread)| thread.is_some())
            .map(|(address, _)| address.name().to_owned())
            .collect()
    }

    pub(crate) fn join_all(&mut self) -> Vec<String> {
        self.0
            .iter_mut()
            .filter_map(|(_, thread)| thread.take())
            .flat_map(ChildThread::join)
            .collect()
    }
}

/// A thread yielding its teardown failures.
#[must_use]
pub(crate) struct ChildThread(Option<JoinHandle<Vec<String>>>);
impl ChildThread {
    pub(crate) fn new(thread: JoinHandle<Vec<String>>) -> Self {
        Self(Some(thread))
    }

    pub(crate) fn join(mut self) -> Vec<String> {
        let thread = self.0.take().expect("a thread is joined once");
        thread
            .join()
            .unwrap_or_else(|payload| vec![format!("{WORKER_PANIC_PREFIX}{}", panic_msg(&payload))])
    }
}
impl Drop for ChildThread {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
