//! An opening walk starts alongside boot and settles before its folder is shared.

use crate::folder::diff::{self, Texts};
use crate::folder::manifest::{Manifest, Progress, Stop};
use crate::product::Product;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

/// A writable folder as sharing began: its manifest, and its texts under diff review.
pub(crate) type Taken = (Manifest, Option<Texts>);

/// Walk `root` for `product`, then, under diff review, keep its texts.
pub(crate) fn take(
    root: &Path,
    product: &Product,
    stop: &Stop,
    progress: Progress<'_>,
) -> Result<Taken, String> {
    let manifest = Manifest::of_folder_via(root, product, stop, progress)?;
    let texts = (product.diff_review)
        .then(|| diff::keep(root, &manifest, stop, product.name))
        .transpose()?;
    Ok((manifest, texts))
}

pub(crate) struct Baseline {
    /// `None` once settled.
    walk: Option<JoinHandle<Result<Taken, String>>>,
    /// Shared by every walk of a conversation: only an ending conversation abandons a walk.
    stop: Stop,
    product: &'static Product,
}

impl Baseline {
    pub(crate) fn spawn(
        root: PathBuf,
        product: &'static Product,
        stop: &Stop,
        mut progress: Box<dyn FnMut(u64) + Send>,
    ) -> Self {
        let walk_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            take(&root, product, &walk_stop, &mut progress as Progress<'_>)
        });
        Self {
            walk: Some(handle),
            stop: stop.clone(),
            product,
        }
    }

    pub(crate) fn settle(mut self) -> Result<Taken, String> {
        let walk = (self.walk.take()).expect("only settling or dropping takes the walk");
        let name = self.product.name;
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
    use crate::test_fixture::{OFFICE, WORKSPACE, workshop};

    /// A stopped walk is an error; joining must not trip its stop switch.
    #[test]
    fn a_settled_baseline_hands_back_the_whole_folder_and_texts_only_under_review() {
        let dir = workshop("baseline-settled");
        std::fs::write(dir.path().join("letter.txt"), b"dear all").expect("fixture");

        for (product, reviews) in [(&OFFICE, false), (&WORKSPACE, true)] {
            let stop = Stop::default();
            let baseline =
                Baseline::spawn(dir.path().to_path_buf(), product, &stop, Box::new(|_| {}));
            let (manifest, texts) = baseline.settle().expect("the baseline walk succeeds");
            assert!(manifest.entries.contains_key("letter.txt"));
            assert_eq!(texts.is_some(), reviews);
            assert!(!stop.is_stopped());
        }
    }

    #[test]
    fn an_abandoned_baseline_stops_its_own_walk() {
        let dir = workshop("baseline-abandoned");
        std::fs::write(dir.path().join("letter.txt"), b"dear all").expect("fixture");

        let stop = Stop::default();
        let baseline = Baseline::spawn(dir.path().to_path_buf(), &OFFICE, &stop, Box::new(|_| {}));
        drop(baseline);
        assert!(
            stop.is_stopped(),
            "dropping an unsettled baseline stops its walk"
        );
    }
}
