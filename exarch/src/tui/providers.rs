//! The `/providers` overlay — every account, and the keys, endpoints and
//! sign-ins behind them, changed from inside a running session.
//!
//! [`ProvidersOverlay`] is display and input only; [`input`] drives it and
//! applies each [`Action`] through the [`AccountStore`], live in the store as well
//! as on disk — the same split `login.rs` makes.

use super::app::{App, CommandCtx, Input, Overlay};
use super::login::LoginOverlay;
use super::overlay::{self, Anchor, DIM, HOT};
use super::palette::{CYAN, Col, LIME, ORANGE, PURPLE, RED, SLATE};
use super::text;
use crate::account_store::{AccountStore, StoreErrors, Writing};
use crate::provider::ProviderSource;
use crate::provider::accounts::{AccountRow, CredentialSource, entries};
use crate::provider::identity;
use crate::provider::oauth;
use ral_core::sync::LockExt;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::sync::Arc;

const BODY_W: u16 = 94;
const HEADS: [&str; 3] = ["SERVICE", "KIND", "KEY"];
/// What a long key leaves to a service's name.
const NAME_W: usize = 12;
const FORM: [&str; 4] = ["name", "address", "protocol", "key"];
const PROTOCOL: usize = 2;
const KEY: usize = 3;
const FORM_LABEL: Col = Col::wide(9);

/// One line of text; a masked one shows a bullet per character.
#[derive(Default)]
struct Field {
    text: String,
    masked: bool,
}

impl Field {
    fn insert(&mut self, c: char) {
        if !c.is_control() {
            self.text.push(c);
        }
    }

    fn paste(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn shown(&self) -> String {
        if self.masked {
            "•".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        }
    }
}

/// An endpoint being declared: name, address, protocol, key.
struct Form {
    fields: [Field; 4],
    focus: usize,
}

impl Form {
    fn new() -> Self {
        let field = |text: &str, masked| Field {
            text: text.to_string(),
            masked,
        };
        Self {
            fields: [
                field("", false),
                field("", false),
                field(identity::protocols()[0], false),
                field("", true),
            ],
            focus: 0,
        }
    }

    /// The field typing reaches: not the protocol, which cycles.
    fn typing(&mut self) -> Option<&mut Field> {
        (self.focus != PROTOCOL).then(|| &mut self.fields[self.focus])
    }

    fn key(&mut self, code: KeyCode) -> Action {
        let n = FORM.len();
        match code {
            KeyCode::Enter if self.focus == KEY => return self.submit(),
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => self.focus = (self.focus + 1) % n,
            KeyCode::BackTab | KeyCode::Up => self.focus = (self.focus + n - 1) % n,
            KeyCode::Left | KeyCode::Right if self.focus == PROTOCOL => {
                self.cycle(code == KeyCode::Right);
            }
            _ => {}
        }
        Action::None
    }

    fn cycle(&mut self, forward: bool) {
        let all = identity::protocols();
        let at = all
            .iter()
            .position(|p| *p == self.fields[PROTOCOL].text)
            .unwrap_or(0);
        let next = (at + if forward { 1 } else { all.len() - 1 }) % all.len();
        self.fields[PROTOCOL].text = all[next].to_string();
    }

    fn submit(&self) -> Action {
        let [name, address, protocol, key] = &self.fields;
        Action::Change(Change::AddEndpoint {
            name: name.text.clone(),
            address: address.text.clone(),
            protocol: protocol.text.clone(),
            key: key.text.clone(),
        })
    }
}

enum Mode {
    List,
    Key { entry: AccountRow, field: Field },
    Form(Form),
    Confirm { ask: String, then: Action },
}

/// A change to stored accounts.
pub(super) enum Change {
    SetKey {
        entry: AccountRow,
        key: String,
    },
    ForgetKey(String),
    AddEndpoint {
        name: String,
        address: String,
        protocol: String,
        key: String,
    },
    Remove(String),
    SignOut(String),
}

/// An action requested by a key press.
pub(super) enum Action {
    None,
    Change(Change),
    SignIn,
}

impl Change {
    /// The action description and the affected account or provider.
    fn told(&self) -> (&'static str, &str) {
        match self {
            Self::SetKey { entry, key } if !key.trim().is_empty() => {
                ("saved the key for", &entry.id)
            }
            Self::SetKey {
                entry: AccountRow { id, .. },
                ..
            }
            | Self::ForgetKey(id) => ("cleared the saved key for", id),
            Self::AddEndpoint { name, .. } => ("added", name.trim()),
            Self::Remove(id) => ("removed", id),
            Self::SignOut(id) => ("signed out of", id),
        }
    }

    /// Write it to its store, and `tell` the exarchate at once, with the account that it is to use
    /// no more: whatever comes after may hang. Returns what else is to be said.
    fn apply(
        &self,
        stores: &Writing<'_>,
        tell: impl Fn(Option<&str>),
    ) -> Result<&'static str, String> {
        match self {
            Self::SetKey { entry, key } => {
                stores.set_key(&entry.id, &entry.endpoint, key)?;
                tell(key.trim().is_empty().then_some(&entry.id));
            }
            Self::ForgetKey(id) => {
                stores.forget_key(id)?;
                tell(Some(id));
            }
            Self::AddEndpoint {
                name,
                address,
                protocol,
                key,
            } => {
                let added = stores.add_endpoint(name, address, protocol, key);
                tell(None);
                added?;
            }
            Self::Remove(id) => {
                stores.undeclare(id)?;
                tell(Some(id));
                stores.forget_key(id)?;
            }
            Self::SignOut(id) => {
                let token = oauth::sign_out(id)?.ok_or_else(|| format!("{id} is not signed in"))?;
                tell(Some(id));
                return match oauth::revoke_blocking(&token) {
                    Ok(oauth::Revocation::AtIssuer) => Ok("; the issuer accepted token revocation"),
                    Ok(oauth::Revocation::LocalOnly) => Ok(
                        " here only; exarch does not revoke this login remotely, so its credentials may still be usable",
                    ),
                    Err(error) => Err(format!(
                        "signed out of {id} here, but revocation at the issuer failed: {error}"
                    )),
                };
            }
        }
        Ok("")
    }
}

pub(super) struct ProvidersOverlay {
    entries: Vec<AccountRow>,
    vault: String,
    /// Over the entries, then the two rows that add something.
    cursor: usize,
    mode: Mode,
    status: Option<Result<String, String>>,
    /// A change is being made, and only a cancel is heard.
    changing: bool,
    account_store: AccountStore,
}

impl ProvidersOverlay {
    pub(super) fn new(entries: Vec<AccountRow>, account_store: AccountStore) -> Self {
        Self {
            entries,
            vault: account_store.keychain.vault(),
            cursor: 0,
            mode: Mode::List,
            status: None,
            changing: false,
            account_store,
        }
    }

    fn label(&self, id: &str) -> String {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .map_or_else(|| id.to_string(), |e| e.label.clone())
    }

    /// Back out of a sub-mode; `true` when already on the list, to close.
    fn cancel(&mut self) -> bool {
        self.status = None;
        matches!(std::mem::replace(&mut self.mode, Mode::List), Mode::List)
    }

    /// The field typing and pasting reach, if one has the focus.
    fn editing(&mut self) -> Option<&mut Field> {
        match &mut self.mode {
            Mode::Key { field, .. } => Some(field),
            Mode::Form(form) => form.typing(),
            _ => None,
        }
    }

    fn paste(&mut self, text: &str) {
        if let Some(field) = self.editing() {
            field.paste(text);
        }
    }

    /// Ctrl-S: submit the form; elsewhere it is any other key.
    fn save(&mut self) -> Action {
        match &self.mode {
            Mode::Form(form) => form.submit(),
            _ => self.key(KeyCode::Null),
        }
    }

    /// Show `result` over the `fresh` table; a form that was refused stays.
    fn settled(&mut self, result: Result<String, String>, fresh: Vec<AccountRow>) {
        self.changing = false;
        // An endpoint whose key was refused is there all the same.
        let grown = fresh.len() > self.entries.len();
        self.entries = fresh;
        self.cursor = self.cursor.min(self.entries.len() + 1);
        // A key is typed for the address of its row, which may have changed.
        if result.is_ok() || grown || matches!(self.mode, Mode::Key { .. }) {
            self.mode = Mode::List;
        }
        self.status = Some(result);
    }

    fn key(&mut self, code: KeyCode) -> Action {
        self.status = None;
        match std::mem::replace(&mut self.mode, Mode::List) {
            Mode::Confirm { then, .. } if code == KeyCode::Char('y') => return then,
            Mode::Confirm { .. } => return Action::None,
            mode => self.mode = mode,
        }
        if let Some(field) = self.editing() {
            match code {
                KeyCode::Backspace => {
                    field.text.pop();
                    return Action::None;
                }
                KeyCode::Char(c) => {
                    field.insert(c);
                    return Action::None;
                }
                _ => {}
            }
        }
        match &mut self.mode {
            Mode::List => self.list_key(code),
            Mode::Key { entry, field } if code == KeyCode::Enter => {
                Action::Change(Change::SetKey {
                    entry: entry.clone(),
                    key: field.text.clone(),
                })
            }
            Mode::Form(form) => form.key(code),
            Mode::Key { .. } | Mode::Confirm { .. } => Action::None,
        }
    }

    fn list_key(&mut self, code: KeyCode) -> Action {
        let rows = self.entries.len() + 2;
        let here = self.entries.get(self.cursor).cloned();
        let plan = |e: &AccountRow| e.source == CredentialSource::SignedIn;
        match (code, here) {
            (KeyCode::Down | KeyCode::Tab, _) => self.cursor = (self.cursor + 1) % rows,
            (KeyCode::Up | KeyCode::BackTab, _) => self.cursor = (self.cursor + rows - 1) % rows,
            (KeyCode::Char('l'), _) => return Action::SignIn,
            (KeyCode::Enter, None) if self.cursor > self.entries.len() => return Action::SignIn,
            (KeyCode::Char('a') | KeyCode::Enter, None) | (KeyCode::Char('a'), Some(_)) => {
                self.mode = Mode::Form(Form::new());
            }
            (KeyCode::Enter, Some(e)) if plan(&e) => return Action::SignIn,
            (KeyCode::Enter | KeyCode::Char('k'), Some(e)) if !plan(&e) => {
                self.mode = Mode::Key {
                    entry: e,
                    field: Field {
                        masked: true,
                        ..Field::default()
                    },
                };
            }
            // A saved key that is not used shows as none.
            (KeyCode::Char('x'), Some(e))
                if !plan(&e)
                    && (e.source != CredentialSource::Environment || e.shadowed.is_some()) =>
            {
                return Action::Change(Change::ForgetKey(e.id));
            }
            (KeyCode::Char('x'), Some(e)) => {
                self.status = Some(Err(match (e.source, e.env_var) {
                    (CredentialSource::Environment, Some(var)) => format!(
                        "{}'s key comes from {var} in your environment: unset it there.",
                        e.label
                    ),
                    _ => format!("{} has no saved key to clear.", e.label),
                }));
            }
            (KeyCode::Char('d'), Some(e)) if plan(&e) || e.withdrawable => {
                let (verb, then) = if plan(&e) {
                    ("sign out of", Action::Change(Change::SignOut(e.id)))
                } else {
                    ("remove", Action::Change(Change::Remove(e.id)))
                };
                self.mode = Mode::Confirm {
                    ask: format!("{verb} {}? y/n", e.label),
                    then,
                };
            }
            (KeyCode::Char('d'), Some(e)) => {
                self.status = Some(Err(format!(
                    "{} is a built-in service: x clears its saved key, but it cannot be removed.",
                    e.label
                )));
            }
            _ => {}
        }
        Action::None
    }
}

impl ProvidersOverlay {
    pub(super) fn render(&self, f: &mut Frame, frame: Rect) {
        let width = overlay::body_width(BODY_W, frame);
        let mut lines = self.body_lines(usize::from(width));
        // Where not all fits the table scrolls, for what is asked or typed stands under it.
        let rows = self.entries.len() + 2;
        let shown = overlay::scrolling(frame, rows, lines.len() - rows);
        let first = (self.cursor + 1).saturating_sub(shown);
        lines.drain(1 + first + shown..=rows);
        lines.drain(1..=first);
        let hints: &[&str] = match &self.mode {
            Mode::List => &[
                "esc close",
                "↑↓ move",
                "k key",
                "x clear",
                "a add endpoint",
                "d remove",
                "l sign in",
            ],
            Mode::Key { .. } => &["esc back", "enter save"],
            Mode::Form(_) => &[
                "esc back",
                "enter next / save",
                "tab next",
                "←→ protocol",
                "^S save",
            ],
            Mode::Confirm { .. } => &["any other key no", "y yes"],
        };
        let body = overlay::draw(
            f,
            frame,
            Anchor::Centre,
            (width, lines.len()),
            &format!(" PROVIDERS {}/{rows} ", self.cursor + 1),
            hints,
        );
        f.render_widget(Paragraph::new(lines), body);
    }

    fn body_lines(&self, width: usize) -> Vec<Line<'static>> {
        let say = |said: String, ink: Style| {
            text::hang(&[Span::raw("  ")], vec![Span::styled(said, ink)], width)
        };
        let mut lines = self.table(width);
        let chosen = self.entries.get(self.cursor);
        lines.extend(say(chosen.map_or_default(about), DIM));
        lines.push(Line::default());
        match &self.mode {
            Mode::List => {}
            Mode::Key { entry, field } => {
                let asked = Span::styled(format!("▸ key for {}: ", entry.label), HOT);
                let typed = Span::styled(format!("{}▏", field.shown()), HOT);
                lines.extend(text::hang(&[asked], vec![typed], width));
                if let Some(note) = entry.environment_note() {
                    lines.extend(say(note, DIM));
                }
            }
            Mode::Form(form) => {
                lines.extend(form.fields.iter().enumerate().flat_map(|(i, field)| {
                    let on = i == form.focus;
                    let value = match (on, i) {
                        (true, PROTOCOL) => format!("‹ {} ›", field.text),
                        (true, _) => format!("{}▏", field.shown()),
                        _ => field.shown(),
                    };
                    let label = Span::styled(
                        format!(
                            "{}{}",
                            if on { "▸ " } else { "  " },
                            FORM_LABEL.left(FORM[i])
                        ),
                        if on { HOT } else { DIM },
                    );
                    let value = Span::styled(value, if on { HOT } else { Style::default() });
                    text::hang(&[label], vec![value], width)
                }));
            }
            Mode::Confirm { ask, .. } => lines.extend(say(
                ask.clone(),
                Style::new().fg(ORANGE).add_modifier(Modifier::BOLD),
            )),
        }
        if let Some(status) = &self.status {
            let (text, ink) = match status {
                Ok(text) => (text, LIME),
                Err(text) => (text, RED),
            };
            lines.extend(say(text.clone(), Style::new().fg(ink)));
        }
        lines.push(Line::default());
        lines.extend(say(format!("vault: {}", self.vault), DIM));
        lines
    }

    fn table(&self, width: usize) -> Vec<Line<'static>> {
        let rows: Vec<(&str, Color, [String; 3])> = self
            .entries
            .iter()
            .map(|e| {
                let (glyph, ink) = match e.source {
                    CredentialSource::SignedIn => ("◆", CYAN),
                    CredentialSource::Environment => ("●", PURPLE),
                    CredentialSource::Vault | CredentialSource::Keyless => ("●", LIME),
                    CredentialSource::None => ("○", SLATE),
                };
                let kind = match e.source {
                    CredentialSource::SignedIn => "plan login",
                    _ if !e.withdrawable => "built-in",
                    _ => "endpoint",
                };
                let tail = e.hint.as_deref().unwrap_or_default();
                let key = match e.source {
                    CredentialSource::Environment => {
                        let var = e.env_var.as_deref().unwrap_or_default();
                        format!("••••{tail} from {var}")
                    }
                    CredentialSource::Vault => format!("••••{tail} saved"),
                    CredentialSource::SignedIn => "signed in".to_owned(),
                    CredentialSource::Keyless => "no key needed".to_owned(),
                    CredentialSource::None => "none".to_owned(),
                };
                (glyph, ink, [e.label.clone(), kind.to_owned(), key])
            })
            .collect();
        let widest = |c: usize| {
            let cells = rows.iter().map(|(.., cells)| cells[c].as_str());
            Col::of(std::iter::once(HEADS[c]).chain(cells)).cells()
        };
        let kind_w = Col::wide(widest(1));
        // What the marks, the kind and the gaps leave to the name and the key.
        let room = width.saturating_sub(kind_w.cells() + 8);
        let key_w = widest(2).min(room.saturating_sub(NAME_W));
        let name_w = Col::wide(widest(0).min(room.saturating_sub(key_w)));
        let mark = |on: bool| Span::styled(if on { "▸ " } else { "  " }, HOT);
        let ink_of = |on: bool| if on { HOT } else { DIM };
        let head = format!(
            "    {}  {}  {}",
            name_w.left(HEADS[0]),
            kind_w.left(HEADS[1]),
            HEADS[2]
        );
        let mut lines = vec![Line::styled(head, DIM)];
        lines.extend(rows.iter().enumerate().map(|(i, (glyph, ink, cells))| {
            let [name, kind, key] = cells;
            let on = i == self.cursor;
            let name = name_w.left(&text::elide_middle(name, name_w.cells()));
            Line::from(vec![
                mark(on),
                Span::styled(format!("{glyph} "), Style::new().fg(*ink)),
                Span::styled(format!("{name}  "), if on { HOT } else { Style::default() }),
                Span::styled(format!("{}  ", kind_w.left(kind)), ink_of(on)),
                Span::styled(text::elide_middle(key, key_w), ink_of(on)),
            ])
        }));
        let adds = ["+ add endpoint…", "+ sign in…"];
        lines.extend((rows.len()..).zip(adds).map(|(i, add)| {
            let on = i == self.cursor;
            Line::from(vec![
                mark(on),
                Span::styled("○ ", Style::new().fg(SLATE)),
                Span::styled(add, if on { HOT } else { Style::default() }),
            ])
        }));
        lines
    }
}

/// The line under the table: what its row has no room for.
fn about(e: &AccountRow) -> String {
    let protocol = (e.protocol.as_ref()).map_or_default(|p| format!(" [{p}]"));
    let more = match (&e.shadowed, &e.env_var) {
        (Some(saved), _) => format!(" · saved ••••{saved} beneath"),
        (None, Some(var)) if e.source == CredentialSource::None => {
            format!(" · set {var} or press k")
        }
        _ => String::new(),
    };
    format!("{}{protocol}{more}", e.endpoint)
}

pub(super) fn providers(
    app: &mut App,
    provider_source: &ProviderSource,
    account_store: &AccountStore,
) {
    let Some(stores) = provider_source.stores() else {
        let focused = app.tabs.focused();
        app.push_error(
            focused,
            "this session replays a scripted provider and keeps no accounts",
        );
        return;
    };
    let table = entries(&stores.store.lock_ignore_poison());
    app.open(Overlay::Providers(ProvidersOverlay::new(
        table,
        account_store.clone(),
    )));
}

/// Apply one input and the [`Action`] it asks for; the overlay closes on its
/// cancel from the list, or to sign in.
pub(super) fn input(
    o: &mut ProvidersOverlay,
    input: &Input,
    app: &mut App,
    ctx: &CommandCtx<'_>,
) -> bool {
    let Some(stores) = ctx.provider_source.ok().and_then(ProviderSource::stores) else {
        return false;
    };
    if o.changing && !matches!(input, Input::Cancel) {
        return true;
    }
    let action = match input {
        Input::Cancel => return !(o.cancel() || o.changing),
        Input::Paste(text) => {
            o.paste(text);
            return true;
        }
        Input::Save => o.save(),
        Input::Key(code) => o.key(*code),
    };
    let change = match action {
        Action::None => return true,
        Action::SignIn => {
            app.open(Overlay::Login(LoginOverlay::new(true)));
            return false;
        }
        Action::Change(change) => change,
    };
    let (done, id) = change.told();
    let (id, label) = (id.to_owned(), o.label(id));
    let (account_store, store) = (o.account_store.clone(), Arc::clone(&stores.store));
    let (jobs, opened) = (app.jobs.clone(), app.overlay_gen);
    let now = o.entries.clone();
    o.changing = true;
    o.status = Some(Ok(format!("waiting for {}…", o.vault)));
    // Not the UI thread's to wait for: a vault may hang.
    let apply = move || {
        let tell = |gone: Option<&str>| {
            let gone = gone.map(str::to_owned);
            drop(jobs.send(Box::new(move |app, _| app.window.accounts(gone))));
        };
        let (result, unread) = account_store.change(&store, |stores| change.apply(stores, tell));
        let fresh = entries(&store.lock_ignore_poison());
        (result, unread, fresh)
    };
    app.work(apply, move |app, _, applied| {
        let (result, unread, fresh) =
            applied.unwrap_or_else(|why| (Err(why), StoreErrors::default(), now));
        app.report_store_errors(unread);
        settle(app, opened, (done, &label, &id), result, fresh);
    });
    true
}

/// Report the action and its result. Refresh the table if the same overlay is still open.
fn settle(
    app: &mut App,
    opened: u64,
    (done, label, id): (&str, &str, &str),
    result: Result<&str, String>,
    fresh: Vec<AccountRow>,
) {
    let now = fresh.iter().find(|e| e.id == id);
    let remedy = match now {
        None => Some("choose another model with /model"),
        Some(e) if result.is_ok() && e.source == CredentialSource::None => {
            Some("set a key, or choose another model with /model")
        }
        Some(_) => None,
    };
    if let Some(remedy) = remedy {
        let text = format!(
            "{done} {label}; an agent running on it is refused at its next request: {remedy}"
        );
        note_if_running(app, id, &text);
    }
    let outranked = now
        .filter(|e| e.source == CredentialSource::Environment)
        .and_then(|e| e.env_var.as_ref());
    let outcome = result.map(|more| match outranked {
        Some(var) => format!("{done} {label}; {var} from your environment stays in force"),
        None => format!("{done} {label}{more}"),
    });
    match &mut app.overlay {
        Some(Overlay::Providers(p)) if app.overlay_gen == opened => p.settled(outcome, fresh),
        _ => {
            if let Err(why) = outcome {
                app.push_error(app.tabs.focused(), &why);
            }
        }
    }
}

/// Note credential changes as chrome when a live agent uses the account.
fn note_if_running(app: &mut App, id: &str, text: &str) {
    let log = app.window.log();
    let in_use = (app.rows().iter()).any(|row| {
        app.window.lives(row.id)
            && log
                .selected(row.id)
                .is_some_and(|model| model.account == id)
    });
    if in_use {
        app.push_note(app.tabs.focused(), text);
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::config::{Config, Endpoint, Stated};
    use crate::provider::ProviderStores;
    use crate::provider::credential::CredentialStore;
    use crate::provider::keychain::Keychain;
    use crate::tui::app::tests::{app_for_host, ctx};
    use crate::tui::commands::route_submit;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyEvent, KeyModifiers};

    #[test]
    fn a_store_that_hangs_holds_up_no_key() {
        ral_core::isolated!(a_store_that_hangs_holds_up_no_key, || {
            let dir = tempfile::tempdir().unwrap();
            for base in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
                // SAFETY: the isolated test has one thread.
                unsafe { std::env::set_var(base, dir.path()) };
            }
            let host = crate::agent::testkit::host(crate::agent::testkit::trunk(false));
            let (mut app, _served) = app_for_host(&host);
            let provider_source =
                ProviderSource::Live(ProviderStores::offline_for_test(CredentialStore::default()));
            let ctx = CommandCtx {
                provider_source: Ok(&provider_source),
                ..ctx()
            };
            providers(&mut app, &provider_source, ctx.account_store);
            // Held, so that the change waits.
            let _held = Keychain::for_app(crate::app::EXARCH).lock().unwrap();
            let Some(Overlay::Providers(o)) = &mut app.overlay else {
                panic!("it opened")
            };
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            for cursor in 0..o.entries.len() + 2 {
                (o.cursor, o.mode) = (cursor, Mode::Form(Form::new()));
                terminal.draw(|f| o.render(f, f.area())).unwrap();
                let shown = terminal.backend().to_string();
                assert!(shown.matches('▸').count() == 2 && shown.contains("protocol"));
            }
            let then = Action::Change(Change::Remove("local".into()));
            let ask = String::new();
            o.mode = Mode::Confirm { ask, then };
            // What is pasted answers nothing.
            assert!(app.takes_text());
            app.paste("y", &ctx);
            assert!(app.overlay.is_some());
            let press = |app: &mut App, code| {
                app.key(KeyEvent::new(code, KeyModifiers::NONE), &ctx);
            };
            press(&mut app, KeyCode::Char('y'));
            let Some(Overlay::Providers(o)) = &app.overlay else {
                panic!("it stays")
            };
            assert!(matches!(&o.status, Some(Ok(told)) if told.starts_with("waiting for")));
            press(&mut app, KeyCode::Esc);
            assert!(app.overlay.is_none());
        });
    }

    #[test]
    fn a_provider_that_a_yes_added_is_there_when_the_overlay_opens() {
        ral_core::isolated!(
            a_provider_that_a_yes_added_is_there_when_the_overlay_opens,
            || {
                let dir = tempfile::tempdir().unwrap();
                for base in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
                    // SAFETY: the isolated test has one thread.
                    unsafe { std::env::set_var(base, dir.path()) };
                }
                let host = crate::agent::testkit::host(crate::agent::testkit::trunk(false));
                let (mut app, _served) = app_for_host(&host);
                let (jobs, inbox) = std::sync::mpsc::channel();
                app.jobs = jobs;
                let provider_source = ProviderSource::Live(ProviderStores::offline_for_test(
                    CredentialStore::default(),
                ));
                let account_store = AccountStore::of(crate::app::EXARCH, Ok(Vec::new()));
                let endpoint = Endpoint {
                    endpoint: "https://work.example/v1/".into(),
                    protocol: "responses".into(),
                };
                let mut says = Config::default();
                says.settings.providers.insert("work".into(), endpoint);
                let stated = Stated {
                    path: "config.ral".into(),
                    says,
                    before: Vec::new(),
                };
                let ctx = CommandCtx {
                    provider_source: Ok(&provider_source),
                    account_store: &account_store,
                    reread: &|| account_store.restate(Ok(vec![stated.clone()])),
                    ..ctx()
                };
                // A command leaves the pictures in the box, where nothing is being typed.
                let seen = crate::picture::Picture::of(crate::picture::tests::SEEN).unwrap();
                app.prompt_state.pictures.push(seen);
                let _ = route_submit("/providers".into(), &mut app, &ctx);
                let opened = inbox.recv_timeout(crate::tui::app::tests::WAIT).unwrap();
                opened(&mut app, &ctx);
                let Some(Overlay::Providers(o)) = &app.overlay else {
                    panic!("it opened")
                };
                assert!(o.entries.iter().any(|row| row.id == "work"));
            }
        );
    }
}
