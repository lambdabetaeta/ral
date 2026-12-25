//! The terminal guard and render+input loop beside the host's agents.

use std::{
    io,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use crossterm::event::{Event as CtEvent, KeyEventKind};

use crate::{
    provider::Usage,
    record::{AgentId, RECORD},
    window::{News, Window},
};
use ral_core::process::escalation_pending;

use std::ops::ControlFlow;

use super::{
    App, Screen,
    app::{CommandCtx, Handoff, Job, Overlay},
    paste_burst::{Input, PasteBurst},
    prompt::{History, PromptState},
    render::{draw, emit_tab_title},
    terminal::{TerminalGuard, next_event},
};

/// Terminal and app, kept as two fields so the loop can borrow `guard.term()`
/// and `&mut app` at once.  The guard goes first: the terminal is given back
/// before the window's stream is closed.
pub(super) struct Tui {
    pub(super) guard: TerminalGuard,
    pub(super) app: App,
}

/// How a window was left that did not lose its run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Left {
    /// The run is over.
    Over,
    /// The run was told to end, and has not said that it has.
    Quit,
    Detached,
}

/// Show the run's agents in `window` until the run is over or the user leaves.
/// The terminal is taken from `screen` once there is a conversation to show.
///
/// # Errors
/// Returns `Err` if the run is lost, or the terminal input/render loop fails.
pub(crate) fn run(
    screen: impl FnOnce() -> Result<Screen, String>,
    mut window: Window,
    ctx: &CommandCtx<'_>,
    vi: bool,
    warning: Option<String>,
) -> Result<Left, String> {
    let first = loop {
        match window.wait() {
            News::Born(id) => break id,
            News::Over => return Ok(Left::Over),
            News::Lost(why) | News::Trouble(why) => return Err(why),
            _ => {}
        }
    };
    let (mut app, inbox) = open(window, ctx.bureau.is_none(), first, vi);
    if let Some(warning) = warning {
        app.push_error(first, &warning);
    }
    while !app.window.caught_up() {
        let news = app.window.wait();
        if app.hear(news).map_err(|e| e.to_string())?.is_break() {
            return Ok(Left::Over);
        }
    }
    let Screen { guard, typed } = screen()?;
    app.prompt_state.set_prompt(&typed);
    let mut tui = Tui { guard, app };
    let mut paste = PasteBurst::default();
    let ended = ui_loop(&mut tui, &mut paste, &inbox, ctx, &|| false);
    // What was typed last may still wait to be told from a paste.
    let _ = deliver(&mut tui, paste.finish(), ctx);
    drop(tui.guard);
    leave(tui.app, ended)
}

/// The app on `first`, and where the work that it sends off comes back.
pub(super) fn open(
    window: Window,
    attached: bool,
    first: AgentId,
    vi: bool,
) -> (App, Receiver<Job>) {
    let (jobs, inbox) = mpsc::channel();
    let (history, unshared) = match History::open() {
        Ok(history) => (history, None),
        Err(e) => (History::default(), Some(e)),
    };
    let mut app = App::new(window, attached, first, PromptState::new(vi, history), jobs);
    if let Some(e) = unshared {
        let unsaved = format!("{e}; this session's prompts will not be saved");
        app.push_error(first, &unsaved);
    }
    (app, inbox)
}

/// How long a window that is left waits for the run to settle what it asked.
const PARTING: Duration = Duration::from_secs(5);

/// Hear what becomes of what was asked, keep the draft, and say what is not known to be done.
fn leave(mut app: App, ended: Result<(), Exit>) -> Result<Left, String> {
    let deadline = Instant::now() + PARTING;
    let mut left = match ended {
        Ok(()) => Ok(Left::Over),
        Err(Exit::Quit) => Ok(Left::Quit),
        Err(Exit::Detach) => Ok(Left::Detached),
        Err(Exit::Io(e)) => Err(e.to_string()),
        Err(Exit::Begin(_) | Exit::Take(_)) => unreachable!("the run has begun"),
    };
    while left != Ok(Left::Over)
        && let Some(patience) = deadline.checked_duration_since(Instant::now())
    {
        // What is settled may still have words to give back.
        let settled = left != Ok(Left::Quit) && app.window.unsettled().is_empty();
        let limit = if settled { Duration::ZERO } else { patience };
        let Some(news) = app.window.within(limit) else {
            break;
        };
        // Nobody looks at a tab any more.
        if let News::Declined { why, .. } | News::Fault(_, why) | News::Trouble(why) = &news {
            ral_core::errln!("{why}");
        }
        match app.hear(news) {
            Ok(ControlFlow::Continue(())) => {}
            Ok(ControlFlow::Break(())) => left = Ok(Left::Over),
            Err(e) => {
                left = left.and_then(|_| Err(e.to_string()));
                break;
            }
        }
    }
    if let Err(e) = app.prompt_state.keep_draft() {
        ral_core::errln!("{e}");
    }
    for asked in app.window.unsettled() {
        ral_core::errln!("Not known to be done: {asked}");
    }
    left
}

/// Report the log and total spend after the join.
pub(crate) fn report(run_dir: &ral_core::own::OwnDir, spent: Usage) {
    ral_core::outln!("Run log: {run_dir}/{RECORD}");
    ral_core::outln!("Render with `exarch export <run>`.");
    ral_core::outln!("{spent}");
}

/// Why the loop returns early: `?` carries `/quit` out as it does a failure.
#[derive(Debug)]
pub(super) enum Exit {
    /// Only a window before its run leaves so.
    Begin(String),
    /// Likewise: take up the earlier one of this name.
    Take(String),
    Quit,
    Detach,
    Io(io::Error),
}

impl From<io::Error> for Exit {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Take in up to `max` news that there is now: how many, and `Break` once the
/// run is over.
fn take_news(
    tui: &mut Tui,
    paste: &mut PasteBurst,
    ctx: &CommandCtx<'_>,
    max: usize,
) -> Result<(usize, ControlFlow<()>), Exit> {
    for taken in 0..max {
        let flow = guard_owner(tui, paste, ctx, |tui, paste| {
            let Some(news) = tui.app.window.within(Duration::ZERO) else {
                return Ok(None);
            };
            // A slice can retire a subtree and a death can change the focused
            // owner; the live state alone must not split a concurrent paste.
            if matches!(news, News::Slice(_) | News::Gone(..)) {
                deliver(tui, paste.flush_pending(), ctx)?;
            }
            Ok(Some(tui.app.hear(news)?))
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

/// The merged render + input loop, on the UI thread.  Returns once `until`
/// holds, or the run is over, after one last frame with all of its news.
pub(super) fn ui_loop(
    tui: &mut Tui,
    paste: &mut PasteBurst,
    inbox: &Receiver<Job>,
    ctx: &CommandCtx<'_>,
    until: &dyn Fn() -> bool,
) -> Result<(), Exit> {
    const BATCH: usize = 64;
    let frame = Duration::from_millis(16); // ~60 FPS max
    // Seeded a frame in the past so the first iteration paints at once.  Gating
    // draws on it decouples the redraw rate from the drain rate: a token flood
    // coalesces into one frame per interval, not a rewrite per batch.
    let mut last_draw = Instant::now().checked_sub(frame).unwrap();
    // Set by anything visible that `animating` does not already cover.
    let mut dirty = true;
    // A park or unpark repaints the tab title and prompt chrome with no news
    // of its own, so the transition has to be watched for here.
    let mut prev_waiting = tui.app.focused_waiting();
    loop {
        // The signal ends a run of this process, and an attached window's nothing but the window.
        if escalation_pending() {
            return Err(Exit::Detach);
        }
        if until() {
            return Ok(());
        }
        dirty |= flush_due_input(tui, paste, Instant::now(), ctx)?;
        let prev_focus = tui.app.tabs.focused();
        // The cap keeps a flood of news from starving input.
        let (taken, flow) = take_news(tui, paste, ctx, BATCH)?;
        if flow.is_break() {
            deliver(tui, paste.finish(), ctx)?;
            return Ok(last_frame(tui)?);
        }
        let more = taken == BATCH;
        for job in inbox.try_iter() {
            guard_owner(tui, paste, ctx, |tui, paste| {
                deliver(tui, paste.flush_pending(), ctx)?;
                job(&mut tui.app, ctx);
                Ok(())
            })?;
            dirty = true;
        }
        if let (Some(Overlay::Picker(s, _)), Some(bureau)) = (&mut tui.app.overlay, ctx.bureau) {
            s.poll(bureau);
        }
        dirty |= taken > 0;
        let now_waiting = tui.app.focused_waiting();
        dirty |= now_waiting != prev_waiting;
        prev_waiting = now_waiting;
        // `tick` runs on every due frame, painted or not: it ages dying tabs
        // out on its own clock, independent of what gates the redraw.
        if last_draw.elapsed() >= frame {
            let ticked = guard_owner(tui, paste, ctx, |tui, paste| {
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
        // starve Esc/Ctrl-C; the wait stays zero until the news runs out.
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
                    guard_owner(tui, paste, ctx, |tui, paste| {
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
        // A matrix Enter, or a focused agent ending among the news, moves focus.
        if tui.app.tabs.focused() != prev_focus {
            dirty = true;
        }
    }
}

/// What decides where input lands; a burst held for one owner never reaches
/// another.
#[derive(PartialEq, Eq)]
struct InputOwner {
    focus: AgentId,
    overlay_gen: u64,
    overlay: bool,
    matrix: bool,
    steerable: bool,
}

impl InputOwner {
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
fn guard_owner<R>(
    tui: &mut Tui,
    paste: &mut PasteBurst,
    ctx: &CommandCtx<'_>,
    act: impl FnOnce(&mut Tui, &mut PasteBurst) -> Result<R, Exit>,
) -> Result<R, Exit> {
    let owner = InputOwner::of(&tui.app);
    let r = act(tui, paste)?;
    if InputOwner::of(&tui.app) != owner {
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
    guard_owner(tui, paste, ctx, |tui, paste| {
        deliver(tui, paste.flush_due(now), ctx)
    })
}

/// Apply detector output through the same paths as terminal input.
pub(super) fn deliver(
    tui: &mut Tui,
    inputs: Vec<Input>,
    ctx: &CommandCtx<'_>,
) -> Result<bool, Exit> {
    let changed = !inputs.is_empty();
    for input in inputs {
        match input {
            Input::Key(k) => match tui.app.key(k, ctx) {
                Some(Handoff::Begin(text)) => return Err(Exit::Begin(text)),
                Some(Handoff::Take(name)) => return Err(Exit::Take(name)),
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
