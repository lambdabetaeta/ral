//! One [`App`] owns the window on the exarchate, the tabs, scrollbacks, prompt and
//! gesture state.  [`App::hear`] folds the window's events into them; what the exarchate
//! holds is asked of the window and kept nowhere else.

use super::DEMOTE_IDLE;
use super::block::Chrome;
use super::board::BoardOverlay;
use super::commands::{self, ask};
use super::gesture::{Effect, GestureState, Toast};
use super::login::{self, LoginOverlay};
use super::matrix::{self, Matrix, Nav};
use super::model_picker;
use super::paste_burst::text_char;
use super::picker::Picker;
use super::prompt::{PromptDrag, PromptState};
use super::proposal::{self, ProposalOverlay};
use super::providers::{self, ProvidersOverlay};
use super::resume::{self, ResumeOverlay};
use super::rewind::{self, RewindOverlay};
use super::scrollback::{RenderWindow, Scrollback, Update};
use super::status::StateSpan;
use super::tabs::{TabRow, Tabs};
use crate::account_store::{AccountStore, StoreErrors};
use crate::app::EXARCH;
use crate::launcher::Launcher;
use crate::provider::{PickByName, ProviderSource};
use crate::record::{AgentId, Commit, Event, Picture, Resumed, UserMessage};
use crate::window::{AgentCommand, Answer, Dial, Window, WindowEvent};
use clipboard::Clipboard;
use image::RgbaImage;
use ral_core::own::OwnError;
use ral_core::path::{CwdPath, Visibility, XdgKind};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::{io, ops::ControlFlow, sync::mpsc};

/// Rows one wheel notch, or one edge-drag step, scrolls; paging keys instead
/// move a frame height, measured per-keystroke off the last drawn content.
const SCROLL_STEP: isize = 3;

/// The handles a submitted line is serviced against, bundled so the command
/// path — `route_submit` into `pick_model` / `login` — threads one context.
pub(crate) struct CommandCtx<'a> {
    /// This computer's accounts, to be changed, or why the window changes none.
    pub(crate) provider_source: Result<&'a ProviderSource, &'a str>,
    /// Over the config files as `reread` last had them, first when this window was made.
    pub(crate) account_store: &'a AccountStore,
    /// Has `account_store` be over the config files as they are now.
    pub(crate) reread: &'a dyn Fn(),
    /// The window was opened in this working directory.
    pub(crate) cwd: &'a CwdPath,
    /// A second stream to the exarchate, for `/export`.
    pub(crate) dial: &'a Dial<'a>,
    /// `/resume` uses the launcher to open another exarchate; `exarch attach` has none.
    pub(crate) launcher: Option<&'a Launcher>,
}

/// A copy of the transcript that waits for its line to be certified.
struct PendingCopy {
    agent: AgentId,
    line: u64,
    text: String,
    toast: Toast,
}

/// The picture on this computer's clipboard, made to fit a message.
fn clipboard_picture() -> Result<Picture, String> {
    let unreadable = "The clipboard holds no picture this window can read: paste words with your \
                      terminal's own paste.";
    let mut clipboard = arboard::Clipboard::new().map_err(|_| unreadable)?;
    // Files first: on macOS a copied file may offer its icon as a picture.
    if (clipboard.get().file_list()).is_ok_and(|files| !files.is_empty()) {
        return Err(
            "The clipboard holds a file, not a picture: open it and copy the picture.".into(),
        );
    }
    let read = clipboard.get_image().map_err(|_| unreadable)?;
    let sides = (read.width.try_into().ok()).zip(read.height.try_into().ok());
    let pixels = sides
        .and_then(|(width, height)| RgbaImage::from_raw(width, height, read.bytes.into_owned()))
        .ok_or(unreadable)?;
    Picture::fitted(pixels.into()).map_err(|why| why.to_string())
}

/// OSC 52 is asked of the window's own terminal.
pub(super) fn to_terminal(bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()
}

/// What a key asks of the UI loop, which alone owns the terminal.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Handoff {
    /// Start an exarchate with this model.
    Start(Box<PickByName>),
    /// Take up the earlier exarchate of this name.
    Take(String),
    /// End the exarchate of this name, which lives.
    End(String),
    /// Compose the draft in `$EDITOR`.
    Compose,
    /// Leave, having asked the exarchate to end.
    Quit,
    /// Leave the exarchate to itself.
    Detach,
}

/// Work finished off the UI thread, applied on it.
pub(super) type Job = Box<dyn FnOnce(&mut App, &CommandCtx<'_>) + Send>;

/// An overlay's input, its chords already resolved.
pub(super) enum Input {
    Key(KeyCode),
    /// [`stop_key`], Ctrl-D, or Esc: every overlay's one cancel chord.
    Cancel,
    /// Ctrl-S: the save chord of an overlay that holds a form.
    Save,
    /// Bracketed paste; only an overlay with a text field reads it.
    Paste(String),
}

/// Ctrl-C, Ctrl-D, Esc → `Cancel`; Ctrl-S → `Save`; any other chorded character
/// nothing; anything else its code.
pub(super) fn input_of(k: &KeyEvent) -> Input {
    if stop_key(k) || ctrl_key(k, 'd') || k.code == KeyCode::Esc {
        return Input::Cancel;
    }
    if ctrl_key(k, 's') {
        return Input::Save;
    }
    match k.code {
        KeyCode::Char(_) if text_char(*k).is_none() => Input::Key(KeyCode::Null),
        code => Input::Key(code),
    }
}

/// Whether `k` is `c` pressed with the Control modifier.
pub fn ctrl_key(k: &KeyEvent, c: char) -> bool {
    matches!(k.code, KeyCode::Char(key) if key.eq_ignore_ascii_case(&c))
        && k.modifiers.contains(KeyModifiers::CONTROL)
}

/// Ctrl-C. With Shift it only copies.
fn stop_key(k: &KeyEvent) -> bool {
    ctrl_key(k, 'c') && !k.modifiers.contains(KeyModifiers::SHIFT)
}

/// A chord that copies and does nothing else.
fn copy_key(k: &KeyEvent) -> bool {
    match k.code {
        KeyCode::Char(c) if c.eq_ignore_ascii_case(&'c') => [
            KeyModifiers::SUPER,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ]
        .contains(&k.modifiers),
        KeyCode::Insert => k.modifiers == KeyModifiers::CONTROL,
        _ => false,
    }
}

/// Save the whole of a copy too long for the terminal, over the last one, where
/// no confined agent can write; its path, as it can be pasted.
fn save_long_copy(text: &str) -> Result<String, OwnError> {
    const FILE: &str = "copy.txt";
    let state = EXARCH.own(XdgKind::State)?;
    state.replace(FILE, text.as_bytes(), Visibility::Secret)?;
    Ok(ral_core::path::shown_at_home(state.path().join(FILE)))
}

#[cfg(test)]
type CopySink = Box<dyn FnMut(&str) -> std::io::Result<clipboard::CopyExtent>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyAction {
    Edit,
    Submit,
    /// Esc — cancels, but an open overlay may claim it first to dismiss itself.
    Cancel,
    /// [`stop_key`] — Stop; inside an overlay it closes the overlay instead.
    Stop,
}

/// Classify one key press in the running UI loop: Ctrl-C stops, Esc
/// cancels, a bare Enter submits when the focused tab is steerable, everything
/// else edits.  The modal overlays bypass this and read their chord from
/// [`input_of`].
pub(super) fn key_action(k: &KeyEvent, enter_submits: bool) -> KeyAction {
    if stop_key(k) {
        return KeyAction::Stop;
    }
    if k.code == KeyCode::Esc {
        return KeyAction::Cancel;
    }
    if enter_submits && k.code == KeyCode::Enter && k.modifiers.is_empty() {
        KeyAction::Submit
    } else {
        KeyAction::Edit
    }
}

/// The one modal overlay that may be open at a time.
pub(super) enum Overlay {
    /// With the tab that it is for.
    Picker(Picker, AgentId),
    Login(LoginOverlay),
    Rewind(RewindOverlay),
    Providers(ProvidersOverlay),
    Resume(ResumeOverlay),
    Proposal(ProposalOverlay),
    Board(BoardOverlay),
}

/// Who a left press hands the gesture to, until release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PressTarget {
    Prompt(PromptDrag),
    Transcript,
    Terminal,
}

/// A chord prefix the next key completes or drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prefix {
    /// `C-x`, of `C-x C-e`.
    CtrlX,
}

/// The frontend's whole state: every tab, the prompt, gestures and the open overlay.
pub(crate) struct App {
    pub(super) window: Window,
    pub(super) tabs: Tabs,
    pub(super) prompt_state: PromptState,
    /// These prompts arrived before a model and agent were ready.
    pub(super) waiting: Vec<UserMessage>,
    /// Errors that no frame has shown yet, for a window that is left to print.
    pub(super) unshown: Vec<String>,
    /// Told already, and still so at the last reading of the accounts.
    unread: StoreErrors,
    /// The tab of each `/limits` that is not answered yet.
    pub(super) awaiting: Vec<AgentId>,
    /// At most one, a later one taking its place.
    pending_copy: Option<PendingCopy>,
    /// Modal in behaviour — [`Self::key`] hands it every key — and in
    /// rendering: drawn last, over the dimmed session.
    pub(super) overlay: Option<Overlay>,
    /// Counts overlays opened, so a [`Job`] can tell whether its overlay is still up.
    pub(super) overlay_gen: u64,
    /// Numbers a board's questions, so that no answer passes for a later one's.
    asks: u64,
    /// Background work sends a [`Job`] here to apply its result.
    pub(super) jobs: mpsc::Sender<Job>,
    pub(super) gesture: GestureState,
    mouse_owner: Option<PressTarget>,
    /// Disarmed by any other input, so it never outlives the next key.
    prefix: Option<Prefix>,
    input_focus: AgentId,
    pub(super) clipboard: Clipboard,
    #[cfg(test)]
    copy_sink: Option<CopySink>,
    /// The matrix's cursor, deliberately separate from [`Tabs::focus`]: moving
    /// around the matrix must not retarget the prompt until the user presses
    /// Enter.
    pub(super) matrix: Matrix,
    pub(super) cwd_basename: String,
    /// Lets `render::emit_tab_title` skip the write when the title is unchanged.
    pub(super) last_title: String,
}

impl App {
    /// Opens on `first`, the first agent born to `window`: its tab, focused,
    /// under the session's card.
    pub(super) fn new(
        window: Window,
        first: AgentId,
        prompt: PromptState,
        jobs: mpsc::Sender<Job>,
    ) -> Self {
        let folder = &window.info().folder;
        let cwd_basename = ral_core::path::basename(folder).to_owned();
        let name = window.log().name(first).unwrap_or_default().to_owned();
        let parent = window.log().parent(first);
        Self {
            tabs: Tabs::new(first, name, parent, Some(window.info().card.clone())),
            window,
            prompt_state: prompt,
            waiting: Vec::new(),
            unshown: Vec::new(),
            unread: StoreErrors::new(),
            awaiting: Vec::new(),
            pending_copy: None,
            overlay: None,
            overlay_gen: 0,
            asks: 0,
            jobs,
            gesture: GestureState::new(),
            mouse_owner: None,
            prefix: None,
            input_focus: first,
            clipboard: Clipboard::new(ral_core::host::var("SSH_CONNECTION").is_some()),
            #[cfg(test)]
            copy_sink: None,
            matrix: Matrix::Watching,
            cwd_basename,
            last_title: String::new(),
        }
    }

    /// Whether the focused tab takes input: until its end has been heard here,
    /// for input held back meanwhile was typed to it.
    pub(super) fn is_steerable(&self) -> bool {
        self.tabs.attended(self.tabs.focused())
    }

    /// A dead or lingering tab has no agent to be busy, so it reads as waiting.
    pub(super) fn focused_waiting(&self) -> bool {
        let focused = self.tabs.focused();
        !self.window.lives(focused) || self.window.log().is_quiesced(focused)
    }

    /// This frame's rows of the matrix.
    pub(super) fn rows(&self) -> Vec<TabRow<'_>> {
        let (log, now) = (self.window.log(), self.window.now());
        self.tabs.rows(
            |id| log.dismissed(id),
            |id| {
                let idle = log.idle(id, now);
                (self.window.lives(id) && log.is_quiesced(id) && idle >= DEMOTE_IDLE)
                    .then_some(idle)
            },
        )
    }

    /// Age out the tabs of the agents that ended.
    pub(super) fn tick(&mut self) {
        let log = self.window.log();
        self.tabs.tick(|id| log.dismissed(id));
    }

    /// Take no more of `id`'s events into its tab.
    pub(super) fn freeze(&mut self, id: AgentId) {
        let log = self.window.log();
        self.tabs.freeze(id, |other| log.dismissed(other));
    }

    /// `id`'s state while the bar shows it.
    pub(super) fn state(&self, id: AgentId) -> Option<StateSpan> {
        if !self.tabs.in_bar(id) {
            None
        } else if self.tabs.lingering(id) {
            Some(StateSpan::Ended)
        } else if self.window.log().dismissed(id) {
            Some(StateSpan::Dismissed)
        } else {
            let vitals = self.window.live_state(id).map(|live| &live.vitals);
            Some(StateSpan::of(vitals, self.window.now()))
        }
    }

    /// Whether `id`'s answer has prose or thought that no record holds yet.
    fn streaming(&self, id: AgentId) -> bool {
        !self.tabs.lingering(id)
            && (self.window.live_state(id)).is_some_and(|live| {
                !live.answer.trim().is_empty() || !live.thought.trim().is_empty()
            })
    }

    /// `id`'s transcript as a frame `width` by `height` draws it, with its
    /// unfinished answer, and the block of the rewind `cut` previewed; `None` once
    /// the tab has left the bar.
    pub(super) fn view(
        &mut self,
        id: AgentId,
        width: u16,
        height: usize,
        cut: Option<u64>,
    ) -> Option<(RenderWindow, Option<usize>)> {
        let lingering = self.tabs.lingering(id);
        let open = (self.window.live_state(id).filter(|_| !lingering)).map_or(("", ""), |live| {
            (live.answer.as_str(), live.thought.as_str())
        });
        let sb = self.tabs.scrollback_mut(id)?;
        Some(match cut {
            Some(anchor) => sb.render_cut_window(width, height, anchor, open),
            None => (sb.render_window(width, height, open), None),
        })
    }

    /// Whether matrix navigation owns the keyboard.
    pub(super) fn matrix_navigating(&self) -> bool {
        matches!(self.matrix, Matrix::Navigating(_))
    }

    /// The cursor this frame draws: a cursor whose agent has gone reads as the
    /// attached tab, the way a stale focus reads.  Resolved at every
    /// use, so a dying child never strands the selection off-list and nothing
    /// has to reconcile it.
    pub(super) fn matrix_cursor(&self, rows: &[TabRow<'_>]) -> Option<AgentId> {
        let Matrix::Navigating(cursor) = self.matrix else {
            return None;
        };
        Some(if rows.iter().any(|row| row.id == cursor) {
            cursor
        } else {
            self.tabs.focused()
        })
    }

    /// Apply one gesture.  Entering needs more than one row; staying does not,
    /// so a fleet that shrinks under the cursor leaves a one-row matrix the
    /// user exits, never a mode that re-arms when a child is born.
    fn matrix_nav(&mut self, nav: Nav) {
        let rows = self.rows();
        let (next, attach) = match (nav, self.matrix_cursor(&rows)) {
            (Nav::Toggle, None) if rows.len() > 1 => {
                (Matrix::Navigating(self.tabs.focused()), None)
            }
            (Nav::Toggle | Nav::Leave, Some(_)) => (Matrix::Watching, None),
            (Nav::Up | Nav::Down, Some(cursor)) => (
                Matrix::Navigating(matrix::neighbour(&rows, cursor, nav == Nav::Down)),
                None,
            ),
            // Enter attaches and leaves, so attach-and-type is one gesture.
            (Nav::Attach, Some(cursor)) => (Matrix::Watching, Some(cursor)),
            _ => (self.matrix, None),
        };
        drop(rows);
        if matches!(self.matrix, Matrix::Navigating(_)) != matches!(next, Matrix::Navigating(_)) {
            self.suspend_input();
        }
        self.matrix = next;
        if let Some(id) = attach {
            self.tabs.set_focus(id);
        }
    }

    /// Open `overlay` in place of any other.
    pub(super) fn open(&mut self, overlay: Overlay) {
        self.suspend_input();
        self.overlay = Some(overlay);
        self.overlay_gen += 1;
    }

    /// Ask what the open dialog lacks.
    pub(super) fn ask_for_dialog(&mut self, ctx: &CommandCtx<'_>) {
        let (number, question) = match &mut self.overlay {
            Some(Overlay::Picker(picker, _)) => (self.overlay_gen, picker.question()),
            Some(Overlay::Board(board)) => {
                self.asks += 1;
                let newest = self.window.log().postings();
                (self.asks, board.question(self.asks, newest))
            }
            _ => return,
        };
        if let Some(question) = question {
            ask(self, ctx, number, question);
        }
    }

    /// Hand `input` to the open overlay; it stays open unless its handler closes it.
    pub(super) fn overlay_input(&mut self, input: &Input, ctx: &CommandCtx<'_>) -> Option<Handoff> {
        let mut overlay = self.overlay.take()?;
        let mut handoff = None;
        let keep = match &mut overlay {
            Overlay::Picker(p, tab) => model_picker::input(p, *tab, input, self, &mut handoff),
            Overlay::Login(l) => login::input(l, input, self, ctx),
            Overlay::Rewind(r) => rewind::input(r, input, self),
            Overlay::Providers(p) => providers::input(p, input, self, ctx),
            Overlay::Resume(r) => match resume::input(r, input) {
                ControlFlow::Break(()) => false,
                ControlFlow::Continue(asked) => {
                    handoff = asked;
                    true
                }
            },
            Overlay::Proposal(p) => proposal::input(p, input, self),
            Overlay::Board(b) => b.input(input),
        };
        if keep {
            self.overlay = Some(overlay);
        }
        handoff
    }

    /// What the clock alone changes on the screen: the rows' idle minutes, whether
    /// the copy's message still shows, and the ages in the menu of `/resume` or on the board.
    pub(super) fn clock(&self) -> (Vec<Option<u64>>, bool, Vec<String>) {
        let minutes = |row: &TabRow<'_>| row.demoted.map(|idle| idle.as_secs() / 60);
        let ages = self.rows().iter().map(minutes).collect();
        let listed = match &self.overlay {
            Some(Overlay::Resume(menu)) => menu.ages(),
            Some(Overlay::Board(board)) => board.ages(self.window.now()),
            _ => Vec::new(),
        };
        (ages, self.gesture.toast().is_some(), listed)
    }

    /// True while a time-driven visual must keep repainting with no event to
    /// drive it: the elapsed-wait bar and the tab-title spinner.
    pub(super) fn animating(&self) -> bool {
        let pending = self
            .state(self.tabs.focused())
            .is_some_and(StateSpan::pending);
        pending || !self.focused_waiting()
    }

    /// Apply a window event; return `Break` when the exarchate ends.
    ///
    /// # Errors
    /// The window lost the exarchate.
    pub(super) fn hear(&mut self, event: WindowEvent) -> io::Result<ControlFlow<()>> {
        match event {
            WindowEvent::Born(id) => self.born(id),
            WindowEvent::Resumed(id, Resumed { turn, bytes }) => self.push_note(
                id,
                &format!("resumed: {turn} turns, {} KB", bytes.div_ceil(1024)),
            ),
            WindowEvent::Slice(commit) => self.commit(&commit),
            WindowEvent::LiveState => {}
            WindowEvent::Answer(number, answer) => self.answered(number, answer),
            WindowEvent::Link => self.link_changed(),
            WindowEvent::Fault(id, why) => {
                if self.tabs.lingering(id) {
                    self.unshown.push(why);
                } else {
                    self.push_error(id, &why);
                }
                if self.pending_copy.take_if(|held| held.agent == id).is_some() {
                    self.push_error(
                        id,
                        "nothing was copied: the exarchate could not record the transcript",
                    );
                }
            }
            WindowEvent::Gone(id, failures) => {
                self.freeze(id);
                let name = self.window.log().name(id).unwrap_or("?").to_owned();
                for why in failures {
                    self.push_error(self.tabs.focused(), &format!("{name}: {why}"));
                }
            }
            WindowEvent::Back {
                agent,
                messages,
                lost,
            } => self.give_back(agent, messages, lost),
            WindowEvent::Declined { agent, why, back } => {
                // Use the original tab if it is shown and still accepts interface updates.
                let shown = self.tabs.attended(agent) && !self.window.log().dismissed(agent);
                let tab = if shown { agent } else { self.tabs.focused() };
                self.push_error(tab, &why);
                if let Some(message) = back {
                    self.give_back(agent, vec![message], false);
                }
            }
            WindowEvent::Certified => self.release_copy(),
            WindowEvent::Trouble(why) => self.trouble(&why),
            WindowEvent::Ended => {
                if let Some(held) = self.pending_copy.take() {
                    self.push_error(
                        held.agent,
                        "nothing was copied: the exarchate ended before the transcript was certified",
                    );
                }
                return Ok(ControlFlow::Break(()));
            }
            WindowEvent::Lost(why) => return Err(io::Error::other(why)),
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Put `messages`, which `agent` did not take, before the draft if it has the focus, and else
    /// into the history: a draft goes to whoever has the focus. `lost` if nobody asked for them.
    fn give_back(&mut self, agent: AgentId, messages: Vec<UserMessage>, lost: bool) {
        let focused = self.tabs.focused();
        let here = agent == focused;
        let place = if here {
            self.prompt_state.restore_stopped_prompts(messages);
            "is back in the draft"
        } else {
            for message in &messages {
                if let Err(why) = self.prompt_state.keep(&message.text) {
                    self.push_error(focused, &why);
                }
            }
            if messages.iter().all(|message| message.pictures.is_empty()) {
                "is in the history: Up brings it back"
            } else {
                "is in the history: Up brings it back, without its pictures"
            }
        };
        let log = self.window.log();
        let name = log.name(agent).unwrap_or("?");
        let went = if log.dismissed(agent) {
            "dismissed"
        } else {
            "closed or cleared"
        };
        let note = match (lost, here) {
            (true, _) => format!("`{name}` was {went} before it took your prompt, which {place}"),
            (false, false) => format!("your prompt to `{name}` {place}"),
            (false, true) => return,
        };
        self.push_note(focused, &note);
    }

    /// What was asked over a lost link is not answered; an open dialog asks again.
    fn link_changed(&mut self) {
        if self.window.lost_link().is_none() {
            match &mut self.overlay {
                Some(Overlay::Picker(picker, _)) => picker.ask_anew(),
                Some(Overlay::Board(board)) => board.ask_anew(),
                _ => {}
            }
        } else if !std::mem::take(&mut self.awaiting).is_empty() {
            let lost = "the link was lost before /limits was answered";
            self.push_error(self.tabs.focused(), lost);
        }
    }

    /// Show an answer. The `number` of what a picker asked is its [`Self::overlay_gen`] and that of
    /// a board's is of [`Self::asks`], so that a later one hears nothing of it; that of a `/limits`
    /// is its tab's.
    pub(super) fn answered(&mut self, number: u64, answer: Answer) {
        let picker = match &mut self.overlay {
            Some(Overlay::Picker(picker, _)) if number == self.overlay_gen => Some(picker),
            _ => None,
        };
        match (answer, picker) {
            (Answer::Limits(readings), _) => {
                let tab = AgentId::new(number);
                if let Some(at) = self.awaiting.iter().position(|&asked| asked == tab) {
                    let _ = self.awaiting.swap_remove(at);
                }
                if !self.tabs.lingering(tab) {
                    self.push_chrome(tab, Chrome::Framed(commands::limits_card(&readings)));
                }
            }
            (Answer::Board(posts), _) => {
                if let Some(Overlay::Board(board)) = &mut self.overlay {
                    board.take(number, posts);
                }
            }
            (Answer::Models(accounts), Some(picker)) => picker.set_accounts(accounts),
            (Answer::Upstreams { model, found }, Some(picker)) => {
                picker.set_endpoints(&model, found.into());
            }
            _ => {}
        }
    }

    /// No tab takes typing any more. The end of the exarchate, which ends the window, may yet be
    /// long in coming, or not come over a lost link.
    pub(super) fn may_only_leave(&self) -> bool {
        !self.tabs.any_attended()
    }

    /// The agents that have ended and have no row, whether or not this window saw them.
    pub(super) fn ended(&self) -> usize {
        let ended = self.window.log().ended();
        ended.filter(|&id| !self.tabs.in_bar(id)).count()
    }

    /// Open the newborn's tab, a root's under the session card.
    fn born(&mut self, id: AgentId) {
        let log = self.window.log();
        let (name, parent) = (log.name(id).unwrap_or_default().to_owned(), log.parent(id));
        let opening = parent.is_none().then(|| self.window.info().card.clone());
        self.tabs.born(id, name, parent, opening);
    }

    /// Apply one born agent's slice in publication order.
    pub(super) fn commit(&mut self, commit: &Commit) {
        let id = commit.agent();
        if self.tabs.lingering(id) {
            return;
        }
        let Some(sb) = self.tabs.scrollback_mut(id) else {
            return;
        };
        match sb.commit(commit) {
            Update::Quiet => return,
            Update::Rewound => {}
            Update::Epoch => self.tabs.retire_subtree(id),
            Update::Closed => self.freeze(id),
        }
        // Another tab taking the focus clears it too.
        if id == self.tabs.focused() {
            self.gesture.clear();
        }
    }

    /// The line a copy that may take in the latest answer rests on; refused while one
    /// streams.
    pub(super) fn copy_line(&self) -> Result<u64, String> {
        let pane = self
            .tabs
            .focused_scrollback()
            .ok_or("this tab has no transcript to copy from")?;
        if self.streaming(self.tabs.focused()) {
            return Err("the answer is still streaming; copy it once it has finished".into());
        }
        Ok(pane.last_line())
    }

    /// Put `text` on the clipboard once `line` is certified, so that a copy
    /// releases nothing provisional.
    pub(super) fn copy_certified(&mut self, line: u64, text: String, toast: Toast) {
        self.pending_copy = Some(PendingCopy {
            agent: self.tabs.focused(),
            line,
            text,
            toast,
        });
        self.window.sync(line);
        self.release_copy();
    }

    fn release_copy(&mut self) {
        let window = &self.window;
        let Some(held) = self
            .pending_copy
            .take_if(|held| window.certified(held.line))
        else {
            return;
        };
        let toast = match self.copy_text(held.agent, &held.text, held.toast) {
            Ok(toast) => toast,
            Err(error) => {
                self.push_error(held.agent, &format!("could not copy: {error}"));
                Toast::CopyFailed
            }
        };
        self.gesture.note(toast);
    }

    pub(super) fn push_chrome(&mut self, id: AgentId, chrome: Chrome) {
        if let Some(sb) = self.tabs.scrollback_mut(id) {
            sb.push_chrome(chrome);
        }
    }

    /// A dim view-local note — a slash legend, a clipboard ack. Drawn, not
    /// recorded: unlike `Forensic::SystemNote` it never becomes a fact.
    pub(super) fn push_note(&mut self, id: AgentId, text: &str) {
        self.push_chrome(id, Chrome::Event(Event::note(text)));
    }

    /// The UI-thread twin of `Agent::note_error`, for view commands that
    /// report their own failures. Drawn, not recorded.
    pub(super) fn push_error(&mut self, id: AgentId, message: &str) {
        self.unshown.push(message.to_owned());
        self.push_chrome(id, Chrome::Event(Event::error(message)));
    }

    /// Show each error once, whether it comes from the exarchate or this window's accounts.
    fn trouble(&mut self, why: &str) {
        if self.unread.insert(why.to_owned()) {
            self.push_error(self.tabs.focused(), why);
        }
    }

    /// Report new account errors and forget those no longer present.
    pub(super) fn report_store_errors(&mut self, unread: StoreErrors) {
        for why in &unread {
            self.trouble(why);
        }
        self.unread = unread;
    }

    pub(super) fn post_command(&mut self, command: AgentCommand) {
        self.window.command(self.tabs.focused(), command);
    }

    /// Route one key press — the loop drops releases — to its one owner, in
    /// order: copy chord, overlay, selection copy, matrix, search, popup, chords, draft.
    pub(super) fn key(&mut self, k: KeyEvent, ctx: &CommandCtx<'_>) -> Option<Handoff> {
        self.reconcile_input_focus();
        self.release_prompt_drag();
        let prefix = self.prefix.take();
        if copy_key(&k) {
            if self.overlay.is_none() {
                self.copy_prompt_selection();
            }
            return None;
        }
        if self.overlay.is_some() {
            return self.overlay_input(&input_of(&k), ctx);
        }
        if self.may_only_leave() && ctrl_key(&k, 'd') {
            return Some(Handoff::Detach);
        }
        if ctrl_key(&k, 'o') && !self.matrix_navigating() {
            proposal::open(self);
            return None;
        }
        if stop_key(&k) && self.copy_prompt_selection() {
            return None;
        }
        let can_edit = self.is_steerable();
        let action = key_action(&k, can_edit);
        if action != KeyAction::Stop && self.matrix_navigating() {
            self.matrix_key(&k);
            return None;
        }
        if can_edit && self.prompt_state.search_key(k) {
            return None;
        }
        if action != KeyAction::Stop
            && (can_edit && self.prompt_state.menu_key(k) || self.matrix_key(&k))
        {
            return None;
        }
        if can_edit && action == KeyAction::Edit {
            match prefix {
                Some(Prefix::CtrlX) => return ctrl_key(&k, 'e').then_some(Handoff::Compose),
                None if ctrl_key(&k, 'g') => return Some(Handoff::Compose),
                // Alt-V too: Windows Terminal keeps Ctrl-V for its own paste.
                None if ctrl_key(&k, 'v')
                    || (k.code, k.modifiers) == (KeyCode::Char('v'), KeyModifiers::ALT) =>
                {
                    self.paste_picture();
                    return None;
                }
                None if ctrl_key(&k, 'x') => {
                    self.prefix = Some(Prefix::CtrlX);
                    return None;
                }
                None => {}
            }
        }
        match action {
            KeyAction::Stop | KeyAction::Cancel => {
                let job = self.stop_focused();
                // A Stop that saw no job may find nothing to stop, so Esc still edits.
                if !job && action == KeyAction::Cancel && can_edit {
                    self.prompt_state.edit_input(k);
                }
            }
            KeyAction::Submit => {
                // Every tab funnels through the one path, which parses
                // before it forks on the focused tab, so a command is never
                // mailed to the model.
                let text = self.prompt_state.submit()?;
                return commands::route_submit(text, self, ctx);
            }
            KeyAction::Edit => self.edit(k),
        }
        None
    }

    /// What Esc, Ctrl-C and `/stop` do: stop the focused agent, if it is at work. Whether a job
    /// was seen.
    pub(super) fn stop_focused(&mut self) -> bool {
        let focused = self.tabs.focused();
        let lives = self.window.lives(focused);
        let job = lives && self.window.log().job(focused).is_some();
        // At work with no job: a command waits, or an engine is being started.
        let works = job
            || lives
                && (self.window.log().waits(focused, |_| true)
                    || (self.window.live_state(focused))
                        .is_some_and(|live| live.vitals.state.pending()));
        if works {
            self.window.stop(focused);
        }
        job
    }

    fn paste_picture(&mut self) {
        if self.clipboard.is_remote() {
            let name = crate::window::start::named(&self.window.info().run);
            let why = format!(
                "This window runs over ssh, so your clipboard is out of its reach. Open the window \
                 on your own computer: `exarch attach {name} --at PLACE`."
            );
            self.push_error(self.tabs.focused(), &why);
        } else {
            self.attach(clipboard_picture);
        }
    }

    /// Add what `prepare` gives to the draft, or say why not. It takes a second for a whole
    /// screen, so it runs on a thread, and one at a time.
    fn attach(&mut self, prepare: impl FnOnce() -> Result<Picture, String> + Send + 'static) {
        if std::mem::replace(&mut self.prompt_state.preparing, true) {
            return;
        }
        self.work(prepare, |app, _, prepared| {
            app.prompt_state.preparing = false;
            match prepared.flatten() {
                Ok(picture) => app.prompt_state.pictures.push(picture),
                Err(why) => app.push_error(app.tabs.focused(), &why),
            }
        });
    }

    /// Do `does` on a thread, and then `then` here with what came of it, or with why there is
    /// no thread.
    pub(super) fn work<T: Send + 'static, D, F>(&self, does: D, then: F)
    where
        D: FnOnce() -> T + Send + 'static,
        F: FnOnce(&mut Self, &CommandCtx<'_>, Result<T, String>) + Send + 'static,
    {
        // Handed over once the thread is there, for a refused spawn drops what it was given.
        let (hand, handed) = mpsc::channel::<(D, F)>();
        let jobs = self.jobs.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            let Ok((does, then)) = handed.recv() else {
                return;
            };
            let done = does();
            drop(jobs.send(Box::new(move |app, ctx| then(app, ctx, Ok(done)))));
        });
        match spawned {
            Ok(_) => drop(hand.send((does, then))),
            Err(why) => {
                let why = format!("this computer gives no thread for it: {why}");
                drop((self.jobs).send(Box::new(move |app, ctx| then(app, ctx, Err(why)))));
            }
        }
    }

    /// Matrix navigation is modal: while it owns the keyboard every key but
    /// Ctrl-C is a matrix gesture or is swallowed, so Esc leaves the surface
    /// instead of cancelling the focused turn, and nothing reaches the draft.
    /// Tab is global, so it enters and leaves even with an editor prefix armed.
    fn matrix_key(&mut self, k: &KeyEvent) -> bool {
        if let Some(nav) = matrix::nav(k, self.matrix_navigating()) {
            self.matrix_nav(nav);
            return true;
        }
        if !self.matrix_navigating() {
            return false;
        }
        // Paging still reads the transcript under the matrix.
        match k.code {
            KeyCode::PageUp => self.apply(self.gesture.scroll_page(-1)),
            KeyCode::PageDown => self.apply(self.gesture.scroll_page(1)),
            _ => {}
        }
        true
    }

    /// Edit the draft after modal owners and global chords have declined it.
    fn edit(&mut self, k: KeyEvent) {
        let can_edit = self.is_steerable();
        // Every key reaches the textarea only on an editable tab, so a lingering
        // subagent is watch-only and the global prompt stays pristine until
        // the user attaches to a live row.
        match k.code {
            // Paging scrolls any tab; bare Up/Down stay bound to history below.
            KeyCode::PageUp => self.apply(self.gesture.scroll_page(-1)),
            KeyCode::PageDown => self.apply(self.gesture.scroll_page(1)),
            // Up/Down walk history only at the buffer's start/end; elsewhere they
            // move the cursor. Up on an empty prompt dequeues the queued run.
            KeyCode::Up if can_edit && k.modifiers.is_empty() => {
                let focused = self.tabs.focused();
                // History stays put while words are still on their way.
                if self.window.may_recall(focused) && self.prompt_state.takes_recall() {
                    self.window.recall(focused);
                } else if !self.prompt_state.history_prev() {
                    self.prompt_state.edit_input(k);
                }
            }
            KeyCode::Down if can_edit && k.modifiers.is_empty() => {
                if !self.prompt_state.history_next() {
                    self.prompt_state.edit_input(k);
                }
            }
            _ if can_edit => {
                self.prompt_state.edit_input(k);
            }
            _ => {}
        }
    }

    /// Pasted text goes to the open overlay, else the draft — never under a
    /// matrix cursor, a modal surface its bytes must not leak past.
    pub fn paste(&mut self, s: &str, ctx: &CommandCtx<'_>) {
        self.reconcile_input_focus();
        self.release_prompt_drag();
        self.prefix = None;
        if self.overlay.is_some() {
            self.overlay_input(&Input::Paste(s.to_owned()), ctx);
        } else if self.is_steerable() && !self.matrix_navigating() {
            self.prompt_state.paste(s);
        }
    }

    /// Whether a key now would reach a text field, so a burst of them may be
    /// a paste: never past a matrix cursor, a watch-only tab or a chord prefix.
    /// In an overlay it is one everywhere, for pasted text commands nothing.
    pub(super) fn takes_text(&self) -> bool {
        self.overlay.is_some()
            || (self.is_steerable() && !self.matrix_navigating() && self.prefix.is_none())
    }

    fn cancel_mouse(&mut self) {
        self.mouse_owner = None;
        self.gesture.clear();
    }

    /// Typing or pasting may rewrite the draft a prompt drag's anchor indexes.
    fn release_prompt_drag(&mut self) {
        if matches!(self.mouse_owner, Some(PressTarget::Prompt(_))) {
            self.mouse_owner = None;
        }
    }

    pub(super) fn suspend_input(&mut self) {
        self.cancel_mouse();
        self.prefix = None;
    }

    /// Reconcile before drawing or routing, including focus changes from jobs.
    pub(super) fn reconcile_input_focus(&mut self) {
        if self.input_focus != self.tabs.focused() {
            self.input_focus = self.tabs.focused();
            self.suspend_input();
        }
        if self.overlay.is_some()
            || (matches!(self.mouse_owner, Some(PressTarget::Prompt(_)))
                && (!self.is_steerable() || self.matrix_navigating()))
        {
            self.cancel_mouse();
        }
    }

    /// A left press chooses the owner until release, independent of geometry.
    pub fn mouse(&mut self, me: MouseEvent) {
        self.reconcile_input_focus();
        if me.kind != MouseEventKind::Moved {
            self.prefix = None;
        }
        // The wheel is a key to the board, and nothing else of the mouse reaches it.
        if let Some(Overlay::Board(board)) = &mut self.overlay {
            match me.kind {
                MouseEventKind::ScrollUp => _ = board.input(&Input::Key(KeyCode::Up)),
                MouseEventKind::ScrollDown => _ = board.input(&Input::Key(KeyCode::Down)),
                _ => {}
            }
            return;
        }
        if !self.gesture.drawn_for(self.tabs.focused()) {
            self.cancel_mouse();
            return;
        }
        if self.overlay.is_some() {
            return;
        }
        let prompt_live = self.is_steerable() && !self.matrix_navigating();
        if me.modifiers.contains(KeyModifiers::SHIFT) {
            self.cancel_mouse();
            if me.kind == MouseEventKind::Down(MouseButton::Left) {
                self.mouse_owner = Some(PressTarget::Terminal);
            }
            return;
        }
        match me.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.cancel_mouse();
                let drag = if prompt_live {
                    self.prompt_state.press(me)
                } else {
                    None
                };
                let owner = if let Some(drag) = drag {
                    PressTarget::Prompt(drag)
                } else {
                    self.gesture
                        .update_hover(me, self.tabs.focused_scrollback());
                    self.gesture.press(me);
                    PressTarget::Transcript
                };
                self.mouse_owner = Some(owner);
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let release = me.kind == MouseEventKind::Up(MouseButton::Left);
                let effect = match self.mouse_owner {
                    Some(PressTarget::Prompt(drag)) => {
                        self.prompt_state.drag(drag, me);
                        None
                    }
                    Some(PressTarget::Transcript) if release => {
                        self.gesture.release(self.tabs.focused_scrollback())
                    }
                    Some(PressTarget::Transcript) => self.gesture.drag(me, SCROLL_STEP),
                    Some(PressTarget::Terminal) | None => None,
                };
                if release {
                    self.mouse_owner = None;
                }
                if let Some(effect) = effect {
                    self.apply(effect);
                }
            }
            _ => {
                if me.kind == MouseEventKind::Down(MouseButton::Right)
                    && self.mouse_owner.is_none()
                    && self.prompt_state.contains_position(me.column, me.row)
                    && self.copy_prompt_selection()
                {
                    return;
                }
                if self.mouse_owner == Some(PressTarget::Terminal)
                    || (self.mouse_owner != Some(PressTarget::Transcript)
                        && prompt_live
                        && self.prompt_state.wheel(me))
                {
                    return;
                }
                self.gesture
                    .update_hover(me, self.tabs.focused_scrollback());
                let effect = match me.kind {
                    MouseEventKind::ScrollUp => Some(Effect::Scroll(-SCROLL_STEP)),
                    MouseEventKind::ScrollDown => Some(Effect::Scroll(SCROLL_STEP)),
                    _ => None,
                };
                if let Some(effect) = effect {
                    self.apply(effect);
                }
            }
        }
    }

    /// Put `text` on the clipboard: `whole` if all of it went, else what did,
    /// with the whole of it saved.  A failure to save is told in `from`'s tab.
    fn copy_text(&mut self, from: AgentId, text: &str, whole: Toast) -> std::io::Result<Toast> {
        Ok(match self.send_copy(text)? {
            clipboard::CopyExtent::Whole => whole,
            clipboard::CopyExtent::Tail(bytes) => {
                let file = save_long_copy(text)
                    .map_err(|why| {
                        self.push_error(from, &format!("could not save the whole copy: {why}"));
                    })
                    .ok();
                Toast::Tail(bytes, file)
            }
        })
    }

    fn send_copy(&mut self, text: &str) -> std::io::Result<clipboard::CopyExtent> {
        #[cfg(test)]
        if let Some(sink) = &mut self.copy_sink {
            return sink(text);
        }
        self.clipboard.copy(text, Some(&to_terminal))
    }

    /// A failed write consumes the chord, not the selection.  Only an editable,
    /// un-navigated prompt copies, so key and click cannot drift apart.
    fn copy_prompt_selection(&mut self) -> bool {
        if !self.is_steerable() || self.matrix_navigating() {
            return false;
        }
        let Some(text) = self.prompt_state.selection_text() else {
            return false;
        };
        self.pending_copy = None;
        let id = self.tabs.focused();
        let toast = match self.copy_text(id, &text, Toast::Copied(text.chars().count())) {
            Ok(toast) => {
                self.prompt_state.clear_selection();
                toast
            }
            Err(error) => {
                self.push_error(
                    id,
                    &format!("could not copy prompt selection; retry copying: {error}"),
                );
                Toast::CopyFailed
            }
        };
        self.gesture.note(toast);
        true
    }

    /// Run a gesture's requested mutation against the focused scrollback.
    fn apply(&mut self, effect: Effect) {
        let f = self.tabs.focused();
        match effect {
            Effect::Scroll(delta) => {
                if let Some(sb) = self.tabs.scrollback_mut(f) {
                    sb.scroll_by(delta);
                }
            }
            Effect::CycleBlock(hit) => {
                if let Some(sb) = self.tabs.scrollback_mut(f) {
                    let _ = sb.cycle_block(hit);
                }
            }
            // Finished blocks do not change, so an answer still streaming is no reason to
            // refuse them.
            Effect::Copy { text, finished } => {
                let pane = self.tabs.focused_scrollback().filter(|_| finished);
                match pane.map_or_else(|| self.copy_line(), |pane| Ok(pane.last_line())) {
                    Ok(line) => {
                        let toast = Toast::Copied(text.chars().count());
                        self.copy_certified(line, text, toast);
                    }
                    Err(why) => self.push_error(f, &why),
                }
            }
        }
    }

    /// The focused tab's latest reply as raw markdown, for `/copy`; may be empty.
    pub(in crate::tui) fn latest_reply(&self) -> String {
        self.tabs
            .focused_scrollback()
            .map_or_default(Scrollback::latest_reply_md)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(super) mod tests;
