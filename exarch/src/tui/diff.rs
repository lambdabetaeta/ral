//! A patch rendered as a block: a header with its size and grain, hunks
//! numbered against one shared gutter, and elision rows where content is cut.

use super::dial::Detail;
use super::gauge::{grain_run, size_bar};
use super::palette::{Col, LIME_HOT, RED_HOT, SLATE, card_span};
use super::text::{hang_rows, wrap};
use crate::card::{self, Change, Diff, Hunk, Row, Tag};
use ral_core::shell::runtime::WriteOutcome;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

/// Diff rows a `Summary` shows before the elision: enough to read the change,
/// not enough to bury the transcript under it.
pub(super) const DIFF_PEEK_ROWS: usize = 10;
/// What each file of a run shows at the least, past the two lines of context.
const DIFF_LEAST_ROWS: usize = 5;

/// A [`crate::card::Mark::Diff`]'s body at `width`, graded by disclosure: `Tally` the header
/// alone, `Summary` its first [`DIFF_PEEK_ROWS`] rows, `Full` every row kept.  No
/// leading blank — the unframed card renderer owns the one blank that opens the
/// block.  The densest object on screen: size in the header bar, grain in the
/// addition ratio, value in the rail's lightness, shape in its `▎` glyph.
pub(super) fn diff_body(path: &str, diff: &Diff, width: usize, at: Detail) -> Vec<Line<'static>> {
    let hunks: Vec<&Hunk> = diff.hunks.iter().collect();
    let mut ls = vec![header(path, Some((diff.added, diff.removed)), None)];
    match at {
        Detail::Tally => {}
        Detail::Summary => ls.extend(hunk_rows(&hunks, width, DIFF_PEEK_ROWS, diff.cut())),
        Detail::Full => ls.extend(hunk_rows(&hunks, width, usize::MAX, diff.cut())),
    }
    ls
}

/// A run of file changes at `width`: each file once, in the order it was first
/// touched, its changes stacked under one header.  Every header shows at every
/// rung, since a write is never folded away; `Summary` shares
/// [`DIFF_PEEK_ROWS`] across the run, with [`DIFF_LEAST_ROWS`] for each file, and `Full` shows every row the source
/// kept.
pub(super) fn changes_body(changes: &[Change], width: usize, at: Detail) -> Vec<Line<'static>> {
    let mut room = match at {
        Detail::Tally => 0,
        Detail::Summary => DIFF_PEEK_ROWS,
        Detail::Full => usize::MAX,
    };
    let mut ls = Vec::new();
    for (path, file) in by_path(changes) {
        let diffs: Vec<&Diff> = file.iter().filter_map(|c| c.diff.as_ref()).collect();
        let counts = (!diffs.is_empty()).then(|| {
            diffs.iter().fold((0, 0), |(a, r): (u32, u32), d| {
                (a.saturating_add(d.added), r.saturating_add(d.removed))
            })
        });
        // How it settled is news when it did not commit, or all there is to say.
        let settled = (file.last().map(|c| c.outcome))
            .filter(|w| *w != WriteOutcome::Committed || counts.is_none());
        ls.push(header(path, counts, settled));
        if at > Detail::Tally {
            let hunks: Vec<&Hunk> = diffs.iter().flat_map(|d| &d.hunks).collect();
            let cut = diffs.iter().map(|d| d.cut()).sum();
            ls.extend(hunk_rows(&hunks, width, room.max(DIFF_LEAST_ROWS), cut));
            room = room.saturating_sub(hunks.iter().map(|h| h.rows.len()).sum());
        }
    }
    ls
}

/// `changes` gathered per path, paths in the order first touched.
fn by_path(changes: &[Change]) -> Vec<(&str, Vec<&Change>)> {
    let mut files: Vec<(&str, Vec<&Change>)> = Vec::new();
    for change in changes {
        match files.iter_mut().find(|(path, _)| *path == change.path) {
            Some((_, file)) => file.push(change),
            None => files.push((&change.path, vec![change])),
        }
    }
    files
}

/// A file's header row: `diff  <path>` with its [`size_bar`] and
/// addition-ratio [`grain_run`] when there are `counts` to show, else
/// `write  <path>`; and how it `settled`, when that is news.  Shared by every
/// rung, so the headers never drift.
fn header(path: &str, counts: Option<(u32, u32)>, settled: Option<WriteOutcome>) -> Line<'static> {
    let verb = if counts.is_some() { "diff" } else { "write" };
    let mut spans = vec![
        Span::styled(verb, Style::default().fg(SLATE)),
        Span::raw("  "),
        Span::styled(path.to_string(), Style::default().fg(Color::White)),
    ];
    if let Some((added, removed)) = counts {
        spans.extend([
            Span::raw("  "),
            size_bar(added.saturating_add(removed)),
            Span::raw("  "),
            grain_run(added, removed),
        ]);
    }
    if let Some(outcome) = settled {
        spans.extend([Span::raw("  "), card_span(&card::settled(outcome))]);
    }
    Line::from(spans)
}

/// The first `cap` rows of `hunks`, the hunks elision-separated and numbered
/// against one gutter sized for them all, so every row's text starts in the
/// same column.  Rows cut short by `cap` end in the elision a break between
/// hunks wears; rows the source cut, `cut` changed lines of them, end in one
/// that counts them.
fn hunk_rows(hunks: &[&Hunk], width: usize, cap: usize, cut: u32) -> Vec<Line<'static>> {
    let numbers = hunks.iter().flat_map(|h| h.numbered()).map(|(n, _)| n);
    // Three columns even for a two-digit file, so a short patch's gutter is
    // the one a long patch wears.
    let gutter = Col::wide(3).seeing(&numbers.max().unwrap_or(0).to_string());
    let total: usize = hunks.iter().map(|h| h.rows.len()).sum();
    let mut left = cap.min(total);
    let mut ls = Vec::new();
    for (i, h) in hunks.iter().enumerate() {
        if left == 0 {
            break;
        }
        if i > 0 {
            ls.push(elision_row(gutter, ""));
        }
        let rows = h.numbered().take(left);
        ls.extend(rows.flat_map(|(number, row)| diff_row(gutter, width, number, row)));
        left = left.saturating_sub(h.rows.len());
    }
    if cap < total {
        ls.push(elision_row(gutter, ""));
    } else if cut > 0 {
        ls.push(elision_row(gutter, &format!("{cut} more changed lines")));
    }
    ls
}

/// The "there is more below" row: a `⋮` right-aligned in `gutter`, drawn
/// by [`hunk_rows`] both between hunks and where it stops, so a break in the
/// middle of a diff and a diff cut short read alike; `note` says how much.
fn elision_row(gutter: Col, note: &str) -> Line<'static> {
    Line::from(Span::styled(
        format!("{} {note}", gutter.right("⋮")),
        Style::default().fg(SLATE),
    ))
}

/// One diff row, its text wrapped with the number and sign on the first line
/// only.  An empty row still draws its number and sign, so the diff stays
/// faithful to its input.  Of a changed row, the segments `similar` flagged as
/// actually changed are bold and the rest dim.
fn diff_row(gutter: Col, width: usize, number: u32, row: &Row) -> Vec<Line<'static>> {
    let (sign, ink) = match row.tag {
        Tag::Context => (' ', SLATE),
        Tag::Del => ('-', RED_HOT),
        Tag::Add => ('+', LIME_HOT),
    };
    let ink = Style::default().fg(ink);
    let text: Vec<_> = row
        .segs
        .iter()
        .filter(|s| !s.text.is_empty())
        .map(|s| {
            let style = match (row.tag, s.emph) {
                (Tag::Context, _) => ink,
                (Tag::Del | Tag::Add, true) => ink.add_modifier(Modifier::BOLD),
                (Tag::Del | Tag::Add, false) => ink.add_modifier(Modifier::DIM),
            };
            Span::styled(s.text.clone(), style)
        })
        .collect();
    let head = [
        Span::styled(
            format!("{} ", gutter.right(&number.to_string())),
            Style::default().fg(SLATE),
        ),
        Span::styled(format!("{sign} "), ink),
    ];
    hang_rows(&head, width, |w| wrap(&Line::from(text), w, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::text;

    #[test]
    fn a_blank_at_the_break_of_a_row_is_drawn() {
        let drawn = |new: &str| -> Vec<String> {
            let diff = Diff::between("", new);
            let lines = diff_body("f", &diff, 16, Detail::Full);
            lines.iter().map(text::text).collect()
        };
        assert_ne!(drawn("quarterly final"), drawn("quarterly  final"));
    }

    /// A long change before it does not use up the rows of a short one.
    #[test]
    fn every_file_of_a_run_shows_its_first_changed_rows() {
        let change = |path: &str, diff| Change {
            path: path.into(),
            outcome: WriteOutcome::Committed,
            diff: Some(diff),
        };
        let long = Diff::between("", &"x\n".repeat(50));
        let short = Diff::between("a\nb\nold\nc\nd\n", "a\nb\nnew\nmore\nc\nd\n");
        let run = [change("long", long), change("short", short)];
        let lines = changes_body(&run, 80, Detail::Summary);
        let shown: String = lines.iter().map(|line| text::text(line) + "\n").collect();
        for row in ["old", "new", "more"] {
            assert!(shown.contains(row), "{shown}");
        }
    }
}
