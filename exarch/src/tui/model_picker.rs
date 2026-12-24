//! The model picker's orchestration, over a live session (`/model`) or alone
//! on the screen before one exists (a launch with no model to restore).
//!
//! [`Picker`] is display and input only; this module, its one caller, reaches
//! the [`Bureau`] holding the credentials, the model catalog, and the network
//! seam, and sends a [`Pick`] to the run, which saves a switch that lands.
//! [`super::login`] mirrors the split.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{Event as CtEvent, KeyEventKind};

use crate::provider::identity::Account;
use crate::provider::listing::{Fetches, Listing};
use crate::provider::models::ProviderEndpoint;
use crate::provider::{Bureau, Pick, Tuning, pricing, unrecorded};
use crate::record::AgentId;

use super::app::{App, CommandCtx, Input, Overlay, input_of};
use super::picker::{self, Picker};
use super::terminal::{TerminalGuard, next_event};

/// An open picker with the listing that fills it and the endpoint fetches in
/// flight.
pub(super) struct PickerSession {
    pub(super) picker: Picker,
    listing: Listing,
    // Spawned from inside `poll`, unlike `listing`, whose fetches are all away
    // before it.
    endpoints: Fetches<String, Vec<ProviderEndpoint>>,
}

impl PickerSession {
    /// Fold landed fetches into the picker and start the one it needs next.
    pub(super) fn poll(&mut self, bureau: &Bureau) {
        // The picker's copy is for render; `listing` stays authoritative.
        for id in self.listing.pump() {
            if let Some(state) = self.listing.state(&id) {
                self.picker.set_models(&id, state.clone());
            }
        }
        for (model, result) in self.endpoints.landed() {
            let state = match result {
                Ok(list) => picker::EndpointsState::Loaded(list),
                Err(reason) => picker::EndpointsState::Failed(reason),
            };
            self.picker.set_endpoints(&model, state);
        }
        // Seeding the state is also the dedup: the next poll no longer reports
        // this model as needing a fetch.
        if let Some((account, model)) = self.picker.model_needing_endpoints()
            && let Some(holdings) = bureau.holdings()
        {
            if let Some(list) = holdings.catalog.cached_endpoints(&model) {
                self.picker
                    .set_endpoints(&model, picker::EndpointsState::Loaded(list));
            } else {
                self.picker
                    .set_endpoints(&model, picker::EndpointsState::Loading);
                let (catalog, wanted) = (Arc::clone(&holdings.catalog), model.clone());
                self.endpoints.spawn(model, move || {
                    catalog.endpoints(&account, &wanted, &unrecorded())
                });
            }
        }
    }
}

/// A picker over `accounts` opened on `tuning`, seeded from whatever is already
/// listed, with the listing that fetches the rest. `None` when
/// the bureau is scripted and has no catalog to list from.
fn open(bureau: &Bureau, accounts: Vec<Account>, tuning: &Tuning) -> Option<PickerSession> {
    let listing = Listing::open(&accounts, &bureau.holdings()?.catalog);
    let mut picker = Picker::new(accounts, tuning, pricing::caps_or_default);
    for (id, state) in listing.states() {
        picker.set_models(id, state.clone());
    }
    Some(PickerSession {
        picker,
        listing,
        endpoints: Fetches::new(),
    })
}

pub(super) fn pick_model(app: &mut App, ctx: &CommandCtx<'_>) {
    // Open on the focused agent's live tuning; a settled one falls back to the
    // defaults.
    let tab = app.tabs.focused();
    let tuning = (app.window.seen().selected(tab))
        .filter(|_| app.window.lives(tab))
        .map_or_default(|selected| selected.tuning.clone());
    let Some(session) = open(ctx.bureau, ctx.bureau.available(), &tuning) else {
        return;
    };
    app.open(Overlay::Picker(session, tab));
}

/// Cancel closes the picker; a pick switches the focused agent's model and closes it.
pub(super) fn input(
    s: &mut PickerSession,
    tab: AgentId,
    input: &Input,
    app: &mut App,
    _ctx: &CommandCtx<'_>,
) -> bool {
    match input {
        Input::Cancel => false,
        Input::Key(code) => match s.picker.key(*code) {
            Some(pick) => {
                app.window.model(tab, &pick);
                false
            }
            None => true,
        },
        Input::Save | Input::Paste(_) => true,
    }
}

/// Choose a model before any session exists: the picker alone on `screen`,
/// over `accounts`, opened on `tuning`, and saying `why` when that is news.
///
/// # Errors
/// If the bureau is scripted and so lists nothing, if the user backs out, or if
/// the terminal fails.
pub fn choose(
    screen: &mut TerminalGuard,
    bureau: &Bureau,
    accounts: Vec<Account>,
    tuning: &Tuning,
    why: Option<String>,
) -> Result<Pick, String> {
    let mut session =
        open(bureau, accounts, tuning).ok_or("a scripted session has no models to choose from")?;
    session.picker = session.picker.noting(why);
    let tty = |e: io::Error| e.to_string();
    loop {
        session.poll(bureau);
        screen
            .term()
            .draw(|f| session.picker.render(f, f.area()))
            .map_err(tty)?;
        let event = next_event(Duration::from_millis(100)).map_err(tty)?;
        if ral_core::process::escalation_pending() {
            return Err("a shutdown signal stopped the launch".into());
        }
        let Some(CtEvent::Key(k)) = event else {
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        match input_of(&k) {
            Input::Cancel => return Err("no model chosen".into()),
            Input::Key(code) => {
                if let Some(pick) = session.picker.key(code) {
                    return Ok(pick);
                }
            }
            Input::Save | Input::Paste(_) => {}
        }
    }
}
