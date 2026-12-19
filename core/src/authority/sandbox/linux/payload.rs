//! Payload process IDs in the host namespace, for denial reporting.

use crate::site::{Silent, site};
use std::collections::HashSet;

/// The monitor's descendants as seen by the host, excluding the monitor itself.
pub(crate) fn pids(monitor: u32) -> HashSet<u32> {
    let mut seen = HashSet::new();
    let mut frontier = vec![monitor];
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
        Silent::WrapperDescendants,
        std::fs::read_dir(format!("/proc/{pid}/task"))
    ) else {
        return Vec::new();
    };
    tasks
        .flatten()
        .filter_map(|task| {
            site!(
                Silent::WrapperDescendants,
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
