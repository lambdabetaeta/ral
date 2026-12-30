//! The `/model` overlay: a fuzzy-filtered `model · provider` list over every
//! account, with the effort, temperature and top-p to send.
//!
//! An `OpenRouter` model adds a via row that chooses the upstream serving it;
//! it is a choice of upstream, not a filter, so it never moves the highlight.
//! A tuning row the highlighted model's catalog entry positively lacks is
//! grayed, and its value kept for the next model that admits it; the selection
//! built from the pick leaves it out.
//!
//! Display and input only: `model_picker.rs` asks, and the answers come in
//! through [`Picker::set_accounts`] and [`Picker::set_endpoints`].

use super::overlay::{self, Anchor, DIM, HOT};
use super::palette::{CYAN, Col, OVERLAY_BG, RED, SLATE, mix};
use super::text;
use crate::provider::listing::{EndpointsState, ModelsState};
use crate::provider::models::ProviderEndpoint;
use crate::provider::pricing::{ModelCaps, Param};
use crate::provider::{EFFORT_LADDER, PickByName, Tuning, UpstreamList, effort_label};
use crate::window::{AccountModels, Question};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use std::collections::{BTreeMap, BTreeSet};

/// An upstream, bound to the model it was chosen for and inert off it.
struct Upstream {
    model: String,
    tag: String,
}

/// A rendered list row: the id of an account, and a model that it lists.
type Row = (String, String);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    Search,
    Via,
    Effort,
    Temperature,
    TopP,
}

impl Focus {
    const fn label(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Via => "via",
            Self::Effort => "effort",
            Self::Temperature => "temp",
            Self::TopP => "top-p",
        }
    }
}

/// [`Picker::cycle`] drops what the highlighted model has not.
const FOCUS_ORDER: &[Focus] = &[
    Focus::Search,
    Focus::Via,
    Focus::Effort,
    Focus::Temperature,
    Focus::TopP,
];

/// One per [`EFFORT_LADDER`] rung; `auto` is a dot, not the smallest block.
const GLYPHS: &[&str] = &["·", "▁", "▂", "▄", "▆", "▇", "█"];

const _: () = assert!(
    GLYPHS.len() == EFFORT_LADDER.len(),
    "one glyph per effort-ladder rung"
);

const TEMP_MAX: f64 = 2.0;
const TEMP_STEP: f64 = 0.1;
const TEMP_PLACES: usize = 1;
/// A twentieth, so the common `0.9` and `0.95` land exactly.
const TOP_P_MAX: f64 = 1.0;
const TOP_P_STEP: f64 = 0.05;
const TOP_P_PLACES: usize = 2;
const TRACK_W: usize = 24;

const VISIBLE_ROWS: usize = 8;
const BODY_W: u16 = 80;
/// The label gutter every row aligns to: two wider than the longest label.
const FIELD_LABEL: Col = Col::wide({
    let (mut i, mut w) = (0, 0);
    while i < FOCUS_ORDER.len() {
        let n = FOCUS_ORDER[i].label().len();
        w = if n > w { n } else { w };
        i += 1;
    }
    w + 2
});

/// Seven hues far apart on the circle, cycled over a row of tags so
/// neighbours never blur.
pub(super) const TAG_HUES: [Color; 7] = [
    Color::Rgb(130, 190, 230),
    Color::Rgb(230, 150, 120),
    Color::Rgb(130, 210, 150),
    Color::Rgb(210, 170, 110),
    Color::Rgb(180, 140, 210),
    Color::Rgb(110, 200, 200),
    Color::Rgb(220, 140, 180),
];
const COLD: Color = Color::Rgb(96, 160, 235);
const WARM: Color = Color::Rgb(228, 116, 96);
const EFFORT_DIM: Color = Color::Rgb(74, 86, 110);
const EFFORT_BRIGHT: Color = Color::Rgb(150, 205, 220);

/// Top-p is a mass, not a temperature, so its track has one hue.
const NUCLEUS: Color = Color::Rgb(140, 196, 150);

/// Snap `t` to `places` decimals, so repeated steps never drift.
fn snap(t: f64, places: usize) -> f64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "places is a small decimal-place count"
    )]
    let scale = 10f64.powi(places as i32);
    (t * scale).round() / scale
}

/// Step a `0.0..=max` knob; `auto` (`None`) sits just below `0.0`.
fn step_knob(value: Option<f64>, up: bool, step: f64, max: f64, places: usize) -> Option<f64> {
    if up {
        Some(snap(value.map_or(0.0, |t| (t + step).min(max)), places))
    } else {
        match value {
            None => None,
            Some(t) if t - step < -f64::EPSILON => None,
            Some(t) => Some(snap((t - step).max(0.0), places)),
        }
    }
}

/// An upstream's name, context window and quantization, space-padded so the
/// active tag reverses as a block.
fn upstream_label(endpoint: &ProviderEndpoint) -> String {
    let mut text = endpoint.provider_name.clone();
    if let Some((_, variant)) = endpoint.tag.split_once('/') {
        text.push('/');
        text.push_str(variant);
    }
    if let Some(context_length) = endpoint.context_length {
        text.push(' ');
        text.push_str(&crate::provider::humanize_tokens(context_length));
    }
    if let Some(quantization) = &endpoint.quantization {
        text.push(' ');
        text.push_str(quantization);
    }
    format!(" {text} ")
}

pub struct Picker {
    query: String,
    /// Whether the accounts have been asked for.
    asked: bool,
    /// In declaration order; `None` until they are told.
    accounts: Option<Vec<AccountModels>>,
    /// Keyed by `OpenRouter` model id.
    endpoints: BTreeMap<String, EndpointsState>,
    /// The rows matching the query, best first; see [`Self::refilter`].
    rows: Vec<Row>,
    /// Into [`Self::rows`].
    selected: usize,
    focus: Focus,
    /// `None` throughout is auto.
    via: Option<Upstream>,
    effort_idx: usize,
    temperature: Option<f64>,
    top_p: Option<f64>,
    /// Injected so tests can stub the catalog.
    caps: fn(&str) -> ModelCaps,
}

impl Picker {
    /// Open on the tuning in force.
    pub fn new(initial: &Tuning, caps: fn(&str) -> ModelCaps) -> Self {
        let effort_idx = EFFORT_LADDER
            .iter()
            .position(|(label, _)| effort_label(&initial.effort) == Some(*label))
            .unwrap_or(0);
        Self {
            query: String::new(),
            asked: false,
            accounts: None,
            endpoints: BTreeMap::new(),
            rows: Vec::new(),
            selected: 0,
            focus: Focus::Search,
            via: None,
            effort_idx,
            temperature: initial.temperature,
            top_p: initial.top_p,
            caps,
        }
    }

    fn accounts(&self) -> &[AccountModels] {
        self.accounts.as_deref().unwrap_or_default()
    }

    fn account(&self, (id, _): &Row) -> &AccountModels {
        let listed = self.accounts().iter().find(|account| account.id == *id);
        listed.expect("the rows are made from the accounts")
    }

    /// The highlight stays on its row while that is still listed.
    pub fn set_accounts(&mut self, accounts: Vec<AccountModels>) {
        let held = self.rows.get(self.selected).cloned();
        self.accounts = Some(accounts);
        self.refilter();
        if let Some(at) = held.and_then(|held| self.rows.iter().position(|row| *row == held)) {
            self.selected = at;
        }
        if !self.has(self.focus) {
            self.focus = Focus::Search;
        }
    }

    pub fn set_endpoints(&mut self, model: &str, mut state: EndpointsState) {
        if let EndpointsState::Loaded(endpoints) = &mut state {
            // Selection by tag requires one row per upstream.
            let mut seen = BTreeSet::new();
            endpoints.retain(|endpoint| seen.insert(endpoint.tag.clone()));
        }
        self.endpoints.insert(model.to_string(), state);
    }

    /// What it lacks: the accounts, and who serves the highlighted model. Each is said once.
    pub fn question(&mut self) -> Option<Question> {
        if !std::mem::replace(&mut self.asked, true) {
            return Some(Question::Models);
        }
        let (account, model) = self.highlighted_routed()?.clone();
        if self.endpoints.contains_key(&model) {
            return None;
        }
        self.set_endpoints(&model, EndpointsState::Loading);
        Some(Question::Upstreams { account, model })
    }

    /// The link is back, and what was asked before is not answered any more.
    pub fn ask_anew(&mut self) {
        self.asked = false;
        (self.endpoints).retain(|_, state| !matches!(state, EndpointsState::Loading));
    }

    pub fn is_loading(&self) -> bool {
        self.accounts.as_ref().is_none_or(|accounts| {
            (accounts.iter()).any(|account| matches!(account.models, ModelsState::Loading))
        })
    }

    fn highlighted_model(&self) -> Option<String> {
        self.rows.get(self.selected).map(|(_, model)| model.clone())
    }

    /// The highlighted row iff its service routes, as `OpenRouter` alone does.
    fn highlighted_routed(&self) -> Option<&Row> {
        self.rows
            .get(self.selected)
            .filter(|row| self.account(row).routes)
    }

    fn highlighted_routed_model(&self) -> Option<String> {
        self.highlighted_routed().map(|(_, model)| model.clone())
    }

    /// The via row's tag, while the model it was chosen for is highlighted.
    fn active_via(&self) -> Option<&str> {
        let via = self.via.as_ref()?;
        (self.highlighted_routed_model().as_deref() == Some(via.model.as_str()))
            .then_some(via.tag.as_str())
    }

    /// The active tag's place among the highlighted model's endpoints; `None`
    /// is auto.
    fn active_index(&self) -> Option<usize> {
        let tag = self.active_via()?;
        let Some(EndpointsState::Loaded(endpoints)) =
            self.endpoints.get(&self.highlighted_routed_model()?)
        else {
            return None;
        };
        endpoints.iter().position(|e| e.tag == tag)
    }

    fn caps(&self) -> ModelCaps {
        self.highlighted_model().map_or_default(|m| (self.caps)(&m))
    }

    /// Whether the highlighted model admits `param`; an unknown one does.
    fn supports(&self, param: Param) -> bool {
        self.caps().supports(param)
    }

    /// Whether the highlighted model has `field` to change.
    fn has(&self, field: Focus) -> bool {
        match field {
            Focus::Search => true,
            Focus::Via => self.highlighted_routed().is_some(),
            Focus::Effort => self.supports(Param::Reasoning),
            Focus::Temperature => self.supports(Param::Temperature),
            Focus::TopP => self.supports(Param::TopP),
        }
    }

    /// One key; Enter on a listed row picks it. The driver handles cancel.
    pub fn key(&mut self, code: ratatui::crossterm::event::KeyCode) -> Option<PickByName> {
        use ratatui::crossterm::event::KeyCode;
        match code {
            KeyCode::Enter => return self.apply(),
            KeyCode::Tab => self.focus = self.cycle(true),
            KeyCode::BackTab => self.focus = self.cycle(false),
            // Typing always filters, whatever has focus.
            KeyCode::Char(c) => self.type_in(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => {
                self.focus = Focus::Search;
                self.query.pop();
                self.selected = 0;
                self.refilter();
            }
            KeyCode::Up | KeyCode::Left => self.move_in_focus(false),
            KeyCode::Down | KeyCode::Right => self.move_in_focus(true),
            _ => {}
        }
        None
    }

    /// Lengthen the filter by `text`.
    pub fn type_in(&mut self, text: &str) {
        self.focus = Focus::Search;
        self.query.extend(text.chars().filter(|c| !c.is_control()));
        self.selected = 0;
        self.refilter();
    }

    fn apply(&self) -> Option<PickByName> {
        let (account, model) = self.rows.get(self.selected)?;
        Some(PickByName {
            account: account.clone(),
            model: model.clone(),
            // A listed endpoint has a tag, so this refuses nothing.
            via: self
                .active_via()
                .and_then(|tag| UpstreamList::try_from(vec![tag.to_owned()]).ok()),
            tuning: Tuning {
                effort: EFFORT_LADDER[self.effort_idx].1.clone(),
                temperature: self.temperature,
                top_p: self.top_p,
            },
        })
    }

    fn cycle(&self, forward: bool) -> Focus {
        let order = FOCUS_ORDER.iter().copied().filter(|f| self.has(*f));
        let before = |f: &Focus| *f != self.focus;
        let both = order.clone().chain(order);
        if forward {
            both.skip_while(before).nth(1)
        } else {
            both.rev().skip_while(before).nth(1)
        }
        .unwrap_or(Focus::Search)
    }

    /// `up` increases: down the list, up the ladder, warmer.
    fn move_in_focus(&mut self, up: bool) {
        match self.focus {
            Focus::Search => {
                if up {
                    self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
                } else {
                    self.selected = self.selected.saturating_sub(1);
                }
            }
            Focus::Via => {
                let Some(model) = self.highlighted_routed_model() else {
                    return;
                };
                let Some(EndpointsState::Loaded(endpoints)) = self.endpoints.get(&model) else {
                    return;
                };
                let Some(last) = endpoints.len().checked_sub(1) else {
                    return;
                };
                let at = self.active_index();
                let next = if up {
                    Some(at.map_or(0, |i| (i + 1).min(last)))
                } else {
                    at.and_then(|i| i.checked_sub(1))
                };
                self.via = next.map(|i| Upstream {
                    model,
                    tag: endpoints[i].tag.clone(),
                });
            }
            Focus::Effort => {
                self.effort_idx = if up {
                    (self.effort_idx + 1).min(EFFORT_LADDER.len() - 1)
                } else {
                    self.effort_idx.saturating_sub(1)
                };
            }
            Focus::Temperature => {
                self.temperature =
                    step_knob(self.temperature, up, TEMP_STEP, TEMP_MAX, TEMP_PLACES);
            }
            Focus::TopP => {
                self.top_p = step_knob(self.top_p, up, TOP_P_STEP, TOP_P_MAX, TOP_P_PLACES);
            }
        }
    }

    /// Recompute [`Self::rows`], best first, each ranked on its own
    /// `label / model` (two accounts may list the same model), and clamp the
    /// selection into them.
    fn refilter(&mut self) {
        let mut rows: Vec<(String, Row)> = Vec::new();
        for account in self.accounts() {
            if let ModelsState::Loaded(models) = &account.models {
                rows.extend(models.iter().map(|model| {
                    let row = (account.id.clone(), model.clone());
                    (format!("{} / {model}", account.label), row)
                }));
            }
        }
        self.rows =
            ral_core::text::rank_by(self.query.trim(), rows, |r: &(String, _)| r.0.as_str())
                .into_iter()
                .map(|(_, row)| row)
                .collect();
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    /// Headline and reason of each failed listing, or of there being none.
    fn notes(&self) -> impl Iterator<Item = (String, String)> {
        let none = matches!(self.accounts.as_deref(), Some([])).then(|| {
            let remedy = "/login signs in to a plan, /providers takes a key";
            ("no account has a model to pick".into(), remedy.into())
        });
        let failed = (self.accounts().iter()).filter_map(|account| match &account.models {
            ModelsState::Failed(reason) => Some((
                format!("{} could not list its models", account.label),
                reason.clone(),
            )),
            _ => None,
        });
        none.into_iter().chain(failed)
    }

    // --- rendering -----------------------------------------------------------

    /// Draw the overlay over the centre of `frame`.
    pub fn render(&self, f: &mut Frame, frame: Rect) {
        let width = overlay::body_width(BODY_W, frame);
        let notes = self.note_lines(width);
        // The list gives way to the notes; its border takes two rows.
        let list = overlay::scrolling(frame, VISIBLE_ROWS, 8 + notes.len()) + 2;
        // The via row stands even for a model that does not route, so the height never jumps.
        // Six rows of one line stand with the list.
        let notes = text::cut_rows(notes, overlay::body_height(frame).saturating_sub(6 + list));
        let heights = [1, 1, list, 1, 1, 1, 1, notes.len()];
        let body = overlay::draw(
            f,
            frame,
            Anchor::Centre,
            (width, heights.iter().sum()),
            " MODEL ",
            &[
                "Esc cancel",
                "Enter apply",
                "Tab next field",
                if self.focus == Focus::Search {
                    "↑↓ select model"
                } else {
                    "←→ change value"
                },
            ],
        );
        let [search, status, list, via, effort, temp, top_p, note] = Layout::vertical(
            heights.map(|rows| Constraint::Length(u16::try_from(rows).unwrap_or(u16::MAX))),
        )
        .areas(body);
        self.render_list(f, list);
        for (line, at) in [
            (self.search_line(search.width.into()), search),
            (self.status_line(), status),
            (self.via_line(via.width), via),
            (self.effort_line(self.has(Focus::Effort)), effort),
            (self.temp_line(self.has(Focus::Temperature)), temp),
            (self.top_p_line(self.has(Focus::TopP)), top_p),
        ] {
            f.render_widget(Paragraph::new(line), at);
        }
        f.render_widget(Paragraph::new(notes), note);
    }

    fn field_label(&self, field: Focus) -> Span<'static> {
        let style = if self.focus == field { HOT } else { DIM };
        Span::styled(FIELD_LABEL.left(field.label()), style)
    }

    fn search_line(&self, width: usize) -> Line<'static> {
        let focused = self.focus == Focus::Search;
        let query_style = if focused {
            Style::default().fg(CYAN)
        } else {
            Style::default().fg(SLATE)
        };
        let caret = if focused { "▏" } else { " " };
        let label = self.field_label(Focus::Search);
        // The caret takes a column.
        let room = width.saturating_sub(text::cells(&label.content) + 1);
        Line::from(vec![
            label,
            Span::styled(text::elide_middle(&self.query, room), query_style),
            Span::styled(caret, Style::default().fg(CYAN)),
        ])
    }

    fn status_line(&self) -> Line<'static> {
        let n = self.rows.len();
        let text = if self.is_loading() {
            "loading…".to_string()
        } else {
            format!("{n} match{}", if n == 1 { "" } else { "es" })
        };
        Line::from(Span::styled(format!("{}{text}", FIELD_LABEL.left("")), DIM))
    }

    fn render_list(&self, f: &mut Frame, area: Rect) {
        let focused = self.focus == Focus::Search;
        let border = if focused {
            Style::default().fg(CYAN)
        } else {
            DIM
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border);
        let list_area = block.inner(area);
        f.render_widget(block, area);
        if list_area.width < 4 {
            return;
        }

        let window = list_area.height as usize;
        let width = usize::from(list_area.width);
        let label_width = self
            .rows
            .iter()
            .map(|row| text::cells(&self.account(row).label))
            .max()
            .unwrap_or(0)
            .min(width / 2);
        let start = self.selected.saturating_sub(window.saturating_sub(1));
        let lines: Vec<Line<'static>> = self
            .rows
            .iter()
            .enumerate()
            .skip(start)
            .take(window)
            .map(|(i, row)| {
                let selected = Style::default().fg(OVERLAY_BG).bg(CYAN);
                let style = |color| {
                    if i == self.selected {
                        selected
                    } else {
                        Style::default().fg(color)
                    }
                };
                let model = text::truncate_spans(
                    &[Span::styled(row.1.clone(), style(CYAN))],
                    width.saturating_sub(label_width + 2),
                );
                let label = text::elide_middle(&self.account(row).label, label_width);
                let label = Span::styled(label, style(SLATE));
                let used = text::span_run_width(&model) + text::cells(&label.content);
                let mut spans = model;
                spans.push(Span::raw(" ".repeat(width.saturating_sub(used))));
                spans.push(label);
                Line::from(spans).style(if i == self.selected {
                    selected
                } else {
                    Style::default()
                })
            })
            .collect();
        f.render_widget(Paragraph::new(lines), list_area);
    }

    fn unsupported_row(field: Focus) -> Line<'static> {
        Line::from(vec![
            Span::styled(FIELD_LABEL.left(field.label()), DIM),
            Span::styled(
                "not supported by this model",
                DIM.add_modifier(Modifier::ITALIC),
            ),
        ])
    }

    fn via_line(&self, width: u16) -> Line<'static> {
        let focused = self.focus == Focus::Via;
        let label = self.field_label(Focus::Via);
        let auto_style = |active: bool| {
            if active && focused {
                Style::default()
                    .fg(CYAN)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else if active {
                Style::default()
                    .fg(SLATE)
                    .add_modifier(Modifier::DIM | Modifier::REVERSED)
            } else {
                DIM
            }
        };

        let Some(model) = self.highlighted_routed_model() else {
            return Line::from(vec![
                label,
                Span::styled(
                    "OpenRouter routing only",
                    DIM.add_modifier(Modifier::ITALIC),
                ),
            ]);
        };

        let endpoints: &[ProviderEndpoint] = match self.endpoints.get(&model) {
            Some(EndpointsState::Loaded(endpoints)) => endpoints,
            Some(EndpointsState::Loading) => {
                return Line::from(vec![label, Span::styled("loading…", DIM)]);
            }
            Some(EndpointsState::Failed(reason)) => {
                let room = usize::from(width).saturating_sub(text::cells(&label.content) + 8);
                let reason = text::clip(reason, room);
                return Line::from(vec![
                    label,
                    Span::styled(" auto ", auto_style(true)),
                    Span::styled(format!("  {reason}"), DIM.add_modifier(Modifier::ITALIC)),
                ]);
            }
            None => &[],
        };

        let active = self.active_index();
        let tags: Vec<Span<'static>> =
            std::iter::once(Span::styled(" auto ", auto_style(active.is_none())))
                .chain(
                    endpoints
                        .iter()
                        .zip(TAG_HUES.iter().cycle())
                        .enumerate()
                        .map(|(i, (endpoint, &hue))| {
                            let style = if active == Some(i) {
                                Style::default()
                                    .fg(hue)
                                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
                            } else {
                                Style::default().fg(hue).add_modifier(Modifier::DIM)
                            };
                            Span::styled(upstream_label(endpoint), style)
                        }),
                )
                .collect();
        let room = usize::from(width).saturating_sub(text::cells(&label.content) + 4);
        if room == 0 {
            return Line::from(label);
        }
        let arrow = |enabled| {
            if enabled && focused {
                Style::default().fg(CYAN)
            } else {
                DIM
            }
        };
        let mut spans = vec![label, Span::styled("← ", arrow(active.is_some()))];
        // Auto leads the tags.
        let at = active.map_or(0, |i| i + 1);
        let visible = text::window_around(&tags, at, room, DIM);
        let visible = text::truncate_spans(&visible, room);
        let used = text::span_run_width(&visible);
        spans.extend(visible);
        spans.push(Span::raw(" ".repeat(room.saturating_sub(used))));
        spans.push(Span::styled(" →", arrow(at < endpoints.len())));
        Line::from(spans)
    }

    fn effort_line(&self, supported: bool) -> Line<'static> {
        if !supported {
            return Self::unsupported_row(Focus::Effort);
        }
        let focused = self.focus == Focus::Effort;
        #[allow(clippy::cast_precision_loss, reason = "const slice length")]
        let last = GLYPHS.len().saturating_sub(1).max(1) as f32;
        let mut spans = vec![self.field_label(Focus::Effort)];
        for (i, glyph) in GLYPHS.iter().enumerate() {
            #[allow(
                clippy::cast_precision_loss,
                reason = "enumerate index over a small const-length slice"
            )]
            let value = mix(EFFORT_DIM, EFFORT_BRIGHT, i as f32 / last);
            let mut style = Style::default().fg(value);
            if !focused {
                style = style.add_modifier(Modifier::DIM);
            }
            if i == self.effort_idx {
                style = style.add_modifier(Modifier::REVERSED | Modifier::BOLD);
            }
            spans.push(Span::styled(*glyph, style));
        }
        // Every readout starts level with the tracks'.
        spans.push(Span::raw(" ".repeat(TRACK_W - GLYPHS.len())));
        let chosen = EFFORT_LADDER[self.effort_idx].0;
        let label_style = if focused {
            HOT
        } else {
            Style::default().fg(SLATE)
        };
        spans.push(Span::styled(format!("  {chosen}"), label_style));
        Line::from(spans)
    }

    /// [`TRACK_W`] cells filled to `value / max`; `auto` draws it all faint.
    fn track_line(
        &self,
        field: Focus,
        value: Option<f64>,
        max: f64,
        places: usize,
        hue: impl Fn(usize) -> Color,
    ) -> Line<'static> {
        let focused = self.focus == field;
        let mut spans = vec![self.field_label(field)];

        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "t/max in [0,1], TRACK_W is a small const"
        )]
        let filled = value.map_or(0, |t| ((t / max) * TRACK_W as f64).round() as usize);
        for i in 0..TRACK_W {
            let on = value.is_some() && i < filled;
            let glyph = if on { "█" } else { "░" };
            let mut style = Style::default().fg(hue(i));
            if !on || !focused {
                style = style.add_modifier(Modifier::DIM);
            }
            spans.push(Span::styled(glyph, style));
        }

        let readout = match value {
            Some(t) => format!("  {t:.places$}"),
            None => "  auto".to_string(),
        };
        let readout_style = if focused {
            HOT
        } else {
            Style::default().fg(SLATE)
        };
        spans.push(Span::styled(readout, readout_style));
        Line::from(spans)
    }

    fn temp_line(&self, supported: bool) -> Line<'static> {
        if !supported {
            return Self::unsupported_row(Focus::Temperature);
        }
        #[allow(clippy::cast_precision_loss, reason = "const track width")]
        let last = (TRACK_W - 1).max(1) as f32;
        #[allow(
            clippy::cast_precision_loss,
            reason = "enumerate index over a small const-length range"
        )]
        let hue = |i: usize| mix(COLD, WARM, i as f32 / last);
        self.track_line(
            Focus::Temperature,
            self.temperature,
            TEMP_MAX,
            TEMP_PLACES,
            hue,
        )
    }

    fn top_p_line(&self, supported: bool) -> Line<'static> {
        if !supported {
            return Self::unsupported_row(Focus::TopP);
        }
        self.track_line(Focus::TopP, self.top_p, TOP_P_MAX, TOP_P_PLACES, |_| {
            NUCLEUS
        })
    }

    /// Each note after a blank row: a bold `⚠` headline, then its reason
    /// wrapped, never truncated, beneath.
    fn note_lines(&self, width: u16) -> Vec<Line<'static>> {
        let width = width as usize;
        let bold = Style::default().fg(RED).add_modifier(Modifier::BOLD);
        let plain = Style::default().fg(RED);
        self.notes()
            .flat_map(|(headline, reason)| {
                let head = text::hang(
                    &[Span::styled("⚠ ", bold)],
                    vec![Span::styled(headline, bold)],
                    width,
                );
                let body = text::hang(&[Span::raw("  ")], vec![Span::styled(reason, plain)], width);
                std::iter::once(Line::default())
                    .chain(head)
                    .chain(body)
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[cfg(test)]
pub(super) mod tests;
