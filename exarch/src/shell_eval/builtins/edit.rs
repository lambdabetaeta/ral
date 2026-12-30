//! The edits, `edit-hash` and `edit-replace`, and the line witnesses that they check.

use super::{Eol, harness, invalid, read_text_file, rows_of};
use crate::card::{Diff, FileDiff, HostSurface};
use crate::failure::{EditFailure, ExarchFailure, LiteralMiss};
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{Count, InvalidFailure, Reason};
use ral_core::shell::runtime::{Mooring, Settled, Surfaced};
use ral_core::ty::{Binders, Ty, Typed};
use ral_core::typecheck::builtins::{fun, pure, thunk};
use ral_core::{Shell, Value};
use std::collections::HashMap;

fn edit_error(cause: EditFailure) -> Error {
    Error::new(Reason::host(&ExarchFailure::Edit(cause)))
}

/// A line's content hash, trailing whitespace ignored: six hex of a Blake3
/// digest.
fn line_hash(line: &str) -> String {
    let stripped = line.trim_end();
    let hex = blake3::hash(stripped.as_bytes()).to_hex();
    hex[..6].to_owned()
}

/// The freshness floor: every witness folds in at least ±`MIN_RADIUS` lines of
/// context, even one unique on its own, so an edit anywhere nearby invalidates
/// it and forces a re-read.
const MIN_RADIUS: usize = 5;

/// The cap on window growth.  A line that no window within it tells apart is
/// witnessed by the whole file and its index there.
const MAX_RADIUS: usize = 64;

/// What was read to tell a line apart: a window of some radius, or the file.
enum Witness {
    Window(usize),
    File,
}

/// A witness for every line of `rows`: the [`line_hash`]es of the smallest
/// symmetric window — at least ±[`MIN_RADIUS`], at most ±[`MAX_RADIUS`] — that no
/// other line shares, folded together with that radius and the target's offset in
/// the (clamped) window.  Carrying no line number, a witness goes stale on a
/// *local* change, not on every insertion elsewhere.  `view-hash` and `edit-hash`
/// both derive theirs here, so a read and the edit that follows it agree.
///
/// Computed by partition refinement, the shape of DFA minimisation: group at the
/// floor radius, then split only the still-colliding classes by one more line of
/// context each side, so a singleton is resolved once and never revisited.
pub(super) fn window_hashes(rows: &[String]) -> Vec<String> {
    let n = rows.len();
    if n == 0 {
        return Vec::new();
    }
    let lh: Vec<String> = rows.iter().map(|line| line_hash(line)).collect();

    // Two lines collide at radius `r` exactly when these agree: the target's
    // offset within its clamped window, then that window's hashes in order.
    let signature = |i: usize, r: usize| -> String {
        let lo = i.saturating_sub(r);
        let hi = (i + r + 1).min(n);
        let mut s = format!("{}:", i - lo);
        for h in &lh[lo..hi] {
            s.push_str(h);
        }
        s
    };

    let group = |members: &[usize], r: usize| -> Vec<Vec<usize>> {
        let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
        for &i in members {
            by_key.entry(signature(i, r)).or_default().push(i);
        }
        by_key.into_values().collect()
    };

    let file = blake3::hash(lh.concat().as_bytes()).to_hex();
    let mut how: Vec<Witness> = (0..n).map(|_| Witness::File).collect();
    let all: Vec<usize> = (0..n).collect();
    let mut classes = group(&all, MIN_RADIUS);
    let mut r = MIN_RADIUS;
    while !classes.is_empty() {
        let mut next: Vec<Vec<usize>> = Vec::new();
        for class in classes {
            if class.len() == 1 {
                how[class[0]] = Witness::Window(r);
            } else if r < MAX_RADIUS {
                next.extend(group(&class, r + 1));
            }
        }
        classes = next;
        r += 1;
    }

    (0..n)
        .map(|i| match how[i] {
            // The radius is folded in too, so witnesses resolved at different
            // radii cannot collide when their windows happen to coincide.
            Witness::Window(r) => {
                let lo = i.saturating_sub(r);
                let hi = (i + r + 1).min(n);
                let mut body = format!("{}:{}:", r, i - lo);
                for h in &lh[lo..hi] {
                    body.push_str(h);
                }
                line_hash(&body)
            }
            Witness::File => line_hash(&format!("{i}:{file}")),
        })
        .collect()
}

/// One replacement as it is written: the line whose witness is `hash` becomes `line`.
#[derive(Datum, Typed)]
struct Edit {
    hash: String,
    line: String,
}

/// A hash resolved against the file as read: the 0-based line it uniquely named.
struct ResolvedEdit {
    at: usize,
    new: String,
}

/// Backslash letters that read as a C-style escape.  Only a FROM that failed
/// to match is checked: a TO is often source code whose escapes are meant.
const SUSPECT_ESCAPE_LETTERS: [char; 7] = ['n', 't', 'r', '0', '\\', '\'', '"'];

fn has_suspicious_escapes(text: &str) -> bool {
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(1))
        .any(|i| bytes[i] == b'\\' && SUSPECT_ESCAPE_LETTERS.contains(&(bytes[i + 1] as char)))
}

/// Note a completed edit on stderr, kept apart from the `write` observation,
/// which stays the structured record of the commit.
fn note_edit(shell: &mut Shell, path: &str, lines: &str, plural: bool) {
    let word = if plural { "lines" } else { "line" };
    let _ = shell.write_stderr(format!("[EXARCH] Replaced {word} {lines} of {path}.\n").as_bytes());
}

/// `edit-hash PATH EDITS` — apply a batch of `[hash: …, line: …]` records in one
/// read/rebuild/write pass.  Every hash resolves against the file as read, before
/// anything is written, so the edits cannot interfere (adjacent lines included)
/// and the batch is atomic: nothing is written unless each hash picks exactly one
/// line and no two records name the same one.
///
/// The read raises no card; the write goes through [`Shell::atomic_rewrite`], which
/// tells the trail alone. So `edit-hash` owns its surface entirely, and speaks it
/// as one whole-file diff card ([`surface_edit`]).
pub(super) fn builtin_edit_hash(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let path = args[0].as_str("edit-hash")?;
    let edits = harness::first_order("edit-hash", &args[1])?;
    let edits = Vec::<Edit>::decode(&edits)
        .map_err(|failure| invalid(InvalidFailure::decoding("edit-hash".into(), failure)))?;
    if edits.is_empty() {
        return Err(edit_error(EditFailure::NoEdits).into());
    }

    let (eol, body) = read_text_file(shell, path, "edit-hash")?;
    let rows = rows_of(&body);
    let n = rows.len();
    let hashes = window_hashes(&rows);

    // Resolved against the original snapshot, so a stale or now-ambiguous hash
    // fails here, before anything is written.
    let mut resolved = Vec::with_capacity(edits.len());
    for Edit {
        hash: want,
        line: new,
    } in edits
    {
        let idxs: Vec<usize> = (0..n).filter(|&i| hashes[i] == want).collect();
        match idxs.len() {
            0 => {
                return Err(edit_error(EditFailure::HashAbsent {
                    path: path.into(),
                    hash: want,
                })
                .into());
            }
            1 => resolved.push(ResolvedEdit {
                at: idxs[0],
                new: eol.decode(new),
            }),
            _ => {
                return Err(edit_error(EditFailure::HashAmbiguous {
                    path: path.into(),
                    hash: want,
                    lines: idxs.iter().map(|i| Count::from(i + 1)).collect(),
                })
                .into());
            }
        }
    }
    // Two records on one line: also caught before the write, nothing rebuilt.
    for w in 0..resolved.len() {
        for v in (w + 1)..resolved.len() {
            if resolved[w].at == resolved[v].at {
                return Err(edit_error(EditFailure::DuplicateTargetLine {
                    path: path.into(),
                    line: (resolved[w].at + 1).into(),
                })
                .into());
            }
        }
    }

    // Verbatim: an empty replacement drops the line, a real newline splits it.
    let mut out: Vec<String> = Vec::with_capacity(n);
    for (i, row) in rows.iter().enumerate() {
        match resolved.iter().find(|r| r.at == i) {
            None => out.push(row.clone()),
            Some(r) if r.new.is_empty() => {}
            Some(r) => out.extend(rows_of(&r.new)),
        }
    }
    let final_text = out.join("\n");
    rewrite(shell, path, eol, &body, &final_text)?;
    surface_edit(mooring, path, &body, &final_text);

    let mut line_nums: Vec<usize> = resolved.iter().map(|r| r.at + 1).collect();
    line_nums.sort_unstable();
    let lines = line_nums
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    note_edit(shell, path, &lines, line_nums.len() > 1);

    Ok(Value::UNIT)
}

/// Surface what an edit changed: the diff of the two texts the builtin
/// already holds, so no file is too large to read as the edit it was, and
/// only the diff — cut at the source — crosses the surface.
///
/// The read sinks silently and `atomic_rewrite` surfaces nothing, so this is the
/// whole of what an edit says, and nothing when it changed no line.
fn surface_edit(mooring: &Mooring, path: &str, old: &str, new: &str) {
    let diff = Diff::between(old, new);
    if !diff.hunks.is_empty() {
        let path = path.to_owned();
        mooring.surface_data(Surfaced::Host(
            HostSurface::Edit(FileDiff { path, diff }).encode(),
        ));
    }
}

/// Publish `new` over `old`, both as `eol` decoded them, if the file still holds `old`.
fn rewrite(shell: &mut Shell, path: &str, eol: Eol, old: &str, new: &str) -> Settled<()> {
    shell.atomic_rewrite(path, eol.encode(old).as_bytes(), eol.encode(new).as_bytes())
}

/// `edit-replace PATH FROM TO` — replace the one literal occurrence of `FROM`, so
/// 0 or >1 matches errors and leaves the file untouched.  Composed over the same
/// helpers as `edit-hash`: a silent read, then [`Shell::atomic_rewrite`], surfacing
/// one whole-file diff.
pub(super) fn builtin_edit_replace(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let path = args[0].as_str("edit-replace")?;
    let from = args[1].as_str("edit-replace")?;
    let to = args[2].as_str("edit-replace")?;
    if from.is_empty() {
        return Err(edit_error(EditFailure::EmptyFrom).into());
    }
    let (eol, body) = read_text_file(shell, path, "edit-replace")?;
    let (from, to) = (&eol.decode(from.into()), &eol.decode(to.into()));
    let starts = ral_core::shell::builtins::strings::occurrence_starts(&body, from);
    let &[start] = starts.as_slice() else {
        return Err(no_unique_match(&body, from, path, &starts).into());
    };

    let final_text = body.replacen(from.as_str(), to, 1);
    rewrite(shell, path, eol, &body, &final_text)?;
    surface_edit(mooring, path, &body, &final_text);

    let start_line = line_of(&body, start);
    // A FROM ending in a newline claims that terminator but no content on the
    // line after it, so the range stops short of it.
    let end_line = start_line + from.matches('\n').count() - usize::from(from.ends_with('\n'));
    let lines = if start_line == end_line {
        start_line.to_string()
    } else {
        format!("{start_line}-{end_line}")
    };
    note_edit(shell, path, &lines, start_line != end_line);

    Ok(Value::UNIT)
}

/// The 1-based line that byte offset `at` falls on.
fn line_of(body: &str, at: usize) -> usize {
    body[..at].matches('\n').count() + 1
}

/// Why `FROM` named no single occurrence.  A miss is nearly always a mangled
/// `FROM`, so each arm names the mangling it can prove; several matches name the
/// lines of the first ten, which is where the model has to widen.
pub(super) fn no_unique_match(body: &str, from: &str, path: &str, starts: &[usize]) -> Error {
    if starts.len() > 1 {
        let mut lines: Vec<Count> = (starts.iter().take(10))
            .map(|&at| Count::from(line_of(body, at)))
            .collect();
        lines.dedup();
        return edit_error(EditFailure::MultipleLiteralMatches {
            path: path.into(),
            matches: starts.len().into(),
            lines,
        });
    }
    let evidence = if has_suspicious_escapes(from) {
        LiteralMiss::Escapes
    } else if let Some(line) = unindented_match(body, from) {
        LiteralMiss::Indentation(line.into())
    } else {
        LiteralMiss::Absent
    };
    edit_error(EditFailure::NoLiteralMatch {
        path: path.into(),
        evidence,
    })
}

/// The 1-based line equal to `from`'s first non-empty line once both are trimmed,
/// but indented differently — the slip a `FROM` copied by eye makes.  Equal
/// indentation is no near-miss: something further down `from` differs, and
/// blaming whitespace would misdirect.
fn unindented_match(body: &str, from: &str) -> Option<usize> {
    let raw = from.lines().find(|l| !l.trim().is_empty())?;
    let needle = raw.trim();
    body.lines()
        .position(|l| l.trim() == needle && l != raw)
        .map(|i| i + 1)
}

/// `edit-hash :: Str → [[hash: Str, line: Str]] → F Unit`
pub(super) fn scheme_edit_hash(_: &mut Binders) -> Ty {
    thunk(fun(Ty::string(), fun(Vec::<Edit>::ty(), pure(Ty::unit()))))
}

/// `edit-replace :: Str → Str → Str → F Unit`
pub(super) fn scheme_edit_replace(_: &mut Binders) -> Ty {
    thunk(fun(
        Ty::string(),
        fun(Ty::string(), fun(Ty::string(), pure(Ty::unit()))),
    ))
}
