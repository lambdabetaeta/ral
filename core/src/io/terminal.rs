//! Terminal capabilities, probed once at shell start and never re-queried.
//!
//! Each capability is a pure probe over a `TerminalEnv` record, so tests can
//! drive it as data, paired with a `ui_*_ok` predicate that mixes the raw bit
//! with the active mode and `NO_COLOR` policy.  Each frontend [`seat`]s its
//! probe once; every colour decision in the process reads that one seat, via
//! [`stderr_color`] or [`ui_color`].
//!
//! [`seat`]: TerminalState::seat

use crate::data::FOValue;
use crate::host;
use crate::ty::{Binders, Scheme, Ty, closed_record};
use std::sync::{Arc, OnceLock};
use strum::{IntoStaticStr, VariantArray};

mod stderr;

pub use stderr::{cmd_error, shell_warning};

static SEATED: OnceLock<TerminalState> = OnceLock::new();

/// Whether stderr (diagnostics, errors, warnings) may carry colour.
///
/// Before any seat, one `Auto` probe of this process's own fds answers, so an
/// early-startup error still colours; it is kept apart so a later seat wins.
pub fn stderr_color() -> bool {
    static UNSEATED: OnceLock<TerminalState> = OnceLock::new();
    SEATED
        .get()
        .unwrap_or_else(|| {
            UNSEATED.get_or_init(|| TerminalState::probe_with_mode(InteractiveMode::Auto))
        })
        .stderr_ansi_ok()
}

/// Whether stdout (REPL value output, help) may carry colour.  Stdout can be
/// piped into a pager while stderr stays a tty.  False until seated: only a
/// front end has a UI.
pub fn ui_color() -> bool {
    SEATED.get().is_some_and(TerminalState::ui_ansi_ok)
}

/// Frontend operating mode, resolved from `RAL_INTERACTIVE_MODE` at startup.
///
/// `Auto` gates on the capability bits; `Minimal` forces every round-trip and
/// every ANSI emission off; `Full` forces ANSI on even for a piped stdout, for
/// a wrapper that understands the escapes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum InteractiveMode {
    #[default]
    Auto,
    Minimal,
    Full,
}
crate::label!(InteractiveMode);

impl InteractiveMode {
    /// Parse the `RAL_INTERACTIVE_MODE` value; an unknown one falls back to
    /// `Auto` and returns a warning for the caller to surface once.
    pub fn parse(raw: Option<&str>) -> (Self, Option<String>) {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            None | Some("" | "auto") => (Self::Auto, None),
            Some("minimal" | "dumb" | "plain") => (Self::Minimal, None),
            Some("full") => (Self::Full, None),
            Some(other) => (
                Self::Auto,
                Some(format!(
                    "unknown RAL_INTERACTIVE_MODE '{other}', using auto"
                )),
            ),
        }
    }

    pub(crate) fn is_minimal(self) -> bool {
        matches!(self, Self::Minimal)
    }
}

/// Terminal capabilities as they stood at process entry.
///
/// The `startup_*_tty` bits answer "was ral launched at a terminal?", never "is
/// fd N a tty right now".  Consult an output bit only when the matching
/// `Sink` is `Stdout`/`Stderr`: a `>file` redirect parks elsewhere.  Stdin
/// needs no such guard; a non-tty fd 0 is a `Source::Reader` from startup.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "independent facts")]
pub struct TerminalState {
    pub(crate) startup_stdin_tty: bool,
    pub(crate) startup_stdout_tty: bool,
    pub(crate) startup_stderr_tty: bool,
    /// ral's process group owned the controlling terminal's foreground, and so
    /// the mint condition for the session's
    /// [`TerminalLease`](crate::process::TerminalLease): an interactive REPL or
    /// a script launched at a terminal gets one, a piped `ral -c` or a
    /// backgrounded `ral … &` does not.  False when stdin is not a tty.
    pub startup_foreground: bool,
    /// stdout is a tty and TERM says ANSI works, or the mode is `Full`.
    pub(crate) supports_ansi: bool,
    /// TERM says stderr's terminal accepts ANSI.  Snapshotted here so
    /// `stderr_ansi_ok` never has to live-query.
    pub(crate) stderr_ansi_capable: bool,
    pub(crate) no_color: bool,
    pub(crate) is_tmux: bool,
    pub(crate) is_asciinema: bool,
    pub(crate) is_ci: bool,
    pub(crate) truecolor: bool,
    /// The host terminal honours both OSC 8 hyperlinks and OSC 52 clipboard
    /// writes (see [`hyperlinks`](Self::hyperlinks),
    /// [`clipboard_write`](Self::clipboard_write)).
    pub(crate) modern_osc: bool,
    pub(crate) mode: InteractiveMode,
}

crate::record!(TerminalState {
    startup_stdin_tty: "startup-stdin-tty",
    startup_stdout_tty: "startup-stdout-tty",
    startup_stderr_tty: "startup-stderr-tty",
    startup_foreground: "startup-foreground",
    supports_ansi: "supports-ansi",
    stderr_ansi_capable: "stderr-ansi-capable",
    no_color: "no-color",
    is_tmux: "is-tmux",
    is_asciinema: "is-asciinema",
    is_ci: "is-ci",
    truecolor: "truecolor",
    modern_osc: "modern-osc",
    mode: "mode",
});

impl TerminalState {
    /// Seat this snapshot as the process's one terminal.  The first call wins.
    pub fn seat(self) {
        let _ = SEATED.set(self);
    }

    /// Probe in the mode `RAL_INTERACTIVE_MODE` names.  The env var is read
    /// here, beside the type defining the modes, rather than respelled in each
    /// frontend.
    pub fn probe_from_env() -> (InteractiveMode, Self, Option<String>) {
        let raw = host::var("RAL_INTERACTIVE_MODE");
        let (mode, warn) = InteractiveMode::parse(raw.as_deref());
        (mode, Self::probe_with_mode(mode), warn)
    }

    /// Query the OS and environment.  Callers [`seat`](Self::seat) the result
    /// so process-wide colour gating agrees with this snapshot.
    pub(crate) fn probe_with_mode(mode: InteractiveMode) -> Self {
        let (startup_stdin_tty, startup_stdout_tty, startup_stderr_tty) = probe_isatty();
        let startup_foreground = probe_foreground(startup_stdin_tty);
        let env = TerminalEnv::from_process();

        let supports_ansi = ansi_supported(mode, startup_stdout_tty);
        let stderr_ansi_capable =
            matches!(mode, InteractiveMode::Full) || anstyle_query::term_supports_ansi_color();

        Self {
            startup_stdin_tty,
            startup_stdout_tty,
            startup_stderr_tty,
            startup_foreground,
            supports_ansi,
            stderr_ansi_capable,
            no_color: anstyle_query::no_color(),
            is_tmux: host::var_os("TMUX").is_some(),
            is_asciinema: host::var_os("ASCIINEMA_REC").is_some(),
            is_ci: anstyle_query::is_ci(),
            truecolor: env.advertises_truecolor(),
            modern_osc: env.recognises_modern_osc(),
            mode,
        }
    }

    /// OSC 8 hyperlinks are recognised by the host terminal.
    pub(crate) fn hyperlinks(&self) -> bool {
        self.modern_osc
    }

    /// OSC 52 clipboard *write* is recognised.  Read is deliberately unprobed:
    /// too many terminals gate it behind a permission prompt.
    pub(crate) fn clipboard_write(&self) -> bool {
        self.modern_osc
    }

    /// Bracketed paste follows `supports_ansi` rather than costing a
    /// round-trip query: it is universal in modern ANSI terminals.
    pub(crate) fn bracketed_paste(&self) -> bool {
        self.supports_ansi
    }

    // ── Policy predicates ─────────────────────────────────────────────────
    //
    // Each `ui_*_ok` is "raw capability bit ∧ mode/user policy".  Code that
    // must override the policy — forcing OSC 8 while debugging, say — reads
    // the raw field instead.

    /// UI may emit styling.
    pub fn ui_ansi_ok(&self) -> bool {
        !self.mode.is_minimal() && self.supports_ansi && !self.no_color
    }

    /// UI may write control sequences (cursor motion, mode switches, OSC).
    /// `NO_COLOR` does not block them: they are structure, not color.
    pub fn ui_controls_ok(&self) -> bool {
        self.startup_stdout_tty && !self.mode.is_minimal()
    }

    /// 24-bit foreground/background colors may be emitted.
    pub(crate) fn ui_truecolor_ok(&self) -> bool {
        self.ui_ansi_ok() && self.truecolor
    }

    /// OSC 8 hyperlinks may be emitted.
    pub fn ui_hyperlinks_ok(&self) -> bool {
        self.ui_controls_ok() && self.hyperlinks()
    }

    /// Set the terminal's title to `title`, where control sequences may be
    /// written.
    pub fn set_title(&self, title: &str) {
        if !self.ui_controls_ok() {
            return;
        }
        use std::io::Write;
        let mut stdout = std::io::stdout();
        let _ = stdout.write_all(super::ansi::osc_set_title(title).as_bytes());
        let _ = stdout.flush();
    }

    /// OSC 52 clipboard writes may be emitted.
    pub fn ui_clipboard_write_ok(&self) -> bool {
        self.ui_controls_ok() && self.clipboard_write()
    }

    /// Bracketed-paste mode may be enabled by the line editor.
    pub(crate) fn ui_bracketed_paste_ok(&self) -> bool {
        self.ui_controls_ok() && self.bracketed_paste()
    }

    /// Diagnostics may emit ANSI.  Separate from `ui_ansi_ok` because stderr
    /// can be a tty while stdout is piped to a pager, and errors should still
    /// be colored there.
    pub(crate) fn stderr_ansi_ok(&self) -> bool {
        !self.mode.is_minimal()
            && !self.no_color
            && self.startup_stderr_tty
            && self.stderr_ansi_capable
    }

    /// The `TERMINAL` host record.
    pub fn record(&self) -> FOValue {
        FOValue::Map {
            entries: TERMINAL_FIELDS
                .iter()
                .map(|(name, field)| ((*name).to_owned(), field.value(self)))
                .collect(),
        }
    }

    /// The closed record type scheme of [`record`](Self::record).
    pub fn scheme() -> Arc<Scheme> {
        let fields = TERMINAL_FIELDS
            .iter()
            .map(|(name, field)| (*name, field.ty()))
            .collect::<Vec<_>>();
        Binders::close(|_| closed_record(&fields))
    }
}

enum TerminalField {
    Flag(fn(&TerminalState) -> bool),
    Mode,
}

impl TerminalField {
    fn value(&self, terminal: &TerminalState) -> FOValue {
        match self {
            Self::Flag(read) => FOValue::Bool {
                value: read(terminal),
            },
            Self::Mode => FOValue::String {
                value: match terminal.mode {
                    InteractiveMode::Auto => "auto",
                    InteractiveMode::Minimal => "minimal",
                    InteractiveMode::Full => "full",
                }
                .to_owned(),
            },
        }
    }

    fn ty(&self) -> Ty {
        match self {
            Self::Flag(_) => Ty::bool(),
            Self::Mode => Ty::string(),
        }
    }
}

const TERMINAL_FIELDS: &[(&str, TerminalField)] = &[
    ("stdin-tty", TerminalField::Flag(|t| t.startup_stdin_tty)),
    ("stdout-tty", TerminalField::Flag(|t| t.startup_stdout_tty)),
    ("stderr-tty", TerminalField::Flag(|t| t.startup_stderr_tty)),
    ("supports-ansi", TerminalField::Flag(|t| t.supports_ansi)),
    ("no-color", TerminalField::Flag(|t| t.no_color)),
    ("is-tmux", TerminalField::Flag(|t| t.is_tmux)),
    ("is-asciinema", TerminalField::Flag(|t| t.is_asciinema)),
    ("is-ci", TerminalField::Flag(|t| t.is_ci)),
    ("truecolor", TerminalField::Flag(|t| t.truecolor)),
    ("hyperlinks", TerminalField::Flag(TerminalState::hyperlinks)),
    (
        "clipboard-write",
        TerminalField::Flag(TerminalState::clipboard_write),
    ),
    (
        "bracketed-paste",
        TerminalField::Flag(TerminalState::bracketed_paste),
    ),
    ("ui-ansi-ok", TerminalField::Flag(TerminalState::ui_ansi_ok)),
    (
        "ui-truecolor-ok",
        TerminalField::Flag(TerminalState::ui_truecolor_ok),
    ),
    (
        "ui-hyperlinks-ok",
        TerminalField::Flag(TerminalState::ui_hyperlinks_ok),
    ),
    (
        "ui-clipboard-write-ok",
        TerminalField::Flag(TerminalState::ui_clipboard_write_ok),
    ),
    (
        "ui-bracketed-paste-ok",
        TerminalField::Flag(TerminalState::ui_bracketed_paste_ok),
    ),
    ("mode", TerminalField::Mode),
];

// ── isatty and ANSI gating ────────────────────────────────────────────────

/// Whether stdin is a terminal (a console, on Windows) right now.
pub fn stdin_is_terminal() -> bool {
    #[cfg(unix)]
    {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal()
    }
    #[cfg(windows)]
    {
        is_console(STD_INPUT_HANDLE)
    }
}

/// `(stdin, stdout, stderr)` tty membership at process entry.
fn probe_isatty() -> (bool, bool, bool) {
    #[cfg(unix)]
    {
        use std::io::IsTerminal;
        (
            stdin_is_terminal(),
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal(),
        )
    }
    #[cfg(windows)]
    {
        (
            stdin_is_terminal(),
            is_console(STD_OUTPUT_HANDLE),
            is_console(STD_ERROR_HANDLE),
        )
    }
}

/// `tcgetpgrp(stdin) == getpgrp()`, and `false` whenever stdin is not a tty.
///
/// Windows has no `tcsetpgrp` and shares a console between attached processes,
/// so a console-attached shell counts as owning the foreground there.
fn probe_foreground(stdin_tty: bool) -> bool {
    #[cfg(unix)]
    {
        stdin_tty
            && rustix::termios::tcgetpgrp(rustix::stdio::stdin())
                .is_ok_and(|fg| fg == rustix::process::getpgrp())
    }
    #[cfg(not(unix))]
    {
        stdin_tty
    }
}

/// ANSI styling is acceptable on stdout: `Full` forces it on even when piped,
/// `Minimal` off, `Auto` defers to TERM and isatty.
fn ansi_supported(mode: InteractiveMode, stdout_tty: bool) -> bool {
    match mode {
        InteractiveMode::Full => true,
        InteractiveMode::Minimal => false,
        InteractiveMode::Auto => stdout_tty && anstyle_query::term_supports_ansi_color(),
    }
}

// ── Environment snapshot for the capability probes ────────────────────────

/// The env the capability probes consult, captured once so each probe is a
/// pure function of data that a test can build as a literal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TerminalEnv {
    term: Option<String>,
    term_program: Option<String>,
    colorterm: Option<String>,
    vte_version: Option<String>,
    kitty_window_id: bool,
    wt_session: bool,
}

impl TerminalEnv {
    fn from_process() -> Self {
        Self {
            term: host::var("TERM"),
            term_program: host::var("TERM_PROGRAM"),
            colorterm: host::var("COLORTERM"),
            vte_version: host::var("VTE_VERSION"),
            kitty_window_id: host::var_os("KITTY_WINDOW_ID").is_some(),
            wt_session: host::var_os("WT_SESSION").is_some(),
        }
    }

    /// `COLORTERM` is the de-facto 24-bit signal every major terminal honours.
    fn advertises_truecolor(&self) -> bool {
        matches!(self.colorterm.as_deref(), Some("truecolor" | "24bit"))
    }

    /// The host is in the cohort honouring both OSC 8 and OSC 52; any one
    /// signal suffices.  5000 is VTE 0.50, the first release with hyperlinks.
    fn recognises_modern_osc(&self) -> bool {
        self.term_program_is_modern()
            || self.term_is_modern()
            || self.vte_version_at_least(5000)
            || self.kitty_window_id
            || self.wt_session
    }

    fn term_program_is_modern(&self) -> bool {
        matches!(
            self.term_program.as_deref(),
            Some("iTerm.app" | "WezTerm" | "vscode" | "ghostty"),
        )
    }

    fn term_is_modern(&self) -> bool {
        matches!(
            self.term.as_deref(),
            Some("xterm-kitty" | "foot" | "xterm-ghostty"),
        )
    }

    fn vte_version_at_least(&self, minimum: u32) -> bool {
        self.vte_version
            .as_deref()
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(|n| n >= minimum)
    }
}

// ── Windows console: TTY detection and VTP setup ──────────────────────────

#[cfg(windows)]
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    SetConsoleMode,
};

/// Snapshot stdin's console mode for [`restore_console_mode`] — the Windows
/// counterpart of `tcgetattr`, and used the same way by the REPL's panic hook
/// to undo raw mode before writing a crash log. `None` when stdin is not a
/// console.
#[cfg(windows)]
#[allow(
    clippy::too_long_first_doc_paragraph,
    reason = "the summary is one sentence with no interior stop: its only seam is an em dash, so a paragraph break there would leave rustdoc's item list an unterminated clause and open the next paragraph with a dangling dash"
)]
pub fn console_mode_snapshot() -> Option<u32> {
    let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode: u32 = 0;
    (unsafe { GetConsoleMode(h, &raw mut mode) } != 0).then_some(mode)
}

/// Restore a mode captured by [`console_mode_snapshot`] onto stdin.
#[cfg(windows)]
pub fn restore_console_mode(mode: u32) {
    let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    unsafe {
        SetConsoleMode(h, mode);
    }
}

/// Windows `isatty`: `GetConsoleMode` succeeds only on a real console handle,
/// never on a pipe, file, or NUL.
#[cfg(windows)]
fn is_console(std_handle: u32) -> bool {
    let h = unsafe { GetStdHandle(std_handle) };
    let mut mode: u32 = 0;
    unsafe { GetConsoleMode(h, &raw mut mode) != 0 }
}

/// Enable ANSI virtual-terminal processing on the stdout and stderr console
/// handles.
///
/// `main` must call this before anything writes an escape: the bundled uutils
/// emit escapes through libc and rely on the host having switched the console
/// into VTP mode first.  A no-op on a handle redirected to a pipe or file.
#[cfg(windows)]
pub fn enable_virtual_terminal_processing() {
    const ENABLE_VTP: u32 = 0x0004;
    for id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let h = unsafe { GetStdHandle(id) };
        let mut mode: u32 = 0;
        if unsafe { GetConsoleMode(h, &raw mut mode) } != 0 {
            unsafe {
                SetConsoleMode(h, mode | ENABLE_VTP);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Base facts only; the derived ones follow from them.  The extra
    /// capabilities ride on `supports_ansi`.
    fn make_state(
        mode: InteractiveMode,
        supports_ansi: bool,
        no_color: bool,
        stdout_tty: bool,
    ) -> TerminalState {
        let extras_allowed = !mode.is_minimal() && supports_ansi;
        TerminalState {
            startup_stdin_tty: stdout_tty,
            startup_stdout_tty: stdout_tty,
            startup_stderr_tty: stdout_tty,
            startup_foreground: stdout_tty,
            supports_ansi,
            stderr_ansi_capable: matches!(mode, InteractiveMode::Full)
                || anstyle_query::term_supports_ansi_color(),
            no_color,
            is_tmux: false,
            is_asciinema: false,
            is_ci: false,
            truecolor: extras_allowed,
            modern_osc: extras_allowed,
            mode,
        }
    }

    #[test]
    fn ui_ansi_ok_gates() {
        assert!(make_state(InteractiveMode::Auto, true, false, true).ui_ansi_ok());
        assert!(!make_state(InteractiveMode::Auto, true, true, true).ui_ansi_ok());
        assert!(!make_state(InteractiveMode::Auto, false, false, true).ui_ansi_ok());
        assert!(!make_state(InteractiveMode::Minimal, true, false, true).ui_ansi_ok());
        // NO_COLOR beats Full: user intent overrides the force.
        assert!(!make_state(InteractiveMode::Full, true, true, true).ui_ansi_ok());
    }

    // ── Capability probes ─────────────────────────────────────────────────

    /// Positional `TerminalEnv` builder; `None` means unset.
    fn env(
        term: Option<&str>,
        term_program: Option<&str>,
        colorterm: Option<&str>,
        vte_version: Option<&str>,
        kitty_window_id: bool,
        wt_session: bool,
    ) -> TerminalEnv {
        TerminalEnv {
            term: term.map(String::from),
            term_program: term_program.map(String::from),
            colorterm: colorterm.map(String::from),
            vte_version: vte_version.map(String::from),
            kitty_window_id,
            wt_session,
        }
    }

    #[test]
    fn modern_osc_recognised_via_vte_version() {
        assert!(env(None, None, None, Some("5000"), false, false).recognises_modern_osc());
        assert!(env(None, None, None, Some("7600"), false, false).recognises_modern_osc());
        assert!(!env(None, None, None, Some("4900"), false, false).recognises_modern_osc());
        assert!(!env(None, None, None, Some("garbage"), false, false).recognises_modern_osc());
    }

    #[test]
    fn ui_hyperlinks_ok_ignores_no_color_but_needs_tty() {
        let mut s = make_state(InteractiveMode::Auto, true, true, true);
        s.modern_osc = true;
        // NO_COLOR is set above; hyperlinks are structure, not color.
        assert!(s.ui_hyperlinks_ok());

        s.startup_stdout_tty = false;
        assert!(!s.ui_hyperlinks_ok(), "non-tty disables hyperlinks");

        s.startup_stdout_tty = true;
        s.mode = InteractiveMode::Minimal;
        assert!(!s.ui_hyperlinks_ok(), "minimal mode disables hyperlinks");
    }

    #[test]
    fn record_and_scheme_cover_every_field_in_all_modes() {
        use crate::ty::{Tail, ValShape};

        let scheme = TerminalState::scheme();
        assert_eq!(scheme.quantified(), &[]);
        assert_eq!(scheme.weak(), &[]);
        let ValShape::Record(fields) = &scheme[scheme.root()].shape else {
            panic!("TERMINAL scheme is a record");
        };
        assert_eq!(fields.tail, Tail::Closed);
        assert_eq!(fields.labels.len(), TERMINAL_FIELDS.len());
        assert_eq!(fields.unique_names().len(), TERMINAL_FIELDS.len());

        let flag = |name: &str, value| (name.to_owned(), FOValue::Bool { value });
        for (mode, mode_text) in [
            (InteractiveMode::Auto, "auto"),
            (InteractiveMode::Minimal, "minimal"),
            (InteractiveMode::Full, "full"),
        ] {
            let terminal = TerminalState {
                startup_stdin_tty: true,
                startup_stdout_tty: true,
                startup_stderr_tty: false,
                startup_foreground: true,
                supports_ansi: true,
                stderr_ansi_capable: false,
                no_color: false,
                is_tmux: true,
                is_asciinema: false,
                is_ci: true,
                truecolor: false,
                modern_osc: true,
                mode,
            };
            let record = terminal.record();
            let ui_ok = !mode.is_minimal();
            let expected = FOValue::Map {
                entries: vec![
                    flag("stdin-tty", true),
                    flag("stdout-tty", true),
                    flag("stderr-tty", false),
                    flag("supports-ansi", true),
                    flag("no-color", false),
                    flag("is-tmux", true),
                    flag("is-asciinema", false),
                    flag("is-ci", true),
                    flag("truecolor", false),
                    flag("hyperlinks", true),
                    flag("clipboard-write", true),
                    flag("bracketed-paste", true),
                    flag("ui-ansi-ok", ui_ok),
                    flag("ui-truecolor-ok", false),
                    flag("ui-hyperlinks-ok", ui_ok),
                    flag("ui-clipboard-write-ok", ui_ok),
                    flag("ui-bracketed-paste-ok", ui_ok),
                    (
                        "mode".to_owned(),
                        FOValue::String {
                            value: mode_text.to_owned(),
                        },
                    ),
                ]
                .into(),
            };
            assert_eq!(record, expected);

            for (name, ix) in &fields.labels {
                let value = record
                    .field(name)
                    .unwrap_or_else(|| panic!("missing field `{name}`"));
                match &scheme[*ix].shape {
                    ValShape::Bool => assert!(value.as_bool().is_some(), "`{name}` must be Bool"),
                    ValShape::String => {
                        assert_eq!(name, "mode");
                        assert_eq!(value.as_str(), Some(mode_text));
                    }
                    other => panic!("unexpected shape {other:?} for `{name}`"),
                }
            }
        }
    }
}
