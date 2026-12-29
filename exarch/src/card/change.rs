//! What a write or an edit did to one file: the one fact every file mutation
//! lands as, whichever way it was made.

use ral_core::shell::runtime::{Observed, WriteOutcome};
use serde::{Deserialize, Serialize};

use super::diff::Diff;
use super::{Card, FileDiff, Mark, Role, Span};

/// One file mutation: where, how it settled, and — where both sides were
/// known as text — the change itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub path: String,
    pub outcome: WriteOutcome,
    pub diff: Option<Diff>,
}

impl Change {
    /// The change a redirect's write made, or `None` for any other
    /// observation.  No diff without both sides: an unknown before-image must
    /// not read as a creation.
    pub(crate) fn of(what: &Observed) -> Option<Self> {
        let Observed::Write(w) = what else {
            return None;
        };
        Some(Self {
            path: w.path.clone(),
            outcome: w.outcome,
            diff: text(w.old_bytes.as_deref())
                .zip(text(w.new_bytes.as_deref()))
                .map(|(old, new)| Diff::between(old, new)),
        })
    }

    /// Changed lines, kept or cut.
    pub(crate) fn lines(&self) -> u32 {
        self.diff.as_ref().map_or(0, Diff::lines)
    }
}

/// A snapshot as text: `None` when there is none, or it is not UTF-8.
fn text(side: Option<&[u8]>) -> Option<&str> {
    std::str::from_utf8(side?).ok()
}

/// How a write settled, as one word roled by its level.
pub(crate) fn settled(outcome: WriteOutcome) -> Span {
    match outcome {
        WriteOutcome::Committed => Span::new(Role::Ok, "committed"),
        WriteOutcome::Aborted => Span::new(Role::Warn, "aborted"),
        WriteOutcome::Failed => Span::new(Role::Bad, "failed"),
    }
}

/// `write <path> <outcome>`: all a change with no diff can say.
pub(crate) fn heading(path: &str, outcome: WriteOutcome) -> Vec<Span> {
    vec![
        Span::new(Role::Muted, "write "),
        Span::new(Role::Path, path),
        Span::plain(" "),
        settled(outcome),
    ]
}

/// A change as a card, for a printer that draws one fact at a time.
///
/// Its diff names the file, or else its heading does.  A write that did not
/// commit says so above whatever it left.
pub fn change_card(change: &Change) -> Card {
    let heading = || Mark::Text {
        spans: heading(&change.path, change.outcome),
    };
    let Some(diff) = &change.diff else {
        return Card(vec![heading()]);
    };
    let unsettled = (change.outcome != WriteOutcome::Committed).then(heading);
    let diff = Mark::Diff(FileDiff {
        path: change.path.clone(),
        diff: diff.clone(),
    });
    Card(unsettled.into_iter().chain([diff]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::data::Bytes;
    use ral_core::fact::Write;
    use ral_core::syntax::WriteMode;

    fn write(old: Option<&[u8]>, new: Option<&[u8]>, outcome: WriteOutcome) -> Observed {
        Observed::Write(Write {
            path: "a.txt".into(),
            mode: WriteMode::Write,
            outcome,
            new_bytes: new.map(Bytes::from),
            old_bytes: old.map(Bytes::from),
        })
    }

    #[test]
    fn a_diff_needs_both_sides_as_text() {
        let diff = |old, new| {
            Change::of(&write(old, new, WriteOutcome::Committed))
                .unwrap()
                .diff
        };
        let created = diff(Some(b""), Some(b"x\n")).expect("an empty before-image is a creation");
        assert_eq!((created.added, created.removed), (1, 0));
        assert!(diff(None, Some(b"x\n")).is_none(), "unknown before-image");
        assert!(diff(Some(b"x\n"), None).is_none(), "unknown after-image");
        assert!(
            diff(Some(&[0xff, 0xfe]), Some(b"x\n")).is_none(),
            "binary before"
        );
        assert!(
            diff(Some(b"x\n"), Some(&[0xff, 0xfe])).is_none(),
            "binary after"
        );
    }
}
