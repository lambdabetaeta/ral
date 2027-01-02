pub(super) mod editor;
mod history;
mod search;

pub(super) use history::History;

use super::commands;
use super::paste_burst::text_char;
use crate::record::{Picture, UserMessage};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use editor::completion::Menu;
use editor::{Anchor, EditMode, PromptEditor};
use ratatui::{
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::palette::SLATE;
use super::text::{cells, span_run_width};

const LARGE_PASTE_BYTES: usize = 4096;
const LARGE_PASTE_LINES: usize = 20;

fn is_large_paste(text: &str) -> bool {
    text.len() >= LARGE_PASTE_BYTES || text.lines().count() >= LARGE_PASTE_LINES
}

/// Pasted line breaks, CRLF and CR alike, as the editor's LF.
fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// A left press the prompt claimed, held by the gesture's router until
/// release: the selection anchor, or none while a search, which leaves the
/// draft untouched, makes the press inert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PromptDrag(Option<Anchor>);

/// The prompt line: editor and history.
pub(super) struct PromptState {
    editor: PromptEditor,
    /// Those of the draft, apart from its words.
    pub(super) pictures: Vec<Picture>,
    /// Whether one more is being made to fit.
    pub(super) preparing: bool,
    history: History,
    notice: Option<String>,
    search: Option<search::Search>,
    large_paste: bool,
    /// The live slash-command popup, re-derived from the line by every path
    /// that moves the cursor or touches the buffer.
    menu: Option<Menu>,
}

impl PromptState {
    pub(super) fn new(vi: bool, history: History) -> Self {
        let mut editor = PromptEditor::new(if vi { EditMode::Vi } else { EditMode::Emacs });
        editor.set_base_style(Style::default().fg(Color::White));
        Self {
            editor,
            pictures: Vec::new(),
            preparing: false,
            history,
            notice: None,
            search: None,
            large_paste: false,
            menu: None,
        }
    }

    pub(super) fn submit(&mut self) -> Option<String> {
        let prompt = self.editor.text();
        // A service refuses blank text.
        if self.preparing || prompt.trim().is_empty() && self.pictures.is_empty() {
            return None;
        }
        if let Err(e) = self.history.record(&prompt) {
            self.notice = Some(e);
        }
        self.large_paste = false;
        self.editor.adopt("");
        self.refresh_menu();
        Some(prompt)
    }

    /// As [`Self::keep`], of the unsent draft.
    ///
    /// # Errors
    /// As [`Self::keep`].
    pub(super) fn keep_draft(&mut self) -> Result<(), String> {
        self.keep(&self.editor.text())
    }

    /// Put unsent `words` into the history, where Up finds them.
    ///
    /// # Errors
    /// They are not stored: why, with the words themselves.
    pub(super) fn keep(&mut self, words: &str) -> Result<(), String> {
        if words.trim().is_empty() {
            return Ok(());
        }
        let stored = self.history.is_stored();
        let kept = self.history.record(words).and_then(|()| {
            let why = || "No prompt history is open to keep them.".to_owned();
            stored.then_some(()).ok_or_else(why)
        });
        // What it has matched is an index into the entries.
        if let Some(search) = &mut self.search {
            search.restart(self.history.entries());
        }
        kept.map_err(|why| format!("{why}\nThe unsent words:\n{words}"))
    }

    /// Whether nothing is being typed, in the draft or a search.
    pub(super) fn is_idle(&self) -> bool {
        self.editor.is_empty() && !self.is_searching() && !self.editor.is_searching()
    }

    /// Whether Up may take the queued prompts back for revision: not over a draft,
    /// so it never discards typed text.
    pub(super) fn takes_recall(&self) -> bool {
        self.is_idle()
            && self.editor.is_insert_mode()
            && self.pictures.is_empty()
            && !self.preparing
    }

    /// Put messages that came back ahead of the draft, words and pictures.
    pub(super) fn restore_stopped_prompts(&mut self, messages: Vec<UserMessage>) {
        if messages.is_empty() {
            return;
        }
        let draft = UserMessage {
            text: self.editor.text(),
            pictures: std::mem::take(&mut self.pictures),
        };
        let mut texts = Vec::new();
        for message in messages.into_iter().chain([draft]) {
            self.pictures.extend(message.pictures);
            texts.push(message.text);
        }
        texts.retain(|text| !text.is_empty());
        self.adopt_draft(&texts.join("\n\n"));
    }

    pub(super) fn paste(&mut self, s: &str) {
        let text = normalize_newlines(s);
        if let Some(search) = &mut self.search {
            search.query.push_str(&text);
            search.restart(self.history.entries());
            return;
        }
        let entered_draft = self.editor.insert_str(&text);
        self.large_paste |= entered_draft && is_large_paste(&text);
        self.refresh_menu();
    }

    /// Adopt the external editor's `text` as the live draft, ending any history
    /// browse so a later Up/Down cannot overwrite the edit.
    pub(super) fn adopt_draft(&mut self, text: &str) {
        self.history.stop_browsing();
        self.set_prompt(text);
    }

    pub(super) fn prompt_text(&self) -> String {
        self.editor.text()
    }

    /// Glow cyan and bold when the line names a slash command and the focused
    /// tab is steerable — a watch-only tab takes no line, command or prompt.
    /// Restyled every frame by `render::draw`.
    pub(super) fn style_prompt(&mut self, steerable: bool) {
        let text = self.editor.text();
        let style = if steerable && commands::is_slash_command(&text) {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        self.editor.set_base_style(style);
    }

    /// Install a fresh draft with its own undo history, cursor at the end.
    pub(super) fn set_prompt(&mut self, s: &str) {
        self.search = None;
        self.large_paste = false;
        self.editor.adopt(s);
        self.refresh_menu();
    }

    /// The open slash-command popup, for the frame to float above the box.
    pub(super) fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }

    /// Re-derive the popup from the line as it now stands, so it can never
    /// describe a line that is no longer there.  It is live only while the
    /// cursor is still composing a command token on the first row; the token
    /// starts at that row's first byte, and the area the frame hands
    /// [`Menu::render`] is the box's interior, so neither offset is the
    /// popup's to carry.
    fn refresh_menu(&mut self) {
        let candidates = match self.editor.line(0) {
            Some(line) if self.editor.row() == 0 => commands::command_candidates(&line),
            _ => Vec::new(),
        };
        self.menu = Menu::open(candidates);
    }

    /// Offer `code` to an open popup, which owns ↓/Tab, ↑/⇧Tab, Enter and Esc
    /// for as long as it is up, and reports whether it took the key.
    ///
    /// Enter takes the highlighted command into the line and closes rather
    /// than submitting: a line under an open popup is not yet what the user
    /// has chosen.  A second Enter, with the popup gone, sends it.  Unless the
    /// line already spells the choice — the popup then has nothing to add, and
    /// Enter belongs to the submit it looks like: the popup closes and declines
    /// the key rather than eating a keystroke to no visible effect.
    pub(super) fn menu_key(&mut self, key: KeyEvent) -> bool {
        let plain = key.modifiers == KeyModifiers::NONE
            || (key.code == KeyCode::BackTab && key.modifiers == KeyModifiers::SHIFT);
        if !plain {
            return false;
        }
        let Some(menu) = self.menu.as_mut() else {
            return false;
        };
        match key.code {
            KeyCode::Down | KeyCode::Tab => menu.select_next(),
            KeyCode::Up | KeyCode::BackTab => menu.select_prev(),
            KeyCode::Enter => {
                let menu = self.menu.take().expect("the popup is open");
                return menu.accept(&mut self.editor);
            }
            KeyCode::Esc => self.menu = None,
            _ => return false,
        }
        true
    }

    pub(super) fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    pub(super) fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    #[cfg(test)]
    pub(super) fn editor_is_searching(&self) -> bool {
        self.editor.is_searching()
    }

    pub(super) fn search_status(&self) -> Option<String> {
        let native = |query: String| format!("search [{}]", search::display(&query, 60));
        (self.search.as_ref())
            .map(|search| search.status(self.history.entries()))
            .or_else(|| self.editor.search_query().map(native))
    }

    /// A presentation-only summary; submission always uses the actual editor text.
    pub(super) fn paste_preview(&self) -> Option<String> {
        if !self.large_paste || self.editor.is_empty() {
            return None;
        }
        let text = self.editor.text();
        Some(format!(
            "Large paste draft: {} bytes, {} lines",
            text.len(),
            text.lines().count()
        ))
    }

    /// Offer `key` to a live search, which owns every key while it lasts —
    /// the editor's native Vi search or Ctrl-R history search — or let Ctrl-R
    /// open the latter.
    pub(super) fn search_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = |c| key.code == KeyCode::Char(c) && key.modifiers == KeyModifiers::CONTROL;
        if self.editor.is_searching() {
            if key.code == KeyCode::Esc || ctrl('c') {
                self.editor.stop_search();
            } else {
                self.edit_input(key);
            }
            return true;
        }
        let plain = |code| key.code == code && key.modifiers == KeyModifiers::NONE;
        let Some(search) = &mut self.search else {
            if !ctrl('r') || !self.editor.is_insert_mode() {
                return false;
            }
            self.menu = None;
            let mut search = search::Search::default();
            search.restart(self.history.entries());
            self.search = Some(search);
            return true;
        };
        let history = self.history.entries();
        if key.code == KeyCode::Esc || ctrl('c') {
            self.search = None;
            self.refresh_menu();
        } else if plain(KeyCode::Enter) {
            match self.search.take().and_then(|s| s.matched) {
                Some(i) => {
                    let text = history[i].clone();
                    self.adopt_draft(&text);
                }
                None => self.refresh_menu(),
            }
        } else if ctrl('r') || plain(KeyCode::Up) {
            search.older(history);
        } else if ctrl('s') || plain(KeyCode::Down) {
            search.newer(history);
        } else if plain(KeyCode::Backspace) {
            search.backspace();
            search.restart(history);
        } else if let Some(c) = text_char(key) {
            search.query.push(c);
            search.restart(history);
        }
        true
    }

    /// Claim a left press inside the box, placing the cursor unless a search
    /// owns the draft.
    pub(super) fn press(&mut self, event: MouseEvent) -> Option<PromptDrag> {
        if !self.contains_position(event.column, event.row) {
            return None;
        }
        if self.is_searching() {
            return Some(PromptDrag(None));
        }
        let anchor = self.editor.press(event);
        self.refresh_menu();
        Some(PromptDrag(anchor))
    }

    /// Extend a claimed press's selection to `event`, a drag or the release.
    pub(super) fn drag(&mut self, drag: PromptDrag, event: MouseEvent) {
        if let PromptDrag(Some(anchor)) = drag
            && self.editor.drag(anchor, event)
        {
            self.refresh_menu();
        }
    }

    /// Claim a wheel notch inside the box, scrolling unless a search owns the draft.
    pub(super) fn wheel(&mut self, event: MouseEvent) -> bool {
        if !matches!(
            event.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) || !self.contains_position(event.column, event.row)
        {
            return false;
        }
        if !self.is_searching() {
            self.editor.wheel(event);
            self.refresh_menu();
        }
        true
    }

    pub(super) fn selection_text(&self) -> Option<String> {
        self.editor.selection_text()
    }

    pub(super) fn clear_selection(&mut self) {
        self.editor.clear_selection();
    }

    pub(super) fn contains_position(&self, column: u16, row: u16) -> bool {
        self.editor.contains_position(column, row)
    }

    /// Browse is possible only from Insert mode, outside any search, on an empty
    /// draft or one still reading what browsing last showed, without pictures.
    fn browsable(&self) -> bool {
        !self.is_searching()
            && !self.editor.is_searching()
            && self.editor.is_insert_mode()
            && self.pictures.is_empty()
            && !self.preparing
            && (self.editor.is_empty() || self.history.shows(&self.editor.text()))
    }

    /// Recall the previous entry from the very start of the draft; false,
    /// nothing changed, where browsing does not apply.
    pub(super) fn history_prev(&mut self) -> bool {
        if !self.browsable() || !self.editor.at_start() {
            return false;
        }
        let Some(entry) = self.history.older() else {
            return false;
        };
        self.set_prompt(&entry);
        true
    }

    /// Recall the next entry, or the empty draft past the newest, from the
    /// very end of the draft; false, nothing changed, where browsing does not
    /// apply.
    pub(super) fn history_next(&mut self) -> bool {
        if !self.browsable() || !self.editor.at_end() {
            return false;
        }
        let Some(entry) = self.history.newer() else {
            return false;
        };
        self.set_prompt(&entry);
        true
    }

    /// Route a text-input key to `PromptEditor::handle_key`, which absorbs vi mode
    /// and the shell line-edit chords itself.
    pub(super) fn edit_input(&mut self, k: KeyEvent) {
        // Where Backspace has nothing of its own to delete, it takes a picture.
        if k.code == KeyCode::Backspace
            && self.editor.is_insert_mode()
            && self.editor.at_start()
            && self.editor.selection_text().is_none()
            && self.pictures.pop().is_some()
        {
            return;
        }
        self.editor.handle_key(k);
        if k.code == KeyCode::Esc {
            self.menu = None;
        } else {
            self.refresh_menu();
        }
    }

    pub(super) fn height_hint(&self, text_width: u16, area_height: u16) -> u16 {
        let draft = self.editor.height_hint(text_width, area_height);
        let above = self.picture_lines(text_width.into()).len();
        let above = u16::try_from(above).unwrap_or(u16::MAX);
        draft.saturating_add(above).min(area_height)
    }

    /// A line for each picture, in `width` columns.
    fn picture_lines(&self, width: usize) -> Vec<Line<'static>> {
        let ink = Style::default().fg(SLATE);
        let mut lines: Vec<_> = (self.pictures.iter().zip(1..))
            .map(|(picture, n)| Line::styled(format!("[picture {n}: {}]", picture.shape()), ink))
            .collect();
        if let Some(last) = lines.last_mut() {
            let hint = "   ⌫ at the start of the draft removes the last";
            if span_run_width(&last.spans) + cells(hint) <= width {
                last.push_span(Span::styled(hint, ink.add_modifier(Modifier::DIM)));
            }
        }
        if self.preparing {
            lines.push(Line::styled("[preparing a picture…]", ink));
        }
        lines
    }

    /// The pictures, then the draft, which keeps at least one row.
    pub(super) fn render(&mut self, f: &mut ratatui::Frame<'_>, inner: Rect) {
        let lines = self.picture_lines(inner.width.into());
        let above = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        let [pictures, draft] =
            Layout::vertical([Constraint::Length(above), Constraint::Min(1)]).areas(inner);
        f.render_widget(Paragraph::new(lines), pictures);
        self.editor.render(f, draft);
    }

    /// Where on the screen the cursor of the last render stands.
    pub(super) fn cursor_screen_position(&self) -> Option<Position> {
        self.editor.cursor_screen_position()
    }
}

#[cfg(test)]
mod tests;
