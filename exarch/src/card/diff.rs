//! The diff mark's interior: a [`Hunk`] is a run of [`Row`]s, and a [`Row`] a
//! run of [`Seg`]ments carrying the word-level emphasis `similar` picks out.
//! [`Diff::between`] is the one place a pair of texts becomes this shape.

use ral_core::data::datum::Datum;
use serde::{Deserialize, Serialize};
use similar::{ChangeTag, DiffTag, InlineChange, TextDiff};
use std::time::{Duration, Instant};

/// The insertion and deletion rows across `hunks`.
fn tally(hunks: &[Hunk]) -> (u32, u32) {
    hunks
        .iter()
        .flat_map(|h| h.rows.iter())
        .fold((0, 0), |(a, r): (u32, u32), row| match row.tag {
            Tag::Add => (a.saturating_add(1), r),
            Tag::Del => (a, r.saturating_add(1)),
            Tag::Context => (a, r),
        })
}

/// One grouped hunk of a whole-file diff, carried by a `Mark::Diff`: context,
/// deletions and insertions interleaved as one unified list of [`Row`]s.
///
/// `old` and `new` are the 1-indexed lines of the first row before and after
/// the edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Datum)]
#[serde(deny_unknown_fields)]
pub struct Hunk {
    pub old: u32,
    pub new: u32,
    pub rows: Vec<Row>,
}

impl Hunk {
    /// Each row with its line's number: a deleted line's before the edit, any
    /// other's after it.
    pub fn numbered(&self) -> impl Iterator<Item = (u32, &Row)> {
        let (mut old, mut new) = (self.old, self.new);
        self.rows.iter().map(move |row| {
            let number = if row.tag == Tag::Del { old } else { new };
            old += u32::from(row.tag != Tag::Add);
            new += u32::from(row.tag != Tag::Del);
            (number, row)
        })
    }
}

/// One run of a row's text, `emph` when it is the part that changed against
/// the row's paired line — `similar`'s intra-line word diff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Datum)]
#[serde(deny_unknown_fields)]
pub struct Seg {
    pub emph: bool,
    pub text: String,
}

impl Seg {
    /// A whole, unemphasised run — what a context row carries.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            emph: false,
            text: text.into(),
        }
    }
}

/// One row of a [`Hunk`]'s unified list, carrying its text as a run of
/// [`Seg`]ments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Datum)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub tag: Tag,
    pub segs: Vec<Seg>,
}

/// Context, a removed line, or an inserted line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Datum)]
#[serde(rename_all = "snake_case")]
pub enum Tag {
    Context,
    Del,
    Add,
}

impl Row {
    /// The row's segments concatenated, dropping the emphasis distinction.
    pub fn text(&self) -> String {
        self.segs.iter().map(|s| s.text.as_str()).collect()
    }
}

/// A line diff cut at the source: hunks with two lines of context, keeping
/// at most [`KEPT_ROWS`] rows, and every changed line counted, kept or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diff {
    pub hunks: Vec<Hunk>,
    pub added: u32,
    pub removed: u32,
}

/// Rows a diff keeps, context included: past them a change is counted, not
/// carried.
const KEPT_ROWS: usize = 2000;

/// How long a diff may search for the smallest change before settling for a
/// larger one.
const PATIENCE: Duration = Duration::from_millis(250);

impl Diff {
    /// The diff of `old` against `new` — the one place two texts become hunks.
    #[must_use]
    pub fn between(old: &str, new: &str) -> Self {
        let deadline = Instant::now() + PATIENCE;
        let diff = TextDiff::configure()
            .deadline(deadline)
            .diff_lines(old, new);
        let (added, removed) = diff
            .ops()
            .iter()
            .filter(|op| op.tag() != DiffTag::Equal)
            .fold((0, 0), |(a, r), op| {
                (a + op.new_range().len(), r + op.old_range().len())
            });
        let mut room = KEPT_ROWS;
        let mut hunks = Vec::new();
        for group in diff.grouped_ops(2) {
            if room == 0 {
                break;
            }
            let rows: Vec<Row> = group
                .iter()
                .flat_map(|op| diff.iter_inline_changes_deadline(op, Some(deadline)))
                .take(room)
                .map(|change| row(&change))
                .collect();
            room -= rows.len();
            hunks.push(Hunk {
                old: saturating(group[0].old_range().start + 1),
                new: saturating(group[0].new_range().start + 1),
                rows,
            });
        }
        Self {
            hunks,
            added: saturating(added),
            removed: saturating(removed),
        }
    }

    /// `hunks` with each count raised to at least the changed rows they keep,
    /// all a hand-composed diff can vouch for.
    pub(crate) fn carrying(hunks: Vec<Hunk>, added: u32, removed: u32) -> Self {
        let (kept_added, kept_removed) = tally(&hunks);
        Self {
            hunks,
            added: added.max(kept_added),
            removed: removed.max(kept_removed),
        }
    }

    /// Changed lines, kept or cut.
    pub(crate) fn lines(&self) -> u32 {
        self.added.saturating_add(self.removed)
    }

    /// Changed lines counted but not kept.
    pub(crate) fn cut(&self) -> u32 {
        let (added, removed) = tally(&self.hunks);
        self.lines().saturating_sub(added.saturating_add(removed))
    }
}

fn saturating(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// One line of a diff as a row, its trailing newline dropped so the row
/// carries the bare line.
fn row(change: &InlineChange<'_, str>) -> Row {
    let mut segs: Vec<Seg> = change
        .iter_strings_lossy()
        .map(|(emph, text)| Seg {
            emph,
            text: text.into_owned(),
        })
        .collect();
    if let Some(last) = segs.last_mut()
        && last.text.ends_with('\n')
    {
        last.text.pop();
    }
    if segs.last().is_some_and(|s| s.text.is_empty()) {
        segs.pop();
    }
    if change.missing_newline() && change.tag() != ChangeTag::Equal {
        segs.push(Seg {
            emph: false,
            text: " (no newline at the end)".into(),
        });
    }
    let tag = match change.tag() {
        ChangeTag::Equal => Tag::Context,
        ChangeTag::Delete => Tag::Del,
        ChangeTag::Insert => Tag::Add,
    };
    Row { tag, segs }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A changed line's segments rejoin to the original line.
    #[test]
    fn a_changed_line_threads_inline_segments() {
        let diff = Diff::between("alpha\nthe quick brown fox\n", "alpha\nthe quick red fox\n");
        let rows: Vec<&Row> = diff.hunks.iter().flat_map(|h| h.rows.iter()).collect();
        let find = |tag| *rows.iter().find(|r| r.tag == tag).expect("the row");

        assert_eq!(find(Tag::Context).text(), "alpha");
        assert_eq!(find(Tag::Del).text(), "the quick brown fox");
        assert_eq!(find(Tag::Add).text(), "the quick red fox");
        let last = Diff::between("x", "x\n");
        assert_eq!(last.hunks[0].rows[0].text(), "x (no newline at the end)");
        assert_eq!(last.hunks[0].rows[1].text(), "x");
    }

    /// Lines inserted above a hunk shift its new side, not its old.
    #[test]
    fn a_later_hunk_starts_each_side_on_its_own_line() {
        let old = (1..=20).map(|i| i.to_string() + "\n").collect::<String>();
        let new = format!("a\nb\nc\n{}", old.replace("15\n", "fifteen\n"));
        let diff = Diff::between(&old, &new);
        let [_, later] = diff.hunks.as_slice() else {
            panic!("two hunks");
        };
        assert_eq!((later.old, later.new), (13, 16));
    }

    /// However much was written, a diff keeps [`KEPT_ROWS`] rows and counts
    /// every changed line.
    #[test]
    fn a_huge_change_is_cut_at_the_source_and_counted_whole() {
        let lines = KEPT_ROWS + 500;
        let diff = Diff::between("", &"x\n".repeat(lines));
        let kept: usize = diff.hunks.iter().map(|h| h.rows.len()).sum();
        assert_eq!(kept, KEPT_ROWS);
        assert_eq!((diff.added, diff.removed), (saturating(lines), 0));
        assert_eq!(diff.cut(), 500);
    }
}
