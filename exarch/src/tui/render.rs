//! Frame drawing: [`strips`] lays the frame out as a value, [`draw`] paints it
//! into a [`Term`].

use std::io::{self, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::{
    execute,
    terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate},
};

use ratatui::{
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Padding, Paragraph},
};

use crate::provider::{Tuning, effort_label};

use super::App;
use super::app::Overlay;
use super::block::queued_prompt_rows;
use super::gesture::{FrameGeom, Toast};
use super::line;
use super::matrix;
use super::overlay::HOT;
use super::palette::{LIME_HOT, PROMPT_FRAME, READ_W, RED_HOT, SLATE};
use super::proposal;
use super::row::Row;
use super::scrollback::{RowPos, Scrollback};
use super::select::highlight_range;
use super::status::{StateSpan, rule_line};
use super::terminal::Term;
use super::text::{cells, clip, cut_rows, whole};

const PROMPT_PAD_H: u16 = 1;

/// Left gutter shared by the transcript, queued-prompt strip, and rule line,
/// so the rail sits off the terminal edge.
const LEFT_MARGIN: u16 = 2;
/// The register appears only with this many columns spare beside the
/// `READ_W`-capped transcript, and then takes all of them.
const REGISTER_MIN_W: u16 = 35;

/// Braille spinner for the terminal tab title; one glyph per 64 ms.
const SPINNER: &[char] = &[
    '\u{280B}', '\u{2819}', '\u{2839}', '\u{2838}', '\u{283C}', '\u{2834}', '\u{2826}', '\u{2827}',
    '\u{2807}', '\u{280F}',
];

/// The frame's strips, top to bottom.  Zero-height strips are painted by
/// nothing, so a missing tab row or queue costs no branch downstream.
struct Strips {
    text: Rect,
    /// Beside the transcript, in the margin `READ_W` leaves free.
    register: Option<Rect>,
    queued: Rect,
    tabs: Rect,
    prompt: Rect,
    status: Rect,
    footer: Rect,
}

/// Lay out `area`, for heights that the caller has settled from this frame's rows.
fn strips(area: Rect, [queued_h, tab_h, prompt_h]: [u16; 3], has_pins: bool) -> Strips {
    // Settled before the layout: the vertical split keeps full width, so
    // `area.width` stands in for the content row's width.
    let register_w = area.width.saturating_sub(LEFT_MARGIN + READ_W);
    let show_register = has_pins && register_w >= REGISTER_MIN_W;
    // The transcript's floor is a budget `matrix::height` spends, never a
    // constraint: ratatui ranks `Min` above `Length`, so a floor here would
    // outrank the prompt and crush the editor on a short frame.
    let [content, _breath, queued, tabs, prompt, status, footer] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(queued_h),
        Constraint::Length(tab_h),
        Constraint::Length(prompt_h),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    // Capping the transcript at READ_W is what keeps the register to dead
    // margin, so it never narrows prose.
    let content = indent(content);
    let (text, register) = if show_register {
        let [text, register] =
            Layout::horizontal([Constraint::Length(READ_W), Constraint::Fill(1)]).areas(content);
        (text, Some(register))
    } else {
        (content, None)
    };
    Strips {
        text,
        register,
        queued: indent(queued),
        tabs,
        prompt,
        status: indent(status),
        footer,
    }
}

fn indent(r: Rect) -> Rect {
    Rect {
        x: r.x + LEFT_MARGIN,
        width: r.width.saturating_sub(LEFT_MARGIN),
        ..r
    }
}

/// Paint one frame into `term`, and say whether it was painted.
pub(super) fn draw(app: &mut App, term: &mut Term) -> io::Result<bool> {
    app.reconcile_input_focus();
    let area = Rect::from((Position::ORIGIN, term.size()?));
    let focused = app.tabs.focused();
    // Both strips are owned lines, so this frame's rows are read here and
    // dropped before the transcript's own `&mut` borrow of the focused view.
    let rows = app.rows();
    let prompt_hint = prompt_hint(app);
    let queued_lines = queued_lines(app, area);
    let navigating = app.matrix_navigating();
    // An ended count is a line, so a second agent keeps the list up for good.
    let ended = app.tabs.ended();
    let listed = rows.len() + usize::from(ended > 0);
    let tabs = if navigating || listed > 1 { listed } else { 0 };
    let prompt_h = prompt_height(app, area, queued_lines.len() + tabs.min(2));
    let taken = usize::from(prompt_h) + queued_lines.len();
    let tab_h = matrix::height(area.height.into(), taken, tabs);
    let cursor = app.matrix_cursor(&rows);
    let matrix_lines = (tab_h > 0).then(|| matrix::strip(&rows, focused, cursor, tab_h, ended));
    let prompt_status = app
        .is_steerable()
        .then(|| {
            [
                app.prompt_state.search_status(),
                app.prompt_state.paste_preview(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" | ")
        })
        .filter(|status| !status.is_empty());
    let pins: Vec<_> = (app.window.log().pins(focused))
        .filter(|_| app.window.lives(focused))
        .map_or_default(|pins| pins.values().cloned().collect());
    let heights =
        [queued_lines.len(), tab_h, prompt_h.into()].map(|h| u16::try_from(h).unwrap_or(u16::MAX));
    let s = strips(area, heights, !pins.is_empty());
    // Built before the `scrollback_mut` borrow that `render_window` needs.
    let register_lines: Vec<Line<'static>> = match (app.tabs.scrollback(focused), s.register) {
        (Some(sb), Some(reg)) => cut_rows(
            line::render_register(&pins, reg.width, sb.agent().hue()),
            reg.height.into(),
        ),
        _ => Vec::new(),
    };
    let cut = match &app.overlay {
        Some(Overlay::Rewind(o)) if o.tab == focused => Some(o.anchor()),
        _ => None,
    };
    let height = usize::from(s.text.height);
    let (mut rows, places, scroll_pct, cut) = app
        .view(focused, s.text.width, height, cut)
        .map_or((Vec::new(), Vec::new(), None, None), |(w, cut)| {
            (w.lines, w.places, w.scroll_pct, cut)
        });
    app.gesture.record_frame(FrameGeom {
        text: s.text,
        places: places.clone(),
        tab: focused,
    });
    paint_selection(app, &mut rows, &places);
    paint_hover(app, &mut rows, &places);
    // Ghost every row from the cut: the preview of what Enter would undo.
    if let Some(cut) = cut {
        for (row, _) in rows
            .iter_mut()
            .zip(&places)
            .filter(|(_, at)| at.block >= cut)
        {
            row.ghost();
        }
    }
    // As in export, rejoin each row's margin and content.
    let lines: Vec<Line<'static>> = rows.into_iter().map(Row::into_line).collect();

    app.prompt_state.style_prompt(app.is_steerable());
    let state = app.state(focused).unwrap_or(StateSpan::Ended);
    let (last_input, context_window) = app
        .tabs
        .scrollback(focused)
        .map_or((0, None), Scrollback::gauge);
    let total_usage = app.window.log().usage();
    let (account, model) = status_model(app);
    let status = match app.window.lost_link() {
        Some(lost) => Line::styled(
            clip(lost, s.status.width.into()),
            Style::default().fg(RED_HOT),
        ),
        None => rule_line(
            s.status.width.into(),
            state,
            scroll_pct,
            &total_usage,
            last_input,
            context_window,
            (&account, &model),
        ),
    };
    // Whether `/detach` would leave an exarchate that goes on.
    let leaves = app.window.started() && app.window.run_info().alone.is_none();
    // Field-wise from here: the editor draws through `&mut prompt_state` while
    // the rest of the frame reads its siblings.
    let App {
        prompt_state,
        gesture,
        overlay,
        window,
        ..
    } = &mut *app;

    // A tail-following redraw rewrites every visible cell, so without an
    // atomic swap a terminal scanning mid-write shows half a frame.  `drawn?`
    // waits until after `End`: a failed draw must not strand the terminal in
    // synchronized mode.
    execute!(io::stdout(), BeginSynchronizedUpdate)?;
    let drawn = term.draw(|f| {
        // Resized since it was laid out: the resize brings the next frame.
        if f.area() != area {
            return;
        }
        f.render_widget(Paragraph::new(lines.as_slice()), s.text);
        if let Some(reg) = s.register {
            f.render_widget(Paragraph::new(register_lines), reg);
        }
        f.render_widget(Paragraph::new(queued_lines), s.queued);
        if let Some(matrix) = matrix_lines {
            f.render_widget(Paragraph::new(matrix), s.tabs);
        }
        f.render_widget(Paragraph::new(status), s.status);
        // One geometry for the box's interior: the editor draws inside it, and
        // the completion popup aligns its left edge with the text.
        let inner = prompt_block(Style::default()).inner(s.prompt);
        if let Some(line) = prompt_hint {
            let block = prompt_block(Style::default().fg(SLATE).add_modifier(Modifier::DIM));
            f.render_widget(Paragraph::new(line).block(block), s.prompt);
        } else {
            f.render_widget(prompt_block(Style::default().fg(PROMPT_FRAME)), s.prompt);
            prompt_state.render(f, inner);
            // No native cursor while an overlay owns the keyboard, or it
            // peeks out from beneath it.
            if overlay.is_none()
                && !navigating
                && let Some(at) = prompt_state.cursor_screen_position()
            {
                f.set_cursor_position(at);
            }
            // The slash-command popup rises out of the prompt box over the
            // transcript, reserving no row of its own: nothing below the prompt
            // is free, and a layout that grew and shrank with the typing would
            // shift the whole frame under the reader.
            if overlay.is_none()
                && !navigating
                && let Some(menu) = prompt_state.menu()
            {
                let h = menu.height().min(s.prompt.y);
                menu.render(
                    f,
                    Rect {
                        x: inner.x,
                        y: s.prompt.y - h,
                        width: inner.width,
                        height: h,
                    },
                );
            }
        }
        // The path leads, so a narrow footer cuts what follows it.
        let said = gesture
            .toast()
            .map_or_else(String::new, |toast| match toast {
                Toast::Copied(n) => format!("[{n} characters copied]"),
                Toast::Reply(n) => format!("[copied the latest reply: {n} lines]"),
                Toast::Tail(n, Some(file)) => format!("[all in {file}; last {n} bytes copied]"),
                Toast::Tail(n, None) => {
                    format!("[too long: last {n} bytes copied, the whole not saved]")
                }
                Toast::CopyFailed => "[copy failed]".to_owned(),
            });
        let said = clip(&said, s.footer.width.into());
        let room = usize::from(s.footer.width) - cells(&said);
        let footer = prompt_status.map_or_else(
            || footer_hint(navigating, leaves, room),
            |status| {
                Line::from(Span::styled(
                    clip(&status, room),
                    Style::default().fg(SLATE),
                ))
            },
        );
        f.render_widget(Paragraph::new(footer), s.footer);
        let said = Line::styled(said, Style::default().fg(LIME_HOT)).right_aligned();
        f.render_widget(Paragraph::new(said), s.footer);
        // Last, so the overlay floats over every strip already painted.
        match overlay {
            Some(Overlay::Picker(p, _)) => p.render(f, area),
            Some(Overlay::Login(l)) => l.render(f, area),
            Some(Overlay::Rewind(r)) => r.render(f, area),
            Some(Overlay::Providers(p)) => p.render(f, area),
            Some(Overlay::Runs(r)) => r.render(f, area),
            Some(Overlay::Proposal(p)) => p.render(window, f, area),
            Some(Overlay::Board(b)) => b.render(window.now(), f, area),
            None => {}
        }
    });
    execute!(io::stdout(), EndSynchronizedUpdate)?;
    Ok(drawn?.area == area)
}

/// The focused agent's account, as the log labels it and with a `/`, and model; the rung in
/// force is the picker's own ladder label, a model with no reasoning control
/// reading `auto`.
fn status_model(app: &App) -> (String, String) {
    let shown = |label: &str, model: &str, tuning: &Tuning| {
        let effort = effort_label(&tuning.effort).unwrap_or("custom");
        (format!("{label}/"), format!("{model} ({effort})"))
    };
    if !app.window.started() {
        return (String::new(), "no model".into());
    }
    let focused = app.tabs.focused();
    (app.window.log().selected(focused))
        .filter(|_| app.window.lives(focused))
        .map_or_default(|selected| shown(&selected.label, &selected.model, &selected.tuning))
}

/// The draft gets what the `others` leave, and scrolls in it.
fn prompt_height(app: &App, area: Rect, others: usize) -> u16 {
    let prompt_w = area.width.saturating_sub(2 + 2 * PROMPT_PAD_H);
    // A blank, the status line, the footer and a line of transcript.
    let taken = u16::try_from(others + 4).unwrap_or(u16::MAX);
    let room = area.height.saturating_sub(taken).max(3);
    app.prompt_state.height_hint(prompt_w, room)
}

/// Draw queued prompts and commands in input order, like committed prompts,
/// at most a third of the frame; then the line for a proposal that waits.
pub(super) fn queued_lines(app: &App, area: Rect) -> Vec<Line<'static>> {
    let focused = app.tabs.focused();
    let queued = if app.window.lives(focused) {
        app.window.log().queued(focused)
    } else {
        Vec::new()
    };
    let w = area.width.saturating_sub(LEFT_MARGIN).min(READ_W);
    let mut lines: Vec<_> = queued_prompt_rows(&queued, w, usize::from((area.height / 3).max(1)))
        .into_iter()
        .map(Row::into_line)
        .collect();
    if app.overlay.is_none()
        && let Some((_, asked)) = app.window.proposal(focused)
    {
        // The key leads, which a long name must not push off.
        let said = format!("Ctrl-O · {}", proposal::asks(asked));
        lines.push(Line::styled(clip(&said, w.into()), HOT));
    }
    lines
}

/// Set the terminal tab title: a spinner until the focused agent yields to the
/// human, a block once it waits.  Skipped when the composed title is unchanged.
pub(super) fn emit_tab_title(app: &mut App) {
    let working = !app.focused_waiting();
    let glyph = if working {
        SPINNER[(SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            / 64) as usize
            % SPINNER.len()]
    } else {
        '█'
    };
    let title = format!("{glyph} exarch: {}", app.cwd_basename);
    if app.last_title == title {
        return;
    }
    let seq = ral_core::io::ansi::osc_set_title(&title);
    let _ = std::io::stdout().write_all(seq.as_bytes());
    let _ = std::io::stdout().flush();
    app.last_title = title;
}

/// Reverse-video the part of the active selection inside the visible window.
fn paint_selection(app: &App, rows: &mut [Row], places: &[RowPos]) {
    let Some((lo, hi)) = app.gesture.selection() else {
        return;
    };
    for (row, &at) in rows.iter_mut().zip(places) {
        if !(lo.at..=hi.at).contains(&at) {
            continue;
        }
        // Every row goes through `highlight_range`, interior ones included: it
        // is the only thing that knows where content starts, and an interior
        // row painted span-wise would light the margin.
        let from = if at == lo.at { lo.col } else { 0 };
        let to = if at == hi.at { hi.col } else { u16::MAX };
        highlight_range(row, from, to);
    }
}

/// Light the rail glyph of the hovered dialable part.  Only its first row
/// carries a glyph, so a part scrolled past its header shows no mark.
fn paint_hover(app: &App, rows: &mut [Row], places: &[RowPos]) {
    let Some(target) = app.gesture.hover() else {
        return;
    };
    let Some(sb) = app.tabs.focused_scrollback() else {
        return;
    };
    let Some(head) = sb.block_head(target) else {
        return;
    };
    if let Some((row, _)) = rows.iter_mut().zip(places).find(|&(_, &at)| at == head) {
        row.hover();
    }
}

/// The watch-only banner for a tab without a live agent in the prompt slot,
/// or `None` where the textarea is editable.
fn prompt_hint(app: &App) -> Option<Line<'static>> {
    if app.is_steerable() {
        return None;
    }
    let hint = if app.may_only_leave() {
        " no agent is left: Ctrl-D leaves ".into()
    } else {
        let name = app.tabs.focused_name();
        format!(" watching {name}: Tab to choose another agent ")
    };
    Some(Line::from(Span::styled(
        hint,
        Style::default()
            .fg(SLATE)
            .add_modifier(Modifier::DIM | Modifier::ITALIC),
    )))
}

/// The prompt's rounded chrome in `border` ink: the editor renders bare text,
/// so the box is exarch's, and the hint and editor paths share it.
fn prompt_block(border: Style) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border)
        .padding(Padding::horizontal(PROMPT_PAD_H))
}

/// How to leave comes first, since a narrow screen keeps only the first few.
fn footer_hint(navigating: bool, leaves: bool, width: usize) -> Line<'static> {
    let st = Style::default()
        .fg(SLATE)
        .add_modifier(Modifier::DIM | Modifier::ITALIC);
    let leave: &[_] = if leaves {
        &["/detach to leave", "/quit to end"]
    } else {
        &["/quit to leave"]
    };
    let rest = [
        "Tab agents",
        "Ctrl-C copy/cancel",
        "drag copy (⇧ native)",
        "Ctrl-G editor",
    ];
    let hints = if navigating {
        vec!["Esc leave", "↑↓ select", "Enter attach"]
    } else {
        [leave, &rest].concat()
    };
    let hint = whole(&hints, " | ", width.saturating_sub(2));
    Line::from(Span::styled(format!(" {hint}"), st))
}
