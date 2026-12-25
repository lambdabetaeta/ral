use std::fs::File;
use std::io::{self, Stdout, Write as _};
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Once;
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
use crate::site::{Silent, site};

/// What fd 2 is redirected to: in the run's directory, or an attached window's cache.
const STDERR_LOG: &str = "stderr.log";

pub type Term = Terminal<CrosstermBackend<Stdout>>;

pub static TUI_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Whether the kitty enhancement flags are pushed, so the pop runs exactly once
/// when the panic hook and `Drop` both reach `restore_terminal_modes`.
pub(super) static KBD_ENHANCED: AtomicBool = AtomicBool::new(false);
pub(super) static PANIC_RESTORE_HOOK: Once = Once::new();

pub(super) fn install_panic_restore_hook() {
    PANIC_RESTORE_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if TUI_ACTIVE.swap(false, Ordering::AcqRel) {
                restore_terminal_modes();
            }
            previous(info);
            // Flush before `TerminalGuard::drop` restores fd 2, or the panic
            // message dies in the log file's buffer on abort.
            let _ = std::io::stderr().flush();
        }));
    });
}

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
    /// Written whole, or removed again before the error returns.
    fn create(dir: OwnDir, text: &str) -> Result<Self, String> {
        let bytes = admit_draft(text).map_err(|e| format!("could not write editor draft: {e}"))?;
        let (name, mut file) = dir
            .create_fresh("prompt-", ".md", Visibility::Secret)
            .map_err(|e| format!("could not create secret editor draft: {e}"))?;
        let draft = Self { dir, name };
        let written = file
            .write_all(bytes)
            .map_err(|e| format!("could not write editor draft: {e}"));
        drop(file);
        match written {
            Ok(()) => Ok(draft),
            Err(error) => after_cleanup(Err(error), draft.remove(), joined),
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(&self.name)
    }

    fn read(&self) -> Result<String, String> {
        let file = self
            .dir
            .open(&self.name)
            .map_err(|e| format!("could not read editor draft: {e}"))?;
        read_draft_from(file)
    }

    fn remove(self) -> Result<(), String> {
        self.dir.remove(&self.name).map_err(|e| {
            format!(
                "could not remove secret editor draft at {}: {e}; remove it manually",
                ral_core::path::shown(self.path()),
            )
        })
    }

    /// Lend the draft to `edit`, then remove it: whether `edit` returns, fails
    /// to restore the terminal, or unwinds.
    fn edit<T>(
        self,
        edit: impl FnOnce(&Self) -> io::Result<Result<T, String>>,
    ) -> io::Result<Result<T, String>> {
        let edited = panic::catch_unwind(AssertUnwindSafe(|| edit(&self)));
        let removed = self.remove();
        match edited {
            Ok(Ok(edited)) => Ok(after_cleanup(edited, removed, joined)),
            Ok(Err(terminal)) => Err(match removed {
                Ok(()) => terminal,
                Err(removal) => {
                    io::Error::new(terminal.kind(), joined(terminal.to_string(), removal))
                }
            }),
            Err(payload) => {
                if let Err(removal) = removed {
                    ral_core::errln!("{removal}");
                }
                panic::resume_unwind(payload)
            }
        }
    }
}

fn read_draft_from(reader: impl io::Read) -> Result<String, String> {
    read_draft(reader).map_err(|e| format!("could not read editor draft: {e}"))
}

fn joined(first: String, second: String) -> String {
    [first, second].join("; ")
}

/// Unwinding must leave a cooked terminal, not re-enter the TUI after its hook.
struct EditorTerminal;

impl EditorTerminal {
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

impl Drop for EditorTerminal {
    fn drop(&mut self) {
        restore_terminal_modes();
    }
}

fn run_editor(
    command: &EditorCommand,
    stderr: Stdio,
    draft: &DraftFile,
) -> io::Result<Result<String, String>> {
    let terminal = EditorTerminal::suspend();
    let mut cmd = site!(
        Silent::EditorCompose,
        std::process::Command::new(command.program())
    );
    cmd.args(command.args()).arg(draft.path()).stderr(stderr);
    let status = ral_core::process::status(&mut cmd);
    terminal.resume()?;
    Ok(editor_result(command.program(), status, draft))
}

fn editor_result(
    program: &str,
    status: io::Result<std::process::ExitStatus>,
    draft: &DraftFile,
) -> Result<String, String> {
    match status {
        Ok(status) if status.success() => draft.read(),
        Ok(status) => Err(format!(
            "editor {program:?} exited with {status}; draft unchanged"
        )),
        Err(error) => Err(format!(
            "could not run editor {program:?}: {error}; draft unchanged"
        )),
    }
}

/// Restores terminal modes and, once redirected, the original stderr.
pub struct TerminalGuard {
    term: Term,
    // After `term`: field order restores stderr last.
    stderr: Option<StderrRedirect>,
}

impl TerminalGuard {
    /// Redirect fd 2 to `stderr.log` in `run`, then enter the terminal modes.
    ///
    /// # Errors
    /// If saving stderr, opening the log, redirecting to it, or entering
    /// terminal modes fails; nothing is left half-done.
    pub fn enter(run: &OwnDir) -> io::Result<Self> {
        Self::open(Some(stderr_to(run)?))
    }

    /// Open for model selection without touching a run directory.
    pub(crate) fn picker() -> io::Result<Self> {
        Self::open(None)
    }

    pub(crate) fn redirect(&mut self, run: &OwnDir) -> io::Result<()> {
        if self.stderr.is_some() {
            return Err(io::Error::other("the terminal already holds a stderr log"));
        }
        self.stderr = Some(stderr_to(run)?);
        Ok(())
    }

    fn open(stderr: Option<StderrRedirect>) -> io::Result<Self> {
        install_panic_restore_hook();
        TUI_ACTIVE.store(true, Ordering::Release);
        let term = enter_terminal_modes().inspect_err(|_| {
            restore_terminal_modes();
            TUI_ACTIVE.store(false, Ordering::Release);
        })?;
        Ok(Self { term, stderr })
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
        let stderr = self
            .stderr
            .as_ref()
            .map_or_else(|| Ok(Stdio::inherit()), StderrRedirect::editor_stderr)
            .map_err(|e| format!("could not prepare saved stderr for the external editor: {e}"))?;
        let draft = DraftFile::create(drafts, text)?;
        Ok((command, stderr, draft))
    }

    pub fn term(&mut self) -> &mut Term {
        &mut self.term
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal_modes();
        TUI_ACTIVE.store(false, Ordering::Release);
    }
}

/// Send fd 2 to `stderr.log` in `dir`.
pub(crate) fn stderr_to(dir: &OwnDir) -> io::Result<StderrRedirect> {
    redirect_stderr_to_file(|| dir.append(STDERR_LOG).map_err(io::Error::from))
}

/// fd 2 aliased to a log until drop restores the saved original.  The saved
/// original is cloexec so it never leaks into a child; the redirect itself is
/// inherited on purpose, so a re-execed sandbox helper's traces join the log.
#[cfg(unix)]
pub(crate) struct StderrRedirect {
    saved: std::os::fd::OwnedFd,
}

/// Capture fd 2, then open the log with `open_log` and alias it onto fd 2.
#[cfg(unix)]
fn redirect_stderr_to_file(
    open_log: impl FnOnce() -> io::Result<File>,
) -> io::Result<StderrRedirect> {
    let saved =
        rustix::io::fcntl_dupfd_cloexec(rustix::stdio::stderr(), 0).map_err(io::Error::from)?;
    let log = open_log()?;
    rustix::stdio::dup2_stderr(&log).map_err(io::Error::from)?;
    Ok(StderrRedirect { saved })
}

#[cfg(unix)]
impl StderrRedirect {
    /// Let the original go, so that whoever waits for its end is not held up:
    /// from now on the log is what a drop restores.
    pub(crate) fn keep(&mut self) -> io::Result<()> {
        self.saved = rustix::io::fcntl_dupfd_cloexec(rustix::stdio::stderr(), 0)?;
        Ok(())
    }

    /// A fresh cloexec duplicate of the saved original, for one child.
    fn editor_stderr(&self) -> io::Result<Stdio> {
        rustix::io::fcntl_dupfd_cloexec(&self.saved, 0)
            .map(Stdio::from)
            .map_err(io::Error::from)
    }
}

/// Best-effort: a failure inside the TUI's drop has nowhere useful to surface.
#[cfg(unix)]
impl Drop for StderrRedirect {
    fn drop(&mut self) {
        let _ = rustix::stdio::dup2_stderr(&self.saved);
    }
}

/// Windows has no single fd table to `dup2` onto, so both stderr slots are
/// redirected: `STD_ERROR_HANDLE`, which `std::io::stderr` reads on every write
/// and `Stdio::inherit()` children receive, and CRT fd 2, which linked C uses.
///
/// `SetStdHandle` stores `log` without owning it, so the redirect owns `log`
/// until its drop has restored the slot.
#[cfg(windows)]
pub(crate) struct StderrRedirect {
    /// `None` when the original slot was absent or stale.
    saved_std: Option<std::os::windows::io::OwnedHandle>,
    saved_crt_fd: libc::c_int,
    log: std::os::windows::io::OwnedHandle,
}

/// Capture both slots, then open the log with `open_log` and redirect them.
/// Capture comes first: even the log's open could reuse a stale handle value.
#[cfg(windows)]
fn redirect_stderr_to_file(
    open_log: impl FnOnce() -> io::Result<File>,
) -> io::Result<StderrRedirect> {
    use std::os::windows::io::{AsRawHandle as _, IntoRawHandle as _, OwnedHandle};
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};

    let saved_std = snapshot_std_stderr()?;
    let log = OwnedHandle::from(open_log()?);
    // `_open_osfhandle` gives its handle to the fd it creates; closing that fd
    // must not close the handle `SetStdHandle` holds.
    let crt_handle = log.try_clone()?;
    // SAFETY: `crt_handle` is live; the CRT adopts it only on success.
    // `O_BINARY` stops the CRT rewriting `\n` against Rust's raw writes.
    let crt_fd = unsafe {
        libc::open_osfhandle(
            crt_handle.as_raw_handle() as isize,
            libc::O_APPEND | libc::O_BINARY,
        )
    };
    if crt_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let _adopted_by_crt = crt_handle.into_raw_handle();

    // SAFETY: fd 2 is always a valid CRT fd in a normal process.
    let saved_crt_fd = unsafe { libc::dup(2) };
    if saved_crt_fd < 0 {
        let e = io::Error::last_os_error();
        // SAFETY: `crt_fd` is this call's own.
        unsafe { libc::close(crt_fd) };
        return Err(e);
    }
    // SAFETY: both fds are live; the CRT analogue of Unix's `dup2_stderr`.
    let r = unsafe { libc::dup2(crt_fd, 2) };
    let e = (r < 0).then(io::Error::last_os_error);
    // SAFETY: `crt_fd` is this call's own; on success fd 2 holds a duplicate.
    unsafe { libc::close(crt_fd) };
    if let Some(e) = e {
        // SAFETY: `saved_crt_fd` is this call's own.
        unsafe { libc::close(saved_crt_fd) };
        return Err(e);
    }

    let redirect = StderrRedirect {
        saved_std,
        saved_crt_fd,
        log,
    };
    // SAFETY: `redirect.log` stays open until the slot is restored.
    if unsafe { SetStdHandle(STD_ERROR_HANDLE, redirect.log.as_raw_handle()) } == 0 {
        // Dropping `redirect` undoes the CRT redirect.
        return Err(io::Error::last_os_error());
    }
    Ok(redirect)
}

/// An owned noninheritable duplicate of `STD_ERROR_HANDLE`, or `None` when the
/// slot is absent or stale.
#[cfg(windows)]
fn snapshot_std_stderr() -> io::Result<Option<std::os::windows::io::OwnedHandle>> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_HANDLE, FALSE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: reading the standard-handle slot does not dereference its value.
    let original = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if original.is_null() || original == INVALID_HANDLE_VALUE {
        return Ok(None);
    }
    let mut duplicate = std::ptr::null_mut();
    // SAFETY: DuplicateHandle validates even a stale original; only success
    // creates an owned handle. Neither handle is made inheritable here.
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            original,
            GetCurrentProcess(),
            &raw mut duplicate,
            0,
            FALSE,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_INVALID_HANDLE.cast_signed()) {
            return Ok(None);
        }
        return Err(io::Error::new(
            error.kind(),
            format!("could not save pre-TUI stderr: {error}"),
        ));
    }
    // SAFETY: DuplicateHandle succeeded; this new noninheritable handle is ours.
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(duplicate) }))
}

#[cfg(windows)]
impl StderrRedirect {
    /// A fresh duplicate of the saved original for one child, or discard when
    /// there was none.
    fn editor_stderr(&self) -> io::Result<Stdio> {
        self.saved_std
            .as_ref()
            .map_or_else(|| Ok(Stdio::null()), |h| h.try_clone().map(Stdio::from))
    }
}

/// Best-effort: a failure inside the TUI's drop has nowhere useful to surface.
#[cfg(windows)]
impl Drop for StderrRedirect {
    fn drop(&mut self) {
        use std::os::windows::io::IntoRawHandle;
        use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};

        // SAFETY: `saved_crt_fd` is this redirect's own `_dup` of fd 2.
        unsafe {
            libc::dup2(self.saved_crt_fd, 2);
            libc::close(self.saved_crt_fd);
        }
        // After `_dup2`, which also rewrites the slot. `SetStdHandle` does not
        // take ownership, so the snapshot is leaked into the slot.
        let saved = self
            .saved_std
            .take()
            .map_or(std::ptr::null_mut(), IntoRawHandle::into_raw_handle);
        // SAFETY: `saved` is null or a live handle nothing else owns.
        unsafe { SetStdHandle(STD_ERROR_HANDLE, saved) };
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::DraftFile;
    use ral_core::external_editor::MAX_DRAFT_BYTES;
    use ral_core::own::OwnDir;

    #[cfg(unix)]
    mod closed;
    mod stderr;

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
    fn a_draft_is_removed_however_its_edit_ends() {
        type Edit = fn(&DraftFile) -> std::io::Result<Result<(), String>>;
        let endings: [(Edit, _); 4] = [
            (|draft| Ok(draft.read().map(drop)), None),
            (|_| Ok(Err("editor failed".into())), Some("editor failed")),
            (|_| Err(std::io::Error::other("no tty")), Some("no tty")),
            (|_| panic!("the edit unwinds"), Some("unwound")),
        ];
        for (ending, says) in endings {
            let (_dir, draft) = draft("editor-ending", "original");
            let path = draft.path();
            let edit = std::panic::AssertUnwindSafe(|| draft.edit(ending));
            let ended = match std::panic::catch_unwind(edit) {
                Ok(Ok(edited)) => edited.err(),
                Ok(Err(terminal)) => Some(terminal.to_string()),
                Err(_) => Some("unwound".into()),
            };
            assert_eq!(ended.as_deref(), says);
            assert!(!path.exists());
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
        let (_dir, draft) = draft("editor-cancel", "partial edit");
        for status in [
            std::process::ExitStatus::from_raw(256),
            std::process::ExitStatus::from_raw(2),
        ] {
            let error = editor_result("editor", Ok(status), &draft).unwrap_err();
            assert!(error.contains("draft unchanged"));
        }
        draft.remove().unwrap();
    }
}
