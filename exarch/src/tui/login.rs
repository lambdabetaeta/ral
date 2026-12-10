//! The `/login` overlay — plan sign-ins from inside a running session.
//!
//! [`LoginOverlay`] is display and input only; the flow runs on a background
//! thread over [`oauth::login_flow`], reporting staged [`LoginPhase`]s as
//! [`Job`]s for the UI loop to apply — the same component/orchestration split
//! `model_picker.rs` makes.

use super::app::{App, CommandCtx, Input, Job, Overlay};
use super::overlay::{self, Anchor};
use super::palette::{CYAN, Col, RED, SLATE};
use super::providers;
use super::text;
use crate::provider::identity::{self, Login};
use crate::provider::oauth::{self, LoginPhase, Method, OAuthToken, SignIn};
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::iter;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use unicode_width::UnicodeWidthStr;

/// Wide enough for an email-handled account beside every method column.
const BODY_W: u16 = 80;
/// The indent every body row shares.
const INDENT: &str = "  ";
/// The cursor's gutter.
const MARKER: Col = Col::wide(2);
/// The column every row's value starts after, so that no value is placed by
/// a hand-counted literal.  Two wider than the longest label.
const LABEL: Col = Col::wide(15);
/// The air before each method column.
const GAP: &str = "   ";

/// Success closes the overlay, so there is no resting "done" mode.
enum Mode {
    Choosing,
    /// `None` until the first phase report lands, an instant after the thread
    /// spawns; it renders as every station pending. No key is live here — the
    /// cancel chord is the only way out.
    Running(Option<LoginPhase>),
    Failed(String),
}

/// One selector row: a login's new account, or one of its accounts by label.
enum Row {
    New(Login),
    Account(OAuthToken, String),
}

impl Row {
    fn login(&self) -> Login {
        match self {
            Self::New(login) => *login,
            Self::Account(token, _) => token.login(),
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::New(_) => "new account",
            Self::Account(_, label) => label,
        }
    }

    fn sign_in(&self, method: Method) -> SignIn {
        match self {
            Self::New(login) => SignIn::New(*login, method),
            Self::Account(token, _) => SignIn::Renew(token.clone(), method),
        }
    }
}

pub(super) struct LoginOverlay {
    rows: Vec<Row>,
    cursor: usize,
    /// The method column last chosen; rows that lack it fall back to their first.
    column: Method,
    mode: Mode,
    /// Whether this phase's value has gone to the terminal's clipboard.
    /// OSC 52 is never acknowledged, so this records what exarch sent, not
    /// what the terminal on the other end of the connection did with it.
    yanked: bool,
    /// The cancel flag of the flow in flight, if one is.
    flow: Option<Arc<AtomicBool>>,
    /// Whether closing returns to `/providers`, which opened this.
    back: bool,
}

impl LoginOverlay {
    /// Per login, a new-account row then its accounts, sorted.
    pub(super) fn new(back: bool) -> Self {
        Self::with_tokens(&oauth::load_all(), back)
    }

    fn with_tokens(tokens: &[OAuthToken], back: bool) -> Self {
        let accounts: Vec<_> = tokens.iter().map(oauth::to_account).collect();
        let mut known: Vec<_> = tokens.iter().zip(&accounts).collect();
        known.sort_by(|(_, a), (_, b)| (&a.handle, &a.id).cmp(&(&b.handle, &b.id)));
        let (known, accounts) = (&known, &accounts);
        let rows = Login::ALL
            .into_iter()
            .flat_map(|login| {
                let existing = known
                    .iter()
                    .filter(move |(token, _)| token.login() == login)
                    .map(|&(token, account)| {
                        Row::Account(token.clone(), identity::label_in_service(account, accounts))
                    });
                iter::once(Row::New(login)).chain(existing)
            })
            .collect();
        Self {
            rows,
            cursor: 0,
            column: Method::Browser,
            mode: Mode::Choosing,
            yanked: false,
            flow: None,
            back,
        }
    }

    /// The cursor row's method: the chosen column if the row offers it.
    fn method(&self) -> Method {
        let offered = oauth::methods(self.rows[self.cursor].login());
        if offered.contains(&self.column) {
            self.column
        } else {
            offered[0]
        }
    }

    fn set_phase(&mut self, phase: LoginPhase) {
        self.mode = Mode::Running(Some(phase));
        self.yanked = false;
    }

    fn set_failed(&mut self, reason: String) {
        self.mode = Mode::Failed(reason);
    }
}

/// What a key press resolved to. No cancel variant: [`Input`] resolves the
/// cancel chord before a key ever reaches [`LoginOverlay::key`].
pub(super) enum LoginAction {
    None,
    Start(SignIn),
    /// Send this phase's one transcribable value to the host clipboard.
    Yank(String),
}

impl LoginOverlay {
    /// Handle one key press, mirroring `Picker::key` in `picker.rs`; movement
    /// wraps.
    pub(super) fn key(&mut self, code: KeyCode) -> LoginAction {
        let n = self.rows.len();
        match &self.mode {
            Mode::Choosing => match code {
                KeyCode::Enter => {
                    let sign_in = self.rows[self.cursor].sign_in(self.method());
                    self.mode = Mode::Running(None);
                    LoginAction::Start(sign_in)
                }
                KeyCode::Down | KeyCode::Tab => {
                    self.cursor = (self.cursor + 1) % n;
                    LoginAction::None
                }
                KeyCode::Up => {
                    self.cursor = (self.cursor + n - 1) % n;
                    LoginAction::None
                }
                KeyCode::Left | KeyCode::Right => {
                    let offered = oauth::methods(self.rows[self.cursor].login());
                    let at = offered
                        .iter()
                        .position(|&m| m == self.method())
                        .unwrap_or_default();
                    let step = if code == KeyCode::Right {
                        1
                    } else {
                        offered.len() - 1
                    };
                    self.column = offered[(at + step) % offered.len()];
                    LoginAction::None
                }
                _ => LoginAction::None,
            },
            Mode::Running(Some(phase)) if code == KeyCode::Char('y') => match phase {
                LoginPhase::AwaitingBrowser { url } => LoginAction::Yank(url.clone()),
                LoginPhase::AwaitingDevice { user_code, .. } => {
                    LoginAction::Yank(user_code.clone())
                }
                LoginPhase::ExchangingCode => LoginAction::None,
            },
            Mode::Running(_) => LoginAction::None,
            Mode::Failed(_) => match code {
                KeyCode::Enter => {
                    self.mode = Mode::Choosing;
                    LoginAction::None
                }
                _ => LoginAction::None,
            },
        }
    }
}

/// One station's state on the phase track. Borrows glyphs from the effort
/// ladder's `GLYPHS` (`picker.rs`), but three-valued: never a ramp, never a tick.
#[derive(Clone, Copy)]
enum Station {
    Pending,
    Active,
    Complete,
}

impl Station {
    fn glyph(self) -> &'static str {
        match self {
            Self::Pending => "·",
            Self::Active => "▆",
            Self::Complete => "█",
        }
    }

    fn style(self) -> Style {
        match self {
            Self::Pending | Self::Complete => {
                Style::default().fg(SLATE).add_modifier(Modifier::DIM)
            }
            Self::Active => hot(),
        }
    }

    fn span(self) -> Span<'static> {
        Span::styled(self.glyph(), self.style())
    }
}

impl LoginOverlay {
    /// Draw the overlay centred on `frame`.
    pub(super) fn render(&self, f: &mut Frame, frame: Rect) {
        let width = overlay::body_width(BODY_W, frame);
        let lines = self.body_lines(usize::from(width), overlay::body_height(frame));
        let body = overlay::draw(
            f,
            frame,
            Anchor::Centre,
            (width, lines.len()),
            " SIGN IN ",
            self.hint(),
        );
        f.render_widget(Paragraph::new(lines), body);
    }

    fn hint(&self) -> &'static str {
        match &self.mode {
            Mode::Choosing => " ↑↓ account · ←→ method · enter sign in · esc cancel ",
            Mode::Failed(_) => " enter retry · esc close ",
            Mode::Running(Some(
                LoginPhase::AwaitingBrowser { .. } | LoginPhase::AwaitingDevice { .. },
            )) => {
                if self.yanked {
                    " copied · esc cancel "
                } else {
                    " y copy · esc cancel "
                }
            }
            Mode::Running(_) => " esc cancel ",
        }
    }

    fn body_lines(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        if height == 0 {
            return Vec::new();
        }
        let (names, columns) = self.layout(width);
        if matches!(self.mode, Mode::Choosing) {
            return self.choosing_lines(width, height, names, columns);
        }
        let (details, required) = self.detail_lines(width);
        let header_rows = height.saturating_sub(required).min(3);
        let mut lines = Vec::new();
        if header_rows > 0 {
            lines.push(self.row_line(self.cursor, true, names, columns));
        }
        if header_rows > 2 {
            lines.push(Line::default());
        }
        if header_rows > 1 {
            lines.push(self.phase_line());
        }
        lines.extend(details.into_iter().take(height.saturating_sub(lines.len())));
        lines
    }

    /// Headings share selector rows, including the first visible row when its
    /// group's original heading has scrolled away. Reserve one clipping row.
    /// Without method columns, the chosen method takes lines below the roster.
    fn choosing_lines(
        &self,
        width: usize,
        height: usize,
        names: Col,
        columns: &[Method],
    ) -> Vec<Line<'static>> {
        let mut method = if columns.is_empty() {
            field("method", self.method().noun(), hot(), width)
        } else {
            Vec::new()
        };
        method.truncate(height.saturating_sub(1));
        let height = height - method.len();
        let clipped = self.rows.len() > height;
        let rows = height.saturating_sub(usize::from(clipped && height > 1));
        let start = self.cursor.saturating_sub(rows.saturating_sub(1));
        let end = (start + rows).min(self.rows.len());
        let mut lines: Vec<_> = (start..end)
            .map(|i| self.row_line(i, i == start, names, columns))
            .collect();
        if clipped && height > 1 {
            lines.push(Line::styled(
                format!("{INDENT}… {start} above · {} below", self.rows.len() - end),
                dim(),
            ));
        }
        lines.extend(method);
        lines
    }

    /// The account column and the method columns beside it. The columns show
    /// only when every name fits whole beside them; otherwise names take all
    /// of `width`'s room and no column is drawn.
    fn layout(&self, width: usize) -> (Col, &'static [Method]) {
        let methods: usize = Method::ALL
            .iter()
            .map(|m| GAP.width() + m.noun().width())
            .sum();
        let room = width.saturating_sub(INDENT.width() + MARKER.cells() + LABEL.cells());
        let widest = Col::of(self.rows.iter().map(Row::label));
        if widest.cells() + methods <= room {
            (widest, &Method::ALL)
        } else {
            (Col::wide(widest.cells().min(room)), &[])
        }
    }

    fn row_line(
        &self,
        index: usize,
        first_visible: bool,
        names: Col,
        columns: &[Method],
    ) -> Line<'static> {
        let row = &self.rows[index];
        let active = self.cursor == index;
        let chosen = active.then(|| self.method());
        let lead = if first_visible || index == 0 || self.rows[index - 1].login() != row.login() {
            row.login().title()
        } else {
            ""
        };
        let marker = if active { "▸" } else { "" };
        let mut spans = vec![
            Span::styled(
                format!("{INDENT}{}{}", MARKER.left(marker), LABEL.left(lead)),
                dim(),
            ),
            Span::styled(
                names.left(&text::elide_middle(row.label(), names.cells())),
                if active { hot() } else { dim() },
            ),
        ];
        let offered = oauth::methods(row.login());
        for &method in columns {
            spans.push(Span::raw(GAP));
            let cell = method.noun();
            spans.push(if !offered.contains(&method) {
                Span::raw(" ".repeat(cell.width()))
            } else if chosen == Some(method) {
                Span::styled(cell, hot())
            } else {
                Span::styled(cell, dim())
            });
        }
        Line::from(spans)
    }

    /// The phase track: `step   █ start   ▆ sign in   · exchange`. Stations
    /// hold their positions and the mapping from [`Mode`] is static — nothing
    /// ticks, nothing sweeps, no elapsed counter.
    fn phase_line(&self) -> Line<'static> {
        let (start, sign_in, exchange) = self.stations();
        Line::from(vec![
            Span::styled(format!("{INDENT}{}", LABEL.left("step")), dim()),
            start.span(),
            Span::styled(" start   ", start.style()),
            sign_in.span(),
            Span::styled(" sign in   ", sign_in.style()),
            exchange.span(),
            Span::styled(" exchange", exchange.style()),
        ])
    }

    fn stations(&self) -> (Station, Station, Station) {
        match &self.mode {
            Mode::Choosing | Mode::Running(None) => {
                (Station::Pending, Station::Pending, Station::Pending)
            }
            Mode::Running(Some(LoginPhase::ExchangingCode)) => {
                (Station::Complete, Station::Complete, Station::Active)
            }
            Mode::Running(Some(_)) => (Station::Complete, Station::Active, Station::Pending),
            // A failure carries its reason but not its stage, so all-pending is
            // the honest reading rather than a fabricated "got this far".
            Mode::Failed(_) => (Station::Pending, Station::Pending, Station::Pending),
        }
    }

    /// The phase-specific rows below the track. The alt screen swallows stderr,
    /// so what [`LoginPhase::stderr_line`] gives the CLI must appear here or
    /// nowhere — the sign-in URL above all.
    fn detail_lines(&self, width: usize) -> (Vec<Line<'static>>, usize) {
        match &self.mode {
            Mode::Choosing | Mode::Running(None | Some(LoginPhase::ExchangingCode)) => {
                (Vec::new(), 0)
            }
            Mode::Running(Some(LoginPhase::AwaitingBrowser { url })) => {
                (field("open", url, dim(), width), 1)
            }
            Mode::Running(Some(LoginPhase::AwaitingDevice {
                user_code,
                url,
                expires_in,
            })) => {
                // The transcribable value and its lifetime precede the optional
                // link/track, so even a short viewport keeps them in reach.
                let mut lines = field("code", user_code, hot(), width);
                lines.extend(field("expires", expires_in, dim(), width));
                let required = lines.len();
                lines.extend(field("open", url, dim(), width));
                (lines, required)
            }
            Mode::Failed(reason) => (field("error", reason, Style::default().fg(RED), width), 1),
        }
    }
}

/// The overlay's focal ink: the cursor's choice and the code to carry away.
fn hot() -> Style {
    Style::default().fg(CYAN).add_modifier(Modifier::BOLD)
}

/// The overlay's recessive ink: labels, blurbs, and every value but the one
/// the user has to carry to another machine.
fn dim() -> Style {
    Style::default().fg(SLATE).add_modifier(Modifier::DIM)
}

/// A labelled row whose value wraps on under the value column, through the
/// shared display-width-aware [`text::hang`].  Wrapping is what stops
/// a long value clipping at the bezel and reading as a shorter one.
fn field(label: &str, text: &str, style: Style, width: usize) -> Vec<Line<'static>> {
    let head = [Span::styled(
        format!("{INDENT}{}", LABEL.left(label)),
        dim(),
    )];
    if width < head[0].width() + 8 {
        // Stack the label when its fixed column would leave no readable value.
        // Keep the same Unicode-aware fold, without clipping code characters.
        let mut rows = vec![Line::styled(label.to_string(), dim())];
        rows.extend(text::wrap_line(
            &Line::styled(text.to_string(), style),
            width.max(1),
        ));
        return rows;
    }
    text::hang(&head, vec![Span::styled(text.to_string(), style)], width)
}

// ---------------------------------------------------------------------------
// Orchestration
// ---------------------------------------------------------------------------

pub(super) fn login(app: &mut App) {
    app.open(Overlay::Login(LoginOverlay::new(false)));
}

/// Cancelling closes immediately and trips the flow's flag. Sliced waits
/// observe it within a tick; in-flight HTTP retains its timeout. Cancelled
/// jobs are ignored.
pub(super) fn input(
    l: &mut LoginOverlay,
    input: &Input,
    app: &mut App,
    ctx: &CommandCtx<'_>,
) -> bool {
    match input {
        Input::Cancel => {
            if let Some(flow) = &l.flow {
                // `Relaxed` suffices: the flag publishes no data of its own,
                // and the phase and result payloads ride the jobs.
                flow.store(true, Ordering::Relaxed);
            }
            if l.back {
                providers::providers(app, ctx);
            }
            false
        }
        Input::Key(code) => {
            match l.key(*code) {
                LoginAction::Start(sign_in) => {
                    let cancel = Arc::new(AtomicBool::new(false));
                    l.flow = Some(Arc::clone(&cancel));
                    let jobs = app.jobs.clone();
                    std::thread::spawn(move || {
                        let (phase_jobs, flag) = (jobs.clone(), Arc::clone(&cancel));
                        let result = oauth::login_flow(
                            &sign_in,
                            move |phase| {
                                let flag = Arc::clone(&flag);
                                let job: Job = Box::new(move |app, _| {
                                    if !flag.load(Ordering::Relaxed)
                                        && let Some(Overlay::Login(l)) = &mut app.overlay
                                    {
                                        l.set_phase(phase);
                                    }
                                });
                                let _ = phase_jobs.send(job);
                            },
                            &cancel,
                        );
                        let _ = jobs.send(Box::new(move |app, ctx| {
                            if cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            match result {
                                Ok((token, replaced)) => {
                                    let back =
                                        matches!(app.overlay.take(), Some(Overlay::Login(l)) if l.back);
                                    apply_login(app, ctx, &token, replaced);
                                    if back {
                                        providers::providers(app, ctx);
                                    }
                                }
                                Err(e) => {
                                    if let Some(Overlay::Login(l)) = &mut app.overlay {
                                        l.set_failed(e);
                                        l.flow = None;
                                    }
                                }
                            }
                        }));
                    });
                }
                // Only the write is ours to judge: over OSC 52 no reply comes, so
                // whether the terminal at the far end honoured it is unknowable.
                LoginAction::Yank(text) => {
                    if app.clipboard.copy(&text, true).is_ok() {
                        l.yanked = true;
                    }
                }
                LoginAction::None => {}
            }
            true
        }
        Input::Save | Input::Paste(_) => true,
    }
}

/// Attach the committed owner; a delayed UI job cannot restore an old token.
fn apply_login(
    app: &mut App,
    ctx: &CommandCtx<'_>,
    login: &oauth::CredentialHandle,
    replaced: bool,
) {
    let admitted = ctx.bureau.admit(login);
    let (id, label) = match admitted {
        Ok(admitted) => admitted,
        Err(e) => {
            app.push_error(app.tabs.focused(), &e);
            return;
        }
    };
    note_login(app, &id, &label, replaced);
}

fn note_login(app: &mut App, id: &identity::AccountId, label: &str, replaced: bool) {
    let already_active = app
        .tabs
        .focused_row()
        .is_some_and(|row| row.selected.account == id.as_str());
    let action = if replaced {
        "Updated the login for"
    } else {
        "Signed in to"
    };
    let next = if already_active {
        ""
    } else {
        "; run /model to use it"
    };
    let text = format!("[{action} {label}{next}]");
    app.push_note(app.tabs.focused(), &text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use oauth::Grant;
    use ratatui::{Terminal, backend::TestBackend};

    fn token(login: Login, issued: &str, handle: &str) -> OAuthToken {
        OAuthToken {
            access_token: "synthetic-access".into(),
            refresh_token: "synthetic-refresh".into(),
            issued: issued.into(),
            email: Some(handle.into()),
            expires_at: u64::MAX,
            grant: match login {
                Login::Chatgpt => Grant::Chatgpt {
                    id_token: "synthetic-id".into(),
                    client_id: "synthetic-client".into(),
                },
                Login::Codex => Grant::Codex {
                    account_id: "backend-id".into(),
                    workspace: None,
                    plan: None,
                },
                Login::Grok => Grant::Grok,
            },
        }
    }

    fn roster(per_service: usize) -> Vec<OAuthToken> {
        Login::ALL
            .into_iter()
            .flat_map(|login| {
                (0..per_service)
                    .rev()
                    .map(move |i| token(login, &format!("id-{i}"), &format!("user-{i}")))
            })
            .collect()
    }

    fn text(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.content.as_ref()))
            .collect()
    }

    #[test]
    fn a_login_note_never_enters_the_agents_record() {
        use crate::agent::testkit;
        use crate::record::RECORD;
        use crate::tui::app::tests::{app_for_host, ctx};
        use crossterm::event::{KeyEvent, KeyModifiers};

        let admitted = identity::Account::login(Login::Codex, "tui-login", "person@example.test");
        let label = identity::label(&admitted, &[]);
        let host = testkit::host(testkit::trunk(false));
        let mut app = app_for_host(&host);
        let id = app.tabs.focused();
        let log = host
            .run_dir()
            .dir("sessions")
            .unwrap()
            .dir(&id.to_string())
            .unwrap();
        let before = log.read(RECORD).unwrap();
        app.prompt_state.set_prompt("/login");
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &ctx());
        assert!(matches!(app.overlay.take(), Some(Overlay::Login(_))));

        note_login(&mut app, &admitted.id, &label, false);

        assert_eq!(
            log.read(RECORD).unwrap(),
            before,
            "login notes are not agent-authored history"
        );
        assert_eq!(host.end(), [] as [String; 0]);
    }

    #[test]
    fn the_overlay_survives_degenerate_sizes() {
        let draw = |overlay: &LoginOverlay| {
            for (width, height) in [(48, 12), (22, 8), (8, 3), (1, 1), (0, 0)] {
                let mut terminal =
                    Terminal::new(TestBackend::new(width, height)).expect("test terminal");
                terminal
                    .draw(|frame| overlay.render(frame, frame.area()))
                    .expect("render overlay");
            }
        };
        let mut overlay = LoginOverlay::with_tokens(&roster(2), false);
        overlay.cursor = 3;
        overlay.key(KeyCode::Right);
        assert!(matches!(overlay.method(), Method::Device));
        draw(&overlay);
        for width in 0..=usize::from(BODY_W) {
            let shown: String = text(&overlay.body_lines(width, 20))
                .split_whitespace()
                .collect();
            assert!(shown.contains("devicecode"), "width {width}: {shown}");
        }
        overlay.set_phase(LoginPhase::AwaitingDevice {
            user_code: "ABCD-EFGH".into(),
            url: "https://example.test/device".into(),
            expires_in: "15 minutes".into(),
        });
        draw(&overlay);
        assert_eq!(overlay.body_lines(64, 0), Vec::<Line<'_>>::new());
        for _ in 0..overlay.rows.len() * 2 {
            let _ = overlay.body_lines(64, 1);
            overlay.key(KeyCode::Down);
        }
    }

    /// `y` yanks the value the current phase asks the user to paste.
    #[test]
    fn yank_copies_the_current_phases_value() {
        let mut overlay = LoginOverlay::with_tokens(&[], false);
        overlay.set_phase(LoginPhase::AwaitingBrowser {
            url: "https://example.test/browser".into(),
        });
        assert!(
            matches!(overlay.key(KeyCode::Char('y')), LoginAction::Yank(value) if value == "https://example.test/browser")
        );
        overlay.set_phase(LoginPhase::AwaitingDevice {
            user_code: "DEVICE-CODE".into(),
            url: "https://example.test/device".into(),
            expires_in: "5 minutes".into(),
        });
        assert!(
            matches!(overlay.key(KeyCode::Char('y')), LoginAction::Yank(value) if value == "DEVICE-CODE")
        );
        overlay.set_phase(LoginPhase::ExchangingCode);
        assert!(matches!(overlay.key(KeyCode::Char('y')), LoginAction::None));
    }

    #[test]
    fn wide_device_values_wrap_without_loss() {
        let code = "界".repeat(40);
        for width in [40, 12] {
            let lines = field("code", &code, dim(), width);
            assert!(lines.iter().all(|line| line.width() <= width));
            assert_eq!(text(&lines).matches('界').count(), 40);
        }
    }
}
