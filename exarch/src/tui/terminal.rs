use std::io::{self, Stdout};
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::{
    cursor::Show,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    style::Print,
    terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
        supports_keyboard_enhancement,
    },
};
use ral_core::external_editor::{EditorCommand, admit_draft, after_cleanup, read_draft};
use ral_core::own::OwnDir;
use ral_core::path::{Visibility, XdgKind};
use ratatui::{Terminal, backend::CrosstermBackend};

use crate::app::EXARCH;
use crate::redirect::{Stderr, stderr_to};
use crate::site::{Silent, site};

pub type Term = Terminal<CrosstermBackend<Stdout>>;

/// Whether the kitty enhancement flags are pushed, so the pop runs exactly once
/// however often `restore_terminal_modes` does.
static KBD_ENHANCED: AtomicBool = AtomicBool::new(false);

/// Apply the TUI's terminal modes to the current `stdout`.  Separate from
/// [`enter_terminal_modes`] so the `C-x C-e` hatch can re-enter them after
/// the child editor exits, without building a second [`Term`].
pub(super) fn apply_terminal_modes() -> io::Result<()> {
    enable_raw_mode()?;
    #[cfg(unix)]
    never_wait_in_a_read()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture,
        // Any-motion reporting (DECSET 1003), so the hover dial follows a
        // pointer with no button held.  Crossterm has no typed command for it.
        Print("\x1b[?1003h"),
    )?;
    // Without the protocol the emacs keymap's Meta chords never reach crossterm
    // as ALT events.  A terminal lacking it ignores the sequence, but legacy
    // conhost fails the push itself, which would take startup down — so probe,
    // and lose the Meta chords rather than refuse to open.
    if supports_keyboard_enhancement().unwrap_or(false) {
        execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
        KBD_ENHANCED.store(true, Ordering::Release);
    }
    Ok(())
}

/// A read of the terminal returns at once, though it has nothing: crossterm reads on after an
/// unfinished escape sequence, such as Alt-[ sends.
#[cfg(unix)]
fn never_wait_in_a_read() -> io::Result<()> {
    use rustix::termios::{OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};
    let mut modes = tcgetattr(rustix::stdio::stdout())?;
    modes.special_codes[SpecialCodeIndex::VMIN] = 0;
    Ok(tcsetattr(
        rustix::stdio::stdout(),
        OptionalActions::Now,
        &modes,
    )?)
}

/// The terminal's next event, waiting at most `timeout`, in whole milliseconds.
///
/// # Errors
/// The terminal has closed, or could not be read.
pub(super) fn next_event(timeout: Duration) -> io::Result<Option<Event>> {
    if ral_core::io::stdout_abandoned() {
        return Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "the terminal has closed",
        ));
    }
    let millis = u64::try_from(timeout.as_micros().div_ceil(1000)).unwrap_or(u64::MAX);
    // Crossterm spins through a part of a millisecond, and given no time reads nothing.
    let timeout = Duration::from_millis(millis) + Duration::from_micros(100);
    event::poll(timeout)?.then(event::read).transpose()
}

pub fn enter_terminal_modes() -> io::Result<Term> {
    apply_terminal_modes()?;
    let mut term = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    term.hide_cursor()?;
    Ok(term)
}

pub(super) fn restore_terminal_modes() {
    if KBD_ENHANCED.swap(false, Ordering::AcqRel) {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    // One `execute!` per step: it chains commands with `.and_then`, so a single
    // failing write inside a batch would swallow every later one and could
    // strand the console in the alternate screen or still capturing the mouse.
    let _ = execute!(io::stdout(), Show);
    // Any-motion reporting off, balancing the raw enable in `apply_terminal_modes`.
    let _ = execute!(io::stdout(), Print("\x1b[?1003l"));
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    let _ = execute!(io::stdout(), LeaveAlternateScreen);
    let _ = disable_raw_mode();
}

/// Drafts live in exarch's cache, beside its scratch subtree, never inside it:
/// the built-in grants leave the cache read-only and only scratch writable.
fn draft_dir() -> Result<OwnDir, String> {
    EXARCH
        .own(XdgKind::Cache)
        .and_then(|cache| cache.make_dir("editor-drafts"))
        .map_err(|e| format!("could not open editor draft directory: {e}"))
}

/// How long a draft stays that a window left which was killed or lost its terminal, or that
/// could not be read back.
const DRAFT_LIFETIME: Duration = Duration::from_hours(30 * 24);

fn editor_command() -> Result<EditorCommand, String> {
    EditorCommand::select(
        ral_core::host::var("VISUAL").as_deref(),
        ral_core::host::var("EDITOR").as_deref(),
    )
    .map_err(|e| format!("cannot run the external editor: {e}"))
}

/// A secret draft file.  [`Self::remove`] consumes it, so it is attempted once.
struct DraftFile {
    dir: OwnDir,
    name: String,
}

impl DraftFile {
    fn create(dir: OwnDir, text: &str) -> Result<Self, String> {
        let bytes = admit_draft(text).map_err(|e| format!("could not write editor draft: {e}"))?;
        for entry in dir.list().unwrap_or_default() {
            let age = entry.stat.mtime.and_then(|mtime| mtime.elapsed().ok());
            if age.is_some_and(|age| age > DRAFT_LIFETIME) {
                let _ = dir.remove(&entry.name);
            }
        }
        let name = format!("prompt-{}.md", std::process::id());
        let (name, _) = dir
            .write_beside(&name, bytes, Visibility::Secret)
            .map_err(|e| format!("could not create secret editor draft: {e}"))?;
        Ok(Self { dir, name })
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(&self.name)
    }

    fn read(&self) -> Result<String, String> {
        (self.dir.open(&self.name).map_err(|e| e.to_string()))
            .and_then(|file| read_draft(file).map_err(|e| e.to_string()))
            .map_err(|e| format!("could not read editor draft: {e}"))
    }

    fn remove(self) -> Result<(), String> {
        // An editor's backup or swap file has the draft's name in its own.
        for name in self.dir.names().unwrap_or_default() {
            if name != self.name && name.contains(&self.name) {
                let _ = self.dir.remove(&name);
            }
        }
        self.dir.remove(&self.name).map_err(|e| {
            format!(
                "could not remove secret editor draft at {}: {e}; remove it manually",
                ral_core::path::shown(self.path()),
            )
        })
    }

    /// Lend the draft to `edit` and, where the editor ended well, read it back.
    /// Then remove it, however that went, but keep what cannot be read back, and
    /// all where the terminal is lost: the editor may have saved into it.
    fn edit(
        self,
        edit: impl FnOnce(&Self) -> io::Result<Result<(), String>>,
    ) -> io::Result<Result<String, String>> {
        let edited = panic::catch_unwind(AssertUnwindSafe(|| {
            edit(&self).map(|ended| ended.map(|()| self.read()))
        }));
        let kept = |why: String| {
            let path = ral_core::path::shown(self.path());
            format!("{why}; what you wrote stays in {path}")
        };
        match edited {
            Ok(Ok(Ok(Err(unread)))) => Ok(Err(kept(unread))),
            Ok(Err(terminal)) => Err(io::Error::new(terminal.kind(), kept(terminal.to_string()))),
            Ok(Ok(edited)) => Ok(after_cleanup(edited.flatten(), self.remove(), joined)),
            Err(payload) => {
                if let Err(removal) = self.remove() {
                    ral_core::errln!("{removal}");
                }
                panic::resume_unwind(payload)
            }
        }
    }
}

fn joined(first: String, second: String) -> String {
    [first, second].join("; ")
}

/// Restores the terminal modes when dropped, by a panic too.
struct RestoreOnDrop;

impl RestoreOnDrop {
    fn suspend() -> Self {
        restore_terminal_modes();
        Self
    }

    fn resume(self) -> io::Result<()> {
        apply_terminal_modes()?;
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for RestoreOnDrop {
    fn drop(&mut self) {
        restore_terminal_modes();
    }
}

fn run_editor(
    command: &EditorCommand,
    stderr: Stdio,
    draft: &DraftFile,
) -> io::Result<Result<(), String>> {
    let terminal = RestoreOnDrop::suspend();
    let mut cmd = site!(
        Silent::EditorCompose,
        std::process::Command::new(command.program())
    );
    cmd.args(command.args()).arg(draft.path()).stderr(stderr);
    let status = ral_core::process::status(&mut cmd);
    terminal.resume()?;
    Ok(editor_result(command.program(), status))
}

fn editor_result(
    program: &str,
    status: io::Result<std::process::ExitStatus>,
) -> Result<(), String> {
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!(
            "editor {program:?} exited with {status}; draft unchanged"
        )),
        Err(error) => Err(format!(
            "could not run editor {program:?}: {error}; draft unchanged"
        )),
    }
}

/// Restores the terminal modes and the original stderr when dropped, so a panic
/// of the thread that holds it does too, and one of another thread does not.
pub struct TerminalGuard {
    _modes: RestoreOnDrop,
    term: Term,
    // Field order restores stderr last.
    stderr: Stderr,
}

impl TerminalGuard {
    /// Redirect fd 2 to `stderr.log` in `run`, then enter the terminal modes.
    ///
    /// # Errors
    /// If saving stderr, opening the log, redirecting to it, or entering
    /// terminal modes fails; nothing is left half-done.
    pub fn enter(run: &OwnDir) -> io::Result<Self> {
        let stderr = stderr_to(run)?;
        let modes = RestoreOnDrop;
        let term = enter_terminal_modes()?;
        Ok(Self {
            _modes: modes,
            term,
            stderr,
        })
    }

    /// Outer errors mean terminal restoration failed. Inner errors leave the input
    /// unchanged and must be displayed by the caller. Successful text is never submitted.
    pub(super) fn edit_text_in_editor(&self, text: &str) -> io::Result<Result<String, String>> {
        match self.prepare_edit(text) {
            Ok((command, stderr, draft)) => draft.edit(|draft| run_editor(&command, stderr, draft)),
            Err(diagnostic) => Ok(Err(diagnostic)),
        }
    }

    /// Prepare stdio before suspending modes, which never restores parent stderr.
    /// The draft comes last: nothing may fail before [`DraftFile::edit`] owns it.
    fn prepare_edit(&self, text: &str) -> Result<(EditorCommand, Stdio, DraftFile), String> {
        let command = editor_command()?;
        let drafts = draft_dir()?;
        let stderr = (self.stderr.editor_stderr())
            .map_err(|e| format!("could not prepare saved stderr for the external editor: {e}"))?;
        let draft = DraftFile::create(drafts, text)?;
        Ok((command, stderr, draft))
    }

    pub fn term(&mut self) -> &mut Term {
        &mut self.term
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::DraftFile;
    use ral_core::external_editor::MAX_DRAFT_BYTES;
    use ral_core::own::OwnDir;
    use ral_core::path::Visibility;
    use std::time::{Duration, SystemTime};

    #[cfg(unix)]
    mod pty;

    fn draft(name: &str, text: &str) -> (ral_core::own::TestDir, DraftFile) {
        let dir = OwnDir::for_test(name).unwrap();
        let draft = DraftFile::create((*dir).clone(), text).unwrap();
        (dir, draft)
    }

    #[test]
    fn a_draft_is_lossless_secret_and_bounded() {
        let (dir, draft) = draft("editor-draft", "one\r\ntwo\n\n");
        assert_eq!(draft.read().unwrap(), "one\r\ntwo\n\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(draft.path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let over = MAX_DRAFT_BYTES + 1;
        let file = dir.open_write(&draft.name).unwrap();
        file.set_len(over as u64).unwrap();
        let read = draft.read().unwrap_err();
        let written = DraftFile::create((*dir).clone(), &"x".repeat(over));
        for refused in [read, written.err().unwrap()] {
            assert!(refused.contains("16 MiB limit"), "{refused}");
        }
    }

    #[test]
    fn a_draft_is_removed_with_its_backups_however_its_edit_ends() {
        type Edit = fn(&DraftFile) -> std::io::Result<Result<(), String>>;
        let endings: [(Edit, _); 3] = [
            (|draft| Ok(draft.read().map(drop)), None),
            (|_| Ok(Err("editor failed".into())), Some("editor failed")),
            (|_| panic!("the edit unwinds"), Some("unwound")),
        ];
        for (ending, says) in endings {
            let (dir, draft) = draft("editor-ending", "original");
            for backup in [format!("{}~", draft.name), format!(".{}.swp", draft.name)] {
                dir.replace(&backup, b"text", Visibility::Secret).unwrap();
            }
            let edit = std::panic::AssertUnwindSafe(|| draft.edit(ending));
            let ended = match std::panic::catch_unwind(edit) {
                Ok(edited) => edited.unwrap().err(),
                Err(_) => Some("unwound".into()),
            };
            assert_eq!(ended.as_deref(), says);
            assert_eq!(dir.names().unwrap(), Vec::<String>::new());
        }
    }

    #[test]
    fn a_draft_past_its_lifetime_goes_when_the_next_is_made() {
        let dir = OwnDir::for_test("editor-sweep").unwrap();
        for name in ["old", "young"] {
            dir.replace(name, b"left", Visibility::Secret).unwrap();
        }
        let old = std::fs::File::options()
            .write(true)
            .open(dir.path().join("old"))
            .unwrap();
        old.set_modified(SystemTime::now() - Duration::from_hours(31 * 24))
            .unwrap();
        drop(old);
        DraftFile::create((*dir).clone(), "next").unwrap();
        assert!(dir.stat("old").is_none() && dir.stat("young").is_some());
    }

    #[test]
    fn a_draft_that_cannot_be_read_back_or_lost_its_terminal_is_kept_and_named() {
        for lost in [false, true] {
            let (_dir, draft) = draft("editor-unread", "original");
            let path = draft.path();
            let edited = draft.edit(|draft| {
                std::fs::write(draft.path(), b"caf\xe9").unwrap();
                if lost {
                    return Err(std::io::Error::other("no tty"));
                }
                Ok(Ok(()))
            });
            let said = edited.map_or_else(|e| e.to_string(), |edited| edited.unwrap_err());
            assert!(said.ends_with(&ral_core::path::shown(&path)), "{said}");
            assert_eq!(std::fs::read(path).unwrap(), b"caf\xe9");
        }
    }

    #[cfg(unix)]
    #[test]
    fn readback_refuses_symlinks_and_removal_does_not_follow_them() {
        let (dir, draft) = draft("editor-link", "original");
        let path = draft.path();
        dir.remove(&draft.name).unwrap();
        std::os::unix::fs::symlink("nonexistent-target", &path).unwrap();
        assert!(draft.read().unwrap_err().contains("could not read"));
        draft.remove().unwrap();
        assert!(std::fs::symlink_metadata(path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn an_unsuccessful_editor_does_not_return_its_partial_edit() {
        use super::editor_result;
        use std::os::unix::process::ExitStatusExt as _;
        for status in [
            std::process::ExitStatus::from_raw(256),
            std::process::ExitStatus::from_raw(2),
        ] {
            let error = editor_result("editor", Ok(status)).unwrap_err();
            assert!(error.contains("draft unchanged"));
        }
    }
}
