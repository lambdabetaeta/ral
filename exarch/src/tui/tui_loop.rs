//! The terminal guard and render+input loop beside the host's agents.

use std::{
    io,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use crossterm::event::{Event as CtEvent, KeyEventKind};

use crate::{
    launcher::NextWindow,
    provider::PickByName,
    record::{AgentId, Picture, UserMessage},
    window::{Window, WindowEvent, WindowLog},
};
use ral_core::process::SessionScope;

use std::ops::ControlFlow;

use super::{
    App,
    app::{CommandCtx, Handoff, Job},
    model_picker::ask_for_picker,
    paste_burst::{Input, PasteBurst},
    prompt::{History, PromptState},
    render::{draw, emit_tab_title},
    runs,
    terminal::{TerminalGuard, next_event},
};

/// Terminal and app, kept as two fields so the loop can borrow `guard.term()`
/// and `&mut app` at once.  The guard goes first: the terminal is given back
/// before the window's stream is closed.
struct Tui {
    guard: TerminalGuard,
    app: App,
}

/// How a window was left that did not lose its run.
pub(crate) enum WindowExit {
    /// The run is over.
    Ended,
    /// The run was told to end, and has not said that it has.
    Quit,
    Detached,
    /// For a window on this.
    For(NextWindow),
    /// Start with the chosen model and keep the unsent prompt.
    Picked(Box<PickByName>, UserMessage),
}

/// Show the run's agents in `window` until the run is over or the user leaves.
/// The terminal is taken from `screen` once there is a conversation to show;
/// `begin` then speaks to the first agent, and gives what is still unsent.
///
/// # Errors
/// Returns `Err` if the run is lost, or the terminal input/render loop fails.
pub(crate) fn run(
    screen: impl FnOnce() -> Result<TerminalGuard, String>,
    mut window: Window,
    ctx: &CommandCtx<'_>,
    vi: bool,
    begin: impl FnOnce(&mut Window, AgentId) -> Vec<UserMessage>,
) -> Result<(WindowExit, WindowLog), String> {
    let mut first = AgentId::new(0);
    while window.started() {
        match window.wait() {
            WindowEvent::Born(id) => {
                first = id;
                break;
            }
            WindowEvent::Ended => return Ok((WindowExit::Ended, window.into_log())),
            WindowEvent::Lost(why) | WindowEvent::Trouble(why) => return Err(why),
            _ => {}
        }
    }
    let (mut app, inbox) = open(window, first, vi);
    if let Some(why) = &app.window.run_info().alone {
        let alone = format!("no other window can come to this exarchate: {why}");
        app.push_error(first, &alone);
    }
    while !app.window.caught_up() {
        let event = app.window.wait();
        if app.hear(event).map_err(|e| e.to_string())?.is_break() {
            return Ok((WindowExit::Ended, app.window.into_log()));
        }
    }
    let guard = screen()?;
    let unsent = begin(&mut app.window, first);
    app.prompt_state.restore_stopped_prompts(unsent);
    let mut tui = Tui { guard, app };
    let mut paste = PasteBurst::default();
    let ended = ui_loop(&mut tui, &mut paste, &inbox, ctx);
    // Flush any pending paste before leaving.
    let _ = deliver(&mut tui, paste.finish(), ctx);
    drop(tui.guard);
    leave(tui.app, ended)
}

/// The app on `first`, and where the work that it sends off comes back.
fn open(window: Window, first: AgentId, vi: bool) -> (App, Receiver<Job>) {
    let (jobs, inbox) = mpsc::channel();
    let (history, unshared) = match History::open() {
        Ok(history) => (history, None),
        Err(e) => (History::default(), Some(e)),
    };
    let mut app = App::new(window, first, PromptState::new(vi, history), jobs);
    if let Some(e) = unshared {
        let unsaved = format!("{e}; this session's prompts will not be saved");
        app.push_error(first, &unsaved);
    }
    (app, inbox)
}

/// How long a window that is left waits for the run to settle what it asked.
const PARTING: Duration = Duration::from_secs(5);

/// Hear what becomes of what was asked, keep the draft, and say what is not known to be done.
fn leave(mut app: App, ended: Result<(), Exit>) -> Result<(WindowExit, WindowLog), String> {
    let deadline = Instant::now() + PARTING;
    let cut_off = app.window.lost_link().is_some();
    let waited = std::mem::take(&mut app.waiting);
    app.prompt_state.restore_stopped_prompts(waited);
    let mut left = match ended {
        Ok(()) => Ok(WindowExit::Ended),
        Err(Exit::Quit) => Ok(WindowExit::Quit),
        Err(Exit::Detach) => Ok(WindowExit::Detached),
        Err(Exit::Io(e)) => Err(e.to_string()),
        Err(Exit::For(next)) => Ok(WindowExit::For(next)),
        Err(Exit::Start(pick)) => Ok(WindowExit::Picked(
            pick,
            UserMessage {
                text: app.prompt_state.prompt_text(),
                pictures: std::mem::take(&mut app.prompt_state.pictures),
            },
        )),
    };
    // Also past the deadline, for as long as there is something heard already.
    while !matches!(left, Ok(WindowExit::Ended)) {
        // Settled actions can still return text.
        let settled =
            cut_off || !matches!(left, Ok(WindowExit::Quit)) && app.window.unsettled().is_empty();
        let limit = if settled {
            Duration::ZERO
        } else {
            deadline.saturating_duration_since(Instant::now())
        };
        let Some(event) = app.window.within(limit) else {
            break;
        };
        // Nobody looks at a tab any more.
        if let WindowEvent::Declined { why, .. }
        | WindowEvent::Fault(_, why)
        | WindowEvent::Trouble(why) = &event
        {
            ral_core::errln!("{why}");
        }
        match app.hear(event) {
            Ok(ControlFlow::Continue(())) => {}
            // The next is shown whatever becomes of this one.
            Ok(ControlFlow::Break(())) | Err(_) if matches!(left, Ok(WindowExit::For(_))) => break,
            Ok(ControlFlow::Break(())) => left = Ok(WindowExit::Ended),
            Err(e) => {
                left = left.and_then(|_| Err(e.to_string()));
                break;
            }
        }
    }
    if let Err(e) = app.prompt_state.keep_draft() {
        ral_core::errln!("{e}");
    }
    not_kept(&app.prompt_state.pictures);
    if app.prompt_state.preparing {
        ral_core::errln!("Not kept: the picture that was being prepared.");
    }
    for asked in app.window.unsettled() {
        ral_core::errln!("Not known to be done: {asked}");
    }
    left.map(|left| (left, app.window.into_log()))
}

/// Name the unsent pictures, which no history keeps.
pub(crate) fn not_kept(pictures: &[Picture]) {
    for picture in pictures {
        ral_core::errln!("Not kept: a picture [{}].", picture.shape());
    }
}

/// Why the loop returns early: `?` carries `/quit` out as it does a failure.
enum Exit {
    Start(Box<PickByName>),
    For(NextWindow),
    Quit,
    Detach,
    Io(io::Error),
}

impl From<io::Error> for Exit {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Take up to `max` window events and return their count and whether the run ended.
fn take_window_events(
    tui: &mut Tui,
    paste: &mut PasteBurst,
    ctx: &CommandCtx<'_>,
    max: usize,
) -> Result<(usize, ControlFlow<()>), Exit> {
    for taken in 0..max {
        let flow = guard_target(tui, paste, ctx, |tui, paste| {
            let Some(event) = tui.app.window.within(Duration::ZERO) else {
                return Ok(None);
            };
            // A slice can retire a subtree and a death can change the focused
            // owner; the live state alone must not split a concurrent paste.
            if matches!(event, WindowEvent::Slice(_) | WindowEvent::Gone(..)) {
                deliver(tui, paste.flush_pending(), ctx)?;
            }
            Ok(Some(tui.app.hear(event)?))
        })?;
        match flow {
            None => return Ok((taken, ControlFlow::Continue(()))),
            Some(ControlFlow::Break(())) => return Ok((taken + 1, ControlFlow::Break(()))),
            Some(ControlFlow::Continue(())) => {}
        }
    }
    Ok((max, ControlFlow::Continue(())))
}

/// One last frame, with everything heard in it.
fn last_frame(tui: &mut Tui) -> io::Result<()> {
    draw(&mut tui.app, tui.guard.term())?;
    emit_tab_title(&mut tui.app);
    Ok(())
}

/// The merged render + input loop, on the UI thread.  Returns once the run is
/// over, after one last frame with all its events.
fn ui_loop(
    tui: &mut Tui,
    paste: &mut PasteBurst,
    inbox: &Receiver<Job>,
    ctx: &CommandCtx<'_>,
) -> Result<(), Exit> {
    const BATCH: usize = 64;
    let frame = Duration::from_millis(16); // ~60 FPS max
    // Seeded a frame in the past so the first iteration paints at once.  Gating
    // draws on it decouples the redraw rate from the drain rate: a token flood
    // coalesces into one frame per interval, not a rewrite per batch.
    let mut last_draw = Instant::now().checked_sub(frame).unwrap();
    // Set by anything visible that `animating` does not already cover.
    let mut dirty = true;
    // A park or unpark repaints the tab title and prompt chrome with no window event
    // of its own, so the transition has to be watched for here.
    let mut prev_waiting = tui.app.focused_waiting();
    let process = SessionScope::of_process();
    loop {
        // A signal ends nothing but the window.
        if process.is_cancelled() {
            return Err(Exit::Detach);
        }
        dirty |= flush_due_input(tui, paste, Instant::now(), ctx)?;
        let prev_focus = tui.app.tabs.focused();
        // The cap keeps a flood of events from starving input.
        let (taken, flow) = take_window_events(tui, paste, ctx, BATCH)?;
        if flow.is_break() {
            deliver(tui, paste.finish(), ctx)?;
            return Ok(last_frame(tui)?);
        }
        let more = taken == BATCH;
        for job in inbox.try_iter() {
            guard_target(tui, paste, ctx, |tui, paste| {
                deliver(tui, paste.flush_pending(), ctx)?;
                job(&mut tui.app, ctx);
                Ok(())
            })?;
            dirty = true;
        }
        ask_for_picker(&mut tui.app, ctx);
        dirty |= taken > 0;
        let now_waiting = tui.app.focused_waiting();
        dirty |= now_waiting != prev_waiting;
        prev_waiting = now_waiting;
        // `tick` runs on every due frame, painted or not: it ages dying tabs
        // out on its own clock, independent of what gates the redraw.
        if last_draw.elapsed() >= frame {
            let ticked = guard_target(tui, paste, ctx, |tui, paste| {
                // Only a lingering (non-editable) focused tab can expire in tick.
                if !tui.app.is_steerable() {
                    dirty |= deliver(tui, paste.flush_pending(), ctx)?;
                }
                Ok(tui.app.tabs.tick())
            })?;
            let animating = tui.app.animating(frame);
            if dirty || ticked || animating {
                draw(&mut tui.app, tui.guard.term())?;
                emit_tab_title(&mut tui.app);
                dirty = false;
            }
            // A skipped frame still advances the clock, or the poll timeout
            // below floors at zero and the loop spins.
            last_draw = Instant::now();
        }
        // Polled every iteration, even mid-backlog, so a token flood can never
        // starve Esc/Ctrl-C; the wait stays zero until the event queue empties.
        let timeout = if more {
            Duration::ZERO
        } else {
            frame.saturating_sub(last_draw.elapsed())
        };
        let timeout = paste.deadline().map_or(timeout, |at| {
            timeout.min(at.saturating_duration_since(Instant::now()))
        });
        if let Some(event) = next_event(timeout)? {
            match event {
                // The one kind filter: only presses carry input, and Windows
                // also reports releases.
                CtEvent::Key(k) if k.kind == KeyEventKind::Press => {
                    dirty = true;
                    let now = Instant::now();
                    // Deliver expired keys before retaining anything for the next owner.
                    flush_due_input(tui, paste, now, ctx)?;
                    // A delivered key or paste may itself dismiss an overlay.
                    guard_target(tui, paste, ctx, |tui, paste| {
                        let inputs = if tui.app.takes_text() {
                            paste.key(k, now)
                        } else {
                            let mut inputs = paste.finish();
                            inputs.push(Input::Key(k));
                            inputs
                        };
                        deliver(tui, inputs, ctx)
                    })?;
                }
                CtEvent::Paste(s) => {
                    dirty = true;
                    deliver(tui, paste.finish(), ctx)?;
                    deliver(tui, vec![Input::Paste(s)], ctx)?;
                }
                CtEvent::Mouse(m) => {
                    dirty = true;
                    deliver(tui, paste.finish(), ctx)?;
                    tui.app.mouse(m);
                }
                CtEvent::Resize(_, _) | CtEvent::FocusLost => {
                    if matches!(event, CtEvent::Resize(..)) {
                        tui.app.tabs.lay_anew();
                    }
                    deliver(tui, paste.finish(), ctx)?;
                    tui.app.suspend_input();
                    dirty = true;
                }
                CtEvent::Key(_) | CtEvent::FocusGained => {}
            }
        }
        if let Some(notice) = tui.app.prompt_state.take_notice() {
            let focused = tui.app.tabs.focused();
            tui.app.push_error(focused, &notice);
            dirty = true;
        }
        // Enter in the matrix or the end of the focused agent moves focus.
        if tui.app.tabs.focused() != prev_focus {
            dirty = true;
        }
    }
}

/// Where input goes. A burst held for one owner never reaches another.
#[derive(PartialEq, Eq)]
struct InputTarget {
    focus: AgentId,
    overlay_gen: u64,
    overlay: bool,
    matrix: bool,
    steerable: bool,
}

impl InputTarget {
    fn of(app: &App) -> Self {
        Self {
            focus: app.tabs.focused(),
            overlay_gen: app.overlay_gen,
            overlay: app.overlay.is_some(),
            matrix: app.matrix_navigating(),
            steerable: app.is_steerable(),
        }
    }
}

/// Run `act`, then deliver whatever the burst holds if `act` moved input to
/// another owner, ending its classification there.
fn guard_target<R>(
    tui: &mut Tui,
    paste: &mut PasteBurst,
    ctx: &CommandCtx<'_>,
    act: impl FnOnce(&mut Tui, &mut PasteBurst) -> Result<R, Exit>,
) -> Result<R, Exit> {
    let owner = InputTarget::of(&tui.app);
    let r = act(tui, paste)?;
    if InputTarget::of(&tui.app) != owner {
        deliver(tui, paste.finish(), ctx)?;
    }
    Ok(r)
}

fn flush_due_input(
    tui: &mut Tui,
    paste: &mut PasteBurst,
    now: Instant,
    ctx: &CommandCtx<'_>,
) -> Result<bool, Exit> {
    guard_target(tui, paste, ctx, |tui, paste| {
        deliver(tui, paste.flush_due(now), ctx)
    })
}

/// Apply detector output through the same paths as terminal input.
fn deliver(tui: &mut Tui, inputs: Vec<Input>, ctx: &CommandCtx<'_>) -> Result<bool, Exit> {
    let changed = !inputs.is_empty();
    for input in inputs {
        match input {
            Input::Key(k) => match tui.app.key(k, ctx) {
                Some(Handoff::Start(pick)) => return Err(Exit::Start(pick)),
                Some(Handoff::Take(name)) => {
                    match ctx.launcher.expect("it listed that one").take(&name) {
                        Ok(next) => return Err(Exit::For(next)),
                        Err(why) => runs::say(&mut tui.app, &why),
                    }
                }
                Some(Handoff::Dissolve(name)) => runs::dissolve(&mut tui.app, name),
                Some(Handoff::Compose) => compose_in_editor(tui)?,
                Some(Handoff::Quit) => return Err(Exit::Quit),
                Some(Handoff::Detach) => return Err(Exit::Detach),
                None => {}
            },
            Input::Paste(s) => tui.app.paste(&s, ctx),
        }
    }
    Ok(changed)
}

/// Drive the external-editor hatch from the UI loop, which owns the terminal the
/// editor must borrow.  Repaints over whatever the editor left on the screen.
fn compose_in_editor(tui: &mut Tui) -> io::Result<()> {
    tui.app.suspend_input();
    let draft = tui.app.prompt_state.prompt_text();
    match tui.guard.edit_text_in_editor(&draft)? {
        Ok(edited) => tui.app.prompt_state.adopt_draft(&edited),
        Err(message) => {
            let focused = tui.app.tabs.focused();
            tui.app.push_error(focused, &message);
        }
    }
    tui.guard.term().clear()?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
