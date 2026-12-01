//! An opening walk starts alongside boot and settles before its folder is shared.

use crate::folder::manifest::{Manifest, Progress, Stop};
use crate::product::TerritoryPolicy;
use std::thread::JoinHandle;

pub(crate) struct Baseline {
    /// `None` once settled.
    walk: Option<JoinHandle<Result<Manifest, String>>>,
    /// Shared by every walk of a conversation: only an ending conversation abandons a walk.
    stop: Stop,
    product_name: &'static str,
}

impl Baseline {
    pub(crate) fn spawn(
        root: std::path::PathBuf,
        policy: TerritoryPolicy,
        product_name: &'static str,
        stop: &Stop,
        mut progress: Box<dyn FnMut(u64) + Send>,
    ) -> Self {
        let walk_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            Manifest::of_folder_via(
                &root,
                policy,
                product_name,
                &walk_stop,
                &mut progress as Progress<'_>,
            )
        });
        Self {
            walk: Some(handle),
            stop: stop.clone(),
            product_name,
        }
    }

    pub(crate) fn settle(mut self) -> Result<Manifest, String> {
        let walk = (self.walk.take()).expect("only settling or dropping takes the walk");
        let name = self.product_name;
        walk.join().unwrap_or_else(|_| {
            Err(format!(
                "{name} crashed while reading the folder, so it cannot say what changed."
            ))
        })
    }
}

impl Drop for Baseline {
    fn drop(&mut self) {
        if let Some(walk) = self.walk.take() {
            self.stop.stop();
            let _ = walk.join();
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::workshop;

    /// A stopped walk is an error; joining must not trip its stop switch.
    #[test]
    fn a_settled_baseline_hands_back_the_whole_folder() {
        let dir = workshop("baseline-settled");
        std::fs::write(dir.path().join("letter.txt"), b"dear all").expect("fixture");

        let stop = Stop::default();
        let baseline = Baseline::spawn(
            dir.path().to_path_buf(),
            TerritoryPolicy::StrictOffice,
            "Synod",
            &stop,
            Box::new(|_so_far| {}),
        );
        let manifest = baseline.settle().expect("the baseline walk succeeds");
        assert!(manifest.entries.contains_key("letter.txt"));
        assert!(!stop.is_stopped());
    }

    #[test]
    fn an_abandoned_baseline_stops_its_own_walk() {
        let dir = workshop("baseline-abandoned");
        std::fs::write(dir.path().join("letter.txt"), b"dear all").expect("fixture");

        let stop = Stop::default();
        let baseline = Baseline::spawn(
            dir.path().to_path_buf(),
            TerritoryPolicy::StrictOffice,
            "Synod",
            &stop,
            Box::new(|_so_far| {}),
        );
        drop(baseline);
        assert!(
            stop.is_stopped(),
            "dropping an unsettled baseline stops its walk"
        );
    }
}
