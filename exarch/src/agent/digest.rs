//! Tool-result rendering for the model's history and the transcript.
//!
//! Each named section of a [`shell_eval::ToolResult`] is clipped at its own
//! cap, so one oversized stream cannot crowd out the others.  The string the
//! model reads on later turns is the one the transcript records, so the user
//! never sees more of a result than the model did.  These caps bound a single
//! result; the whole history is bounded by folds
//! ([`gauge`](crate::agent::gauge)).

use crate::shell_eval::{
    self,
    clip::{STREAM_CAP, clip},
};
use ral_core::Retained;
use std::fmt::Write;

/// Values get more room than a stream: a structured return often carries the
/// agent's working set.
const VALUE_CAP: usize = 20_000;

/// Render `r` as the block the model receives on later turns.
///
/// `STDOUT:` / `STDERR:` / `VALUE:` / `EXIT:`, each body clipped at its own
/// cap. The `TURN:` stamp that follows is `agent::shell`'s to append: a fact
/// of the log, not of the result.
pub fn render(r: &shell_eval::ToolResult) -> String {
    let mut out = String::new();
    let stream = |printed: &Retained| {
        let text = String::from_utf8_lossy(&printed.bytes);
        clip(&text, STREAM_CAP, printed.file.as_deref())
    };
    let stdout = stream(&r.printed.stdout);
    if !stdout.is_empty() {
        out.push_str("STDOUT:\n");
        out.push_str(&stdout);
    }
    let stderr = stream(&r.printed.stderr) + &clip(&r.said, STREAM_CAP, None);
    if !stderr.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("STDERR:\n");
        out.push_str(&stderr);
    }
    if let Some(v) = &r.value {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("VALUE:\n");
        out.push_str(&clip(v, VALUE_CAP, None));
        out.push('\n');
    }
    let _ = write!(out, "\nEXIT: {}", r.exit);
    out
}

#[cfg(test)]
mod tests;
