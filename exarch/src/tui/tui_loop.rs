//! The terminal guard and render+input loop beside the host's agents.

use std::{
    io,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use crossterm::event::{Event as CtEvent, KeyEventKind};

use crate::{
    SessionInfo,
    provider::{Bureau, Usage},
    record::{AgentId, RECORD},
    window::{Dial, News, Window},
};

use std::ops::ControlFlow;

use super::{
    App,
    app::{CommandCtx, Handoff, Job, Overlay},
    paste_burst::{Input, PasteBurst},
    prompt::{History, PromptState},
    render::{draw, emit_tab_title},
    terminal::{TerminalGuard, next_event},
};

/// Terminal and app, kept as two fields so the loop can borrow `guard.term()`
/// and `&mut app` at once.  The guard goes first: the terminal is given back
/// before the window's stream is closed.
struct Tui {
    guard: TerminalGuard,
    app: App,
}

/// Show the run's agents until the run is over or the user quits.
///
/// # Errors
/// Returns `Err` if the run cannot be reached or is lost, or the terminal
/// input/render loop fails.
pub(crate) fn run(
    screen: TerminalGuard,
    dial: &Dial<'_>,
    info: &SessionInfo<'_>,
    bureau: &Bureau,
    vi: bool,
) -> Result<(), String> {
    let mut window = Window::open(dial).map_err(|e| format!("the window cannot open: {e}"))?;
    let first = loop {
        match window.wait() {
            News::Born(id) => break id,
            News::Over => return Ok(()),
            News::Lost(why) | News::Trouble(why) => return Err(why),
            _ => {}
        }
    };
    let (jobs, inbox) = mpsc::channel::<Job>();
    let (history, unshared) = match History::open() {
        Ok(history) => (history, None),
        Err(e) => (History::default(), Some(e)),
    };
    let mut tui = Tui {
        guard: screen,
        app: App::new(window, first, PromptState::new(vi, history), jobs),
    };
    if let Some(e) = unshared {
        tui.app.push_error(
            first,
            &format!("{e}; this session's prompts will not be saved"),
        );
    }

    let ctx = CommandCtx { bureau, info, dial };
    match ui_loop(&mut tui, &inbox, &ctx) {
        Ok(()) | Err(Exit::Quit) => {}
        Err(Exit::Io(e)) => return Err(e.to_string()),
    }
    Ok(())
}

/// Report the log and total spend after the join.
pub(crate) fn report(run_dir: &ral_core::own::OwnDir, spent: Usage) {
    ral_core::outln!("Run log: {run_dir}/{RECORD}");
    ral_core::outln!("Render with `exarch export <run>`.");
    ral_core::outln!("{spent}");
}

/// Why the loop returns early: `?` carries `/quit` out as it does a failure.
#[derive(Debug)]
enum Exit {
    Quit,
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
            if matches!(news, News::Slice(_) | News::Gone(_)) {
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

/// The merged render + input loop, on the UI thread.  Returns once the run is
/// over, after one last frame with all of its news.
fn ui_loop(tui: &mut Tui, inbox: &Receiver<Job>, ctx: &CommandCtx<'_>) -> Result<(), Exit> {
    const BATCH: usize = 64;
    let frame = Duration::from_millis(16); // ~60 FPS max
    // The first frame has the whole conversation.
    while !tui.app.window.caught_up() {
        let news = tui.app.window.wait();
        if tui.app.hear(news)?.is_break() {
            return Ok(last_frame(tui)?);
        }
    }
    // Seeded a frame in the past so the first iteration paints at once.  Gating
    // draws on it decouples the redraw rate from the drain rate: a token flood
    // coalesces into one frame per interval, not a rewrite per batch.
    let mut last_draw = Instant::now().checked_sub(frame).unwrap();
    // Set by anything visible that `animating` does not already cover.
    let mut dirty = true;
    // A park or unpark repaints the tab title and prompt chrome with no news
    // of its own, so the transition has to be watched for here.
    let mut prev_waiting = tui.app.focused_waiting();
    let mut paste = PasteBurst::default();
    loop {
        dirty |= flush_due_input(tui, &mut paste, Instant::now(), ctx)?;
        let prev_focus = tui.app.tabs.focused();
        // The cap keeps a flood of news from starving input.
        let (taken, flow) = take_news(tui, &mut paste, ctx, BATCH)?;
        if flow.is_break() {
            deliver(tui, paste.finish(), ctx)?;
            return Ok(last_frame(tui)?);
        }
        let more = taken == BATCH;
        for job in inbox.try_iter() {
            guard_owner(tui, &mut paste, ctx, |tui, paste| {
                deliver(tui, paste.flush_pending(), ctx)?;
                job(&mut tui.app, ctx);
                Ok(())
            })?;
            dirty = true;
        }
        if let Some(Overlay::Picker(s, _)) = &mut tui.app.overlay {
            s.poll(ctx.bureau);
        }
        dirty |= taken > 0;
        let now_waiting = tui.app.focused_waiting();
        dirty |= now_waiting != prev_waiting;
        prev_waiting = now_waiting;
        // `tick` runs on every due frame, painted or not: it ages dying tabs
        // out on its own clock, independent of what gates the redraw.
        if last_draw.elapsed() >= frame {
            let ticked = guard_owner(tui, &mut paste, ctx, |tui, paste| {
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
                    flush_due_input(tui, &mut paste, now, ctx)?;
                    // A delivered key or paste may itself dismiss an overlay.
                    guard_owner(tui, &mut paste, ctx, |tui, paste| {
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
fn deliver(tui: &mut Tui, inputs: Vec<Input>, ctx: &CommandCtx<'_>) -> Result<bool, Exit> {
    let changed = !inputs.is_empty();
    for input in inputs {
        match input {
            Input::Key(k) => match tui.app.key(k, ctx) {
                Some(Handoff::Compose) => compose_in_editor(tui)?,
                Some(Handoff::Quit) => return Err(Exit::Quit),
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
