//! The envelope's processes as the host numbers them.  A kernel deny line
//! carries the host pid of the process it denied, which no process inside
//! the pid namespace can name, so the chain is read from the host's `/proc`
//! while it runs.

use crate::site::{Silent, site};
use std::collections::HashSet;

/// The host pids beneath `envelope`, bwrap's monitor and ral's unreaped
/// child, that live now: its descendants are exactly the envelope's
/// processes, the pid namespace's init, the supervisor and its program (with
/// no namespace, the supervisor is the monitor's child), and whatever each
/// has forked. The monitor, which no deny-set confines, is not among them. A
/// process already gone adds nothing.
pub(crate) fn pids(envelope: u32) -> HashSet<u32> {
    let mut seen = HashSet::new();
    let mut frontier = vec![envelope];
    while let Some(pid) = frontier.pop() {
        for child in children(pid) {
            if seen.insert(child) {
                frontier.push(child);
            }
        }
    }
    seen
}

/// `pid`'s children, from each of its threads' own list.
fn children(pid: u32) -> Vec<u32> {
    let Ok(tasks) = site!(
        Silent::EnvelopeChain,
        std::fs::read_dir(format!("/proc/{pid}/task"))
    ) else {
        return Vec::new();
    };
    tasks
        .flatten()
        .filter_map(|task| {
            site!(
                Silent::EnvelopeChain,
                std::fs::read_to_string(task.path().join("children"))
            )
            .ok()
        })
        .flat_map(|list| {
            list.split_whitespace()
                .filter_map(|child| child.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect()
}
