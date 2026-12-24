//! The lines entered, and their file: `history` in ral's state directory, one
//! entry a line, `\` and a newline escaped as rustyline escapes them.  The file
//! is only ever appended to, a line as it is entered, so sessions share it and
//! a killed one loses nothing.

use ral_core::own::OwnDir;
use std::collections::HashSet;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};

const FILE: &str = "history";
/// How much of the file, from its end, a session reads.
const TAIL: u64 = 1 << 20;
/// How a file that rustyline began begins.
const RUSTYLINE: &str = "#V2\n";

#[derive(Default)]
pub(super) struct History {
    /// Oldest first.
    entries: Vec<String>,
    /// `None` where the session's lines are not kept.
    dir: Option<OwnDir>,
    /// Whether the last write failed, which is told once.
    failing: bool,
}

impl History {
    /// # Errors
    /// The file is there and cannot be read.
    pub(super) fn open(dir: OwnDir) -> io::Result<Self> {
        let text = match tail(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            text => text?,
        };
        let lines = text.lines().filter(|line| !line.is_empty());
        Ok(Self {
            entries: lines.map(unescaped).collect(),
            dir: Some(dir),
            failing: false,
        })
    }

    /// Oldest first.
    pub(super) fn entries(&self) -> &[String] {
        &self.entries
    }

    /// The entries that start with `prefix`, latest first and once each.
    pub(super) fn matching(&self, prefix: &str, limit: Option<usize>) -> Vec<String> {
        let mut seen = HashSet::new();
        self.entries
            .iter()
            .rev()
            .filter(|entry| entry.starts_with(prefix) && seen.insert(*entry))
            .take(limit.unwrap_or(usize::MAX))
            .cloned()
            .collect()
    }

    /// Enter `line`, unless it repeats the last.
    ///
    /// # Errors
    /// The first of a row of failed writes; each line is tried.
    pub(super) fn record(&mut self, line: &str) -> Result<(), String> {
        if self.entries.last().is_some_and(|last| last == line) {
            return Ok(());
        }
        self.entries.push(line.to_owned());
        let written = self.dir.as_ref().map_or(Ok(()), |dir| append(dir, line));
        let told = std::mem::replace(&mut self.failing, written.is_err());
        written.or_else(|why| if told { Ok(()) } else { Err(why) })
    }
}

/// The newline comes first: an entry that a full disk cut short then spoils no
/// later one.
fn append(dir: &OwnDir, line: &str) -> Result<(), String> {
    let entry = format!("\n{}", line.replace('\\', r"\\").replace('\n', r"\n"));
    let mut file = dir.append(FILE).map_err(|e| e.to_string())?;
    file.write_all(entry.as_bytes()).map_err(|e| {
        let path = ral_core::path::shown(dir.path().join(FILE));
        format!("could not write {path}: {e}")
    })
}

fn tail(dir: &OwnDir) -> io::Result<String> {
    let mut file = dir.open(FILE)?;
    let skipped = file.metadata()?.len().saturating_sub(TAIL);
    file.seek(SeekFrom::Start(skipped))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let entries = if skipped == 0 {
        text.strip_prefix(RUSTYLINE).unwrap_or(&text)
    } else {
        // The first line may have lost its beginning.
        text.split_once('\n').map_or("", |(_, rest)| rest)
    };
    Ok(entries.to_owned())
}

/// What is no escape stands as written.
fn unescaped(entry: &str) -> String {
    let mut out = String::with_capacity(entry.len());
    let mut chars = entry.chars();
    while let Some(c) = chars.next() {
        let escaped = (c == '\\').then(|| chars.next()).flatten();
        match escaped {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            _ => {
                out.push(c);
                out.extend(escaped);
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    fn read(dir: &OwnDir) -> Vec<String> {
        History::open(dir.clone()).unwrap().entries
    }

    /// `text` as the file, and what a session reads of it.
    fn reading(text: &[u8]) -> Vec<String> {
        let dir = OwnDir::for_test("history").unwrap();
        std::fs::write(dir.path().join(FILE), text).unwrap();
        read(&dir)
    }

    /// The file as `rustyline` 19 wrote it: all of it is read, and stays.
    /// It is spelt out, for `rustyline`'s save sets the umask of the process.
    #[test]
    fn a_file_that_rustyline_began_is_read_whole_and_appended_to() {
        let dir = OwnDir::for_test("history").unwrap();
        let path = dir.path().join(FILE);
        let mut old: Vec<String> = (0..1000).map(|i| format!("echo {i}")).collect();
        let mut before = format!("#V2\n{}\n", old.join("\n"));
        before.push_str(concat!(
            r"echo \\n \\\\ \\",
            "\n",
            r"if true {\n  echo a\n}",
            "\n"
        ));
        old.extend([r"echo \n \\ \".into(), "if true {\n  echo a\n}".into()]);
        std::fs::write(&path, &before).unwrap();
        let mut ours = History::open(dir.clone()).unwrap();
        assert_eq!(ours.entries, old);
        ours.record("echo new").unwrap();
        assert!(std::fs::read(&path).unwrap().starts_with(before.as_bytes()));
        old.push("echo new".into());
        assert_eq!(read(&dir), old);
    }

    #[test]
    fn an_entry_reads_back_as_it_was_entered_and_a_repeat_is_not_entered() {
        let dir = OwnDir::for_test("history").unwrap();
        let mut history = History::open(dir.clone()).unwrap();
        let lines = ["a", r"\", r"\n", "x\ny\\\nz", "a", "\u{1b}[31mé"];
        for line in lines.into_iter().flat_map(|line| [line, line]) {
            history.record(line).unwrap();
        }
        assert_eq!(history.entries, lines);
        assert_eq!(read(&dir), lines);
    }

    /// What a bad byte, a cut entry or a foreign escape spoils is its own line.
    #[test]
    fn a_spoilt_line_spoils_no_other() {
        for (text, entries) in [
            (
                &b"a\n\xff\xfe\0b\nc\n"[..],
                &["a", "\u{fffd}\u{fffd}\0b", "c"][..],
            ),
            (b"\na\nlet x = 'cu\nb", &["a", "let x = 'cu", "b"]),
            (br"re \d", &[r"re \d"]),
            (b"#V2\na\n#V2\n", &["a", "#V2"]),
        ] {
            assert_eq!(reading(text), entries);
        }
    }

    #[test]
    fn sessions_share_the_file_a_whole_entry_at_a_time() {
        const LINES: usize = 100;
        let dir = OwnDir::for_test("history").unwrap();
        let line = |session: char, i: usize| format!("{session}{i}{}", "\n.".repeat(i * 20));
        std::thread::scope(|scope| {
            for session in ['a', 'b'] {
                let mut history = History::open(dir.clone()).unwrap();
                scope.spawn(move || {
                    for i in 0..LINES {
                        history.record(&line(session, i)).unwrap();
                    }
                });
            }
        });
        let all = read(&dir);
        assert_eq!(all.len(), 2 * LINES);
        for session in ['a', 'b'] {
            let own = all.iter().filter(|l| l.starts_with(session)).cloned();
            assert!(own.eq((0..LINES).map(|i| line(session, i))), "{session}");
        }
    }

    #[test]
    fn a_session_reads_the_whole_lines_of_the_files_end() {
        let lines: Vec<String> = (0..200_000).map(|i| format!("echo {i:06}")).collect();
        let entries = reading(lines.join("\n").as_bytes());
        assert!(!entries.is_empty() && entries.len() < lines.len());
        assert_eq!(entries, lines[lines.len() - entries.len()..]);
    }

    /// A directory in the file's place, for a disk that takes no write.
    #[test]
    fn failed_writes_are_told_once_and_each_line_is_tried() {
        let dir = OwnDir::for_test("history").unwrap();
        let path = dir.path().join(FILE);
        let mut history = History::open(dir.clone()).unwrap();
        for _ in 0..2 {
            std::fs::create_dir(&path).unwrap();
            let why = history.record("lost").unwrap_err();
            assert!(why.contains(FILE), "{why}");
            assert_eq!(history.record("lost too"), Ok(()));
            std::fs::remove_dir(&path).unwrap();
            assert_eq!(history.record("kept"), Ok(()));
            assert_eq!(read(&dir), ["kept"]);
            std::fs::remove_file(&path).unwrap();
        }
        assert_eq!(history.entries.len(), 6);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_files_place_is_refused() {
        let dir = OwnDir::for_test("history").unwrap();
        std::os::unix::fs::symlink("elsewhere", dir.path().join(FILE)).unwrap();
        let why = History::open(dir.clone()).err().unwrap().to_string();
        assert!(why.contains("is a link"), "{why}");
    }

    #[test]
    fn a_search_finds_the_latest_first_and_once_each() {
        let mut history = History::default();
        for line in ["git a", "ls", "git b", "git a", "git"] {
            history.record(line).unwrap();
        }
        for (prefix, limit, found) in [
            ("git", None, &["git", "git a", "git b"][..]),
            ("git ", Some(1), &["git a"]),
            ("", Some(2), &["git", "git a"]),
            ("cd", None, &[]),
        ] {
            assert_eq!(
                history.matching(prefix, limit),
                found,
                "{prefix:?} {limit:?}"
            );
        }
    }
}
