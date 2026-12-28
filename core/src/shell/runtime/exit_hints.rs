//! A table from (command basename, exit status) to a short explanation, read
//! while building a runtime diagnosis.
//!
//! Finding the file is the host's job; parse the text here and install with
//! `Shell::set_exit_hints`.
//!
//! One entry per line, `<command> <status> <hint text>`; `*` matches any command,
//! and `#` lines and blanks are ignored.

use serde::{Deserialize, Serialize};

/// Each hint under its command's basename and exit status, in written order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitHints(Vec<(String, i32, String)>);

impl ExitHints {
    pub fn bundled() -> Self {
        Self::from_text(include_str!("exit-hints.txt"))
    }

    /// Parse a hint table, skipping malformed lines.
    pub fn from_text(text: &str) -> Self {
        let entries = text.lines().filter_map(entry);
        // By basename, as `lookup` asks, so a full-path entry still matches.
        let named = entries.map(|(cmd, status, hint)| {
            let name = crate::path::basename(cmd);
            (name.into(), status, hint.into())
        });
        Self(named.collect())
    }

    /// Hint for a program's exit status: the program's own entry, else the
    /// wildcard; of two for one status, the later.
    ///
    /// Look up a `Failure::Exited` status, not an encoded signal.
    pub(crate) fn lookup(&self, program: &str, status: i32) -> Option<&str> {
        let own = |name: &str| (self.0.iter()).rfind(|(cmd, at, _)| cmd == name && *at == status);
        let (_, _, hint) = own(crate::path::basename(program)).or_else(|| own("*"))?;
        Some(hint)
    }
}

fn entry(line: &str) -> Option<(&str, i32, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let ws = |c: char| c.is_ascii_whitespace();
    let (cmd, rest) = line.split_once(ws)?;
    let (status, hint) = rest.trim_start().split_once(ws)?;
    let hint = hint.trim_start();
    (!hint.is_empty()).then_some((cmd, status.parse().ok()?, hint))
}
