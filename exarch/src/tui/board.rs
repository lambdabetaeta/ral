//! The dialog of `/board`: a timeline of posts, and the views that it was reached from.

mod post;

use super::app::Input;
use super::overlay::{self, Anchor};
use super::palette::{READ_W, SLATE};
use super::text::{cut_rows, hang, truncate_spans};
use crate::record::PostingId;
use crate::window::{PAGE, Page, Posting, Posts, Question};
use ral_core::syntax::printable;
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Stylize as _;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::collections::VecDeque;
use std::ops::Range;
use std::{iter, mem};

pub(super) struct BoardOverlay {
    here: View,
    back: Vec<View>,
    /// How many rows the posts last had.
    page: isize,
}

struct View {
    of: Posts,
    /// As on the screen, the first at the top.
    posts: VecDeque<Shown>,
    /// The chosen post, and the row where its header stands. All is laid from there, so what goes
    /// in above moves nothing.
    at: PostingId,
    row: isize,
    /// The title counts the later ones.
    seen: PostingId,
    /// The log's newest post when nothing newer was left.
    heard: Option<PostingId>,
    /// Nothing older is left.
    whole: bool,
    asking: Asking,
}

struct Shown {
    post: Posting,
    /// Its body, laid for `width`, which is 0 before it is.
    rows: Vec<Line<'static>>,
    width: usize,
}

enum Asking {
    Nothing,
    /// The number of the question, and the log's newest post then.
    At(u64, Page, PostingId),
    Refused(String),
}

impl BoardOverlay {
    /// On what the words after `/board` ask for, or the three forms there are.
    pub(super) fn open(asked: &str) -> Result<Self, String> {
        let id = asked.parse().ok().map(PostingId);
        let of = match (asked.strip_prefix('#'), id) {
            _ if asked.is_empty() => Posts::All,
            (Some(theme), _) if theme.split_whitespace().eq([theme]) => {
                Posts::Tag(theme.to_lowercase())
            }
            (_, Some(id)) => Posts::Thread(id),
            _ => return Err("say /board, /board #theme or /board 17".into()),
        };
        Ok(Self {
            here: View::new(of, id.unwrap_or_default()),
            back: Vec::new(),
            page: 0,
        })
    }

    /// What the view lacks, to be asked under `number`; `newest` is the greatest post that the
    /// log names.
    pub(super) fn question(&mut self, number: u64, newest: PostingId) -> Option<Question> {
        let page = self.here.lacks(newest, self.page)?;
        self.here.asking = Asking::At(number, page.clone(), newest);
        let of = self.here.of.clone();
        Some(Question::Board { of, page })
    }

    fn views(&mut self) -> impl Iterator<Item = &mut View> {
        iter::once(&mut self.here).chain(&mut self.back)
    }

    /// The answer to the question `number`, for the view that still waits for it.
    pub(super) fn take(&mut self, number: u64, answer: Result<Vec<Posting>, String>) {
        let waits = |view: &&mut View| matches!(view.asking, Asking::At(n, ..) if n == number);
        if let Some(view) = self.views().find(waits) {
            view.hear(answer);
        }
    }

    /// The link is back: what was asked over the lost one is asked again.
    pub(super) fn ask_anew(&mut self) {
        for view in self.views() {
            if matches!(view.asking, Asking::At(..)) {
                view.asking = Asking::Nothing;
            }
        }
    }

    /// Whether the dialog stays open.
    pub(super) fn input(&mut self, input: &Input) -> bool {
        match input {
            Input::Cancel => return self.back.pop().map(|view| self.here = view).is_some(),
            Input::Key(code) => match self.here.opens(*code) {
                Some(of) => {
                    let next = View::new(of, self.here.at);
                    self.back.push(mem::replace(&mut self.here, next));
                }
                None => self.here.key(*code, self.page),
            },
            Input::Save | Input::Paste(_) => {}
        }
        true
    }

    /// The ages that are shown at `now`, the exarchate's time in ms.
    pub(super) fn ages(&self, now: u64) -> Vec<String> {
        let posts = self.here.posts.iter();
        posts.map(|shown| post::age(&shown.post, now)).collect()
    }

    pub(super) fn render(&mut self, now: u64, f: &mut Frame, frame: Rect) {
        let width = overlay::body_width(READ_W + 2, frame);
        let height = overlay::body_height(frame);
        let room = usize::from(width.saturating_sub(2));
        let note = self.here.note(room, height);
        let page = height.saturating_sub(note.len());
        self.page = page.cast_signed();
        let mut lines = self.here.draw(room, self.page, now);
        if !lines.is_empty() {
            lines.resize(page, Line::default());
        }
        lines.extend(note);
        let first = self.back.is_empty();
        let hints = [
            if first { "esc close" } else { "esc back" },
            "↑↓ choose",
            "enter open",
            "# theme",
            "@ author",
            "pgup/pgdn page",
            "home first",
        ];
        let (size, title) = ((width, height), self.here.title());
        let body = overlay::draw(f, frame, Anchor::Centre, size, &title, &hints);
        f.render_widget(Paragraph::new(lines), body);
    }
}

impl Shown {
    /// Of its header and its body.
    fn height(&self) -> isize {
        self.rows.len().cast_signed() + 1
    }
}

impl View {
    /// On `at` if it has that, with as much above it as there is room for.
    const fn new(of: Posts, at: PostingId) -> Self {
        Self {
            // It is read from its oldest post on.
            whole: matches!(of, Posts::Thread(_)),
            of,
            posts: VecDeque::new(),
            at,
            row: isize::MAX / 2,
            seen: PostingId(0),
            heard: None,
            asking: Asking::Nothing,
        }
    }

    /// The page to ask for. Each begins where what is held ends, and its answer brings more or
    /// says that there is none, so none is asked for twice.
    fn lacks(&self, newest: PostingId, page: isize) -> Option<Page> {
        let last = self.posts.back().map(|shown| shown.post.id);
        let ends = || (self.places().last()).is_some_and(|rows| rows.start < page);
        match self.asking {
            Asking::At(..) | Asking::Refused(_) => None,
            Asking::Nothing if last.is_none() && !self.whole => Some(Page::Before(None)),
            Asking::Nothing if Some(newest) > self.heard => Some(Page::After(self.greatest())),
            Asking::Nothing => (!self.whole && ends()).then_some(Page::Before(last)),
        }
    }

    fn hear(&mut self, answer: Result<Vec<Posting>, String>) {
        let Asking::At(_, page, newest) = mem::replace(&mut self.asking, Asking::Nothing) else {
            return;
        };
        let posts = match answer {
            Ok(posts) => posts,
            Err(why) => return self.asking = Asking::Refused(why),
        };
        let (short, older) = (posts.len() < PAGE, matches!(page, Page::Before(_)));
        for post in posts {
            let (rows, width) = (Vec::new(), 0);
            let shown = Shown { post, rows, width };
            if older || matches!(self.of, Posts::Thread(_)) {
                self.posts.push_back(shown);
            } else {
                self.posts.push_front(shown);
            }
        }
        if self.heard.is_none() {
            // What was there on opening is not new.
            self.seen = self.greatest();
        }
        self.whole |= older && short;
        if page == Page::Before(None) || !older && short {
            self.heard = Some(newest);
        }
    }

    fn greatest(&self) -> PostingId {
        let ids = self.posts.iter().map(|shown| shown.post.id);
        ids.max().unwrap_or_default()
    }

    /// The place of the chosen post among the posts; the first, if it is not one of them.
    fn index(&self) -> usize {
        let at = self.posts.iter().position(|shown| shown.post.id == self.at);
        at.unwrap_or(0)
    }

    fn above(&self) -> isize {
        let above = self.posts.iter().take(self.index());
        above.map(|shown| shown.height() + 1).sum()
    }

    /// The rows of each post; the one after them is the rule's.
    fn places(&self) -> Vec<Range<isize>> {
        let mut next = self.row - self.above();
        let place = |shown: &Shown| {
            let rows = next..next + shown.height();
            next = rows.end + 1;
            rows
        };
        self.posts.iter().map(place).collect()
    }

    /// The one clamp: the chosen post is in sight, and there is no gap above the first.
    fn settle(&mut self, page: isize) {
        if let Some(shown) = self.posts.get(self.index()) {
            let room = page - shown.height();
            self.row = (self.row.clamp(room.min(0), room.max(0))).min(self.above());
            self.at = shown.post.id;
        }
    }

    /// What `code` opens from the chosen post, unless that is here.
    fn opens(&self, code: KeyCode) -> Option<Posts> {
        let post = &self.posts.get(self.index())?.post;
        let of = match code {
            KeyCode::Enter => Posts::Thread(post.id),
            KeyCode::Char('@') => Posts::By(post.author),
            KeyCode::Char('#') => {
                let later = |theme: &&String| matches!(&self.of, Posts::Tag(of) if *theme > of);
                let next = post.themes.iter().find(later);
                Posts::Tag(next.or_else(|| post.themes.first())?.clone())
            }
            _ => return None,
        };
        (of != self.of).then_some(of)
    }

    fn key(&mut self, code: KeyCode, page: isize) {
        if code == KeyCode::Home && matches!(self.asking, Asking::Refused(_)) {
            return self.asking = Asking::Nothing;
        }
        let (i, places) = (self.index(), self.places());
        let Some(end) = places.last().map(|rows| rows.end) else {
            return;
        };
        let last = places.len() - 1;
        let Range { start, end: foot } = places[i];
        // The post to choose, and the rows by which all goes up. One that is higher than the
        // screen is read to its end before the next is chosen.
        let (to, by) = match code {
            KeyCode::Up if start < 0 => (i, start.max(-3)),
            KeyCode::Up => (i.saturating_sub(1), 0),
            KeyCode::Down if foot > page => (i, (foot - page).min(3)),
            KeyCode::Down => (last.min(i + 1), 0),
            KeyCode::PageUp => {
                let above = places.iter().rposition(|rows| rows.start < 0);
                (above.unwrap_or(0), -page)
            }
            KeyCode::PageDown => {
                let below = places.iter().position(|rows| rows.end > page);
                (below.unwrap_or(last), (end - page).clamp(0, page))
            }
            KeyCode::Home => (0, places[0].start),
            _ => return,
        };
        (self.at, self.row) = (self.posts[to].post.id, places[to].start - by);
        self.settle(page);
    }

    /// The posts on a screen of `page` rows, each `width` wide beside its bar.
    fn draw(&mut self, width: usize, page: isize, now: u64) -> Vec<Line<'static>> {
        let whole = matches!(self.of, Posts::Thread(_));
        for shown in &mut self.posts {
            if shown.width != width {
                shown.rows = post::rows(&shown.post, width, whole);
                shown.width = width;
            }
        }
        self.settle(page);
        let mut lines = Vec::new();
        for (shown, rows) in self.posts.iter().zip(self.places()) {
            if rows.end > 0 && rows.start < page {
                self.seen = self.seen.max(shown.post.id);
            }
            for row in rows.start.max(0)..(rows.end + 1).min(page) {
                let mut line = match (row - rows.start).cast_unsigned() {
                    0 => post::header(&shown.post, width, now),
                    _ if row == rows.end => Line::styled("─".repeat(width), overlay::DIM),
                    i => shown.rows[i - 1].clone(),
                };
                let chosen = shown.post.id == self.at && row < rows.end;
                let bar = if chosen { "▌ " } else { "  " };
                line.spans.insert(0, Span::styled(bar, overlay::HOT));
                line.spans = truncate_spans(&line.spans, width + 2);
                lines.push(line);
            }
        }
        lines
    }

    /// What stands under the posts, or in their place.
    fn note(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        let note = match (&self.asking, &self.of) {
            (Asking::Refused(why), _) => format!("not read (home asks again): {why}"),
            _ if !self.posts.is_empty() => return Vec::new(),
            _ if self.heard.is_none() => "reading the board".into(),
            (_, Posts::Thread(id)) => format!("there is no post {id}"),
            _ => "no posts".into(),
        };
        let rows = hang(&[Span::raw("  ")], vec![note.fg(SLATE)], width + 2);
        cut_rows(rows, (height / 3).max(1))
    }

    fn title(&self) -> String {
        let of = match (&self.of, self.posts.front()) {
            (Posts::Tag(theme), _) => format!(" · #{theme}"),
            (Posts::By(_), Some(shown)) => format!(" · @{}", shown.post.name),
            (Posts::Thread(id), _) => format!(" · thread of {id}"),
            _ => String::new(),
        };
        let later = self.posts.iter().filter(|shown| shown.post.id > self.seen);
        let new = match later.count() {
            0 => String::new(),
            new => format!(" · {new} new"),
        };
        printable(&format!(" BOARD{of}{new} "))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
