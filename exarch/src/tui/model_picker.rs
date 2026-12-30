//! The model picker's orchestration (`/model`), in a session or before one.
//!
//! [`Picker`] is display and input only; this module, its one caller, asks what it is to show, and
//! sends the pick to the run, which records the switch if accepted.
//! [`super::login`] mirrors the split.

use super::app::{App, CommandCtx, Handoff, Input, Overlay};
use super::commands::ask;
use super::picker::Picker;
use crate::provider::pricing;
use crate::record::{AgentCommand, AgentId};

pub(super) fn pick_model(app: &mut App, ctx: &CommandCtx<'_>) {
    // Open on the focused agent's live tuning; without one, on the launch's or the defaults.
    let tab = app.tabs.focused();
    let live = (app.window.log().selected(tab)).filter(|_| app.window.lives(tab));
    let tuning = live
        .map(|selected| &selected.tuning)
        .or_else(|| ctx.launcher.map(|launcher| &launcher.tuning));
    let picker = Picker::new(
        &tuning.cloned().unwrap_or_default(),
        pricing::caps_or_default,
    );
    app.open(Overlay::Picker(picker, tab));
}

/// Ask what an open picker lacks.
pub(super) fn ask_for_picker(app: &mut App, ctx: &CommandCtx<'_>) {
    if let Some(Overlay::Picker(picker, _)) = &mut app.overlay
        && let Some(question) = picker.question()
    {
        ask(app, ctx, app.overlay_gen, question);
    }
}

/// Cancel closes the picker. A pick switches models or starts an exarchate.
pub(super) fn input(
    picker: &mut Picker,
    tab: AgentId,
    input: &Input,
    app: &mut App,
    handoff: &mut Option<Handoff>,
) -> bool {
    match input {
        Input::Cancel => false,
        Input::Key(code) => match picker.key(*code) {
            Some(pick) => {
                if app.window.started() {
                    app.window.command(tab, AgentCommand::Model(pick));
                } else {
                    *handoff = Some(Handoff::Start(Box::new(pick)));
                }
                false
            }
            None => true,
        },
        Input::Paste(text) => {
            picker.type_in(text.trim());
            true
        }
        Input::Save => true,
    }
}
