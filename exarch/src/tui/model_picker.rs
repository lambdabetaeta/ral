//! The model picker's orchestration (`/model`), in a session or before one.
//!
//! [`Picker`] is display and input only; this module, its one caller, reaches
//! the [`ProviderSource`] holding the credentials and the model catalog with its
//! [`ModelSource`](crate::provider::models::ModelSource). It sends the pick
//! to the run, which records the switch if accepted.
//! [`super::login`] mirrors the split.

use std::sync::Arc;

use crate::provider::identity::Account;
use crate::provider::listing::{Fetches, Listing};
use crate::provider::models::ProviderEndpoint;
use crate::provider::{Named, ProviderSource, Tuning, pricing, unrecorded};
use crate::record::AgentId;

use super::app::{App, CommandCtx, Handoff, Input, Overlay};
use super::picker::{self, Picker};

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
    pub(super) fn poll(&mut self, provider_source: &ProviderSource) {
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
            && let Some(stores) = provider_source.stores()
        {
            if let Some(list) = stores.catalog.cached_endpoints(&model) {
                self.picker
                    .set_endpoints(&model, picker::EndpointsState::Loaded(list));
            } else {
                self.picker
                    .set_endpoints(&model, picker::EndpointsState::Loading);
                let (catalog, wanted) = (Arc::clone(&stores.catalog), model.clone());
                self.endpoints.spawn(model, move || {
                    catalog.endpoints(&account, &wanted, &unrecorded())
                });
            }
        }
    }
}

/// A picker over `accounts` opened on `tuning`, seeded from whatever is already
/// listed, with the listing that fetches the rest. `None` when
/// the provider source is scripted and has no catalog.
fn open(
    provider_source: &ProviderSource,
    accounts: Vec<Account>,
    tuning: &Tuning,
) -> Option<PickerSession> {
    let listing = Listing::open(&accounts, &provider_source.stores()?.catalog);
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

pub(super) fn pick_model(app: &mut App, provider_source: &ProviderSource, ctx: &CommandCtx<'_>) {
    // Open on the focused agent's live tuning; without one, on the launch's or the defaults.
    let tab = app.tabs.focused();
    let live = (app.window.log().selected(tab)).filter(|_| app.window.lives(tab));
    let tuning = live
        .map(|selected| &selected.tuning)
        .or_else(|| ctx.launcher.map(|launcher| &launcher.tuning));
    let tuning = tuning.cloned().unwrap_or_default();
    let accounts = provider_source.available();
    if accounts.is_empty() {
        let none =
            "no account has a model to pick: /login signs in to a plan, /providers takes a key";
        return app.push_error(tab, none);
    }
    let Some(session) = open(provider_source, accounts, &tuning) else {
        return;
    };
    app.open(Overlay::Picker(session, tab));
}

/// Cancel closes the picker. A pick switches models or starts an exarchate.
pub(super) fn input(
    s: &mut PickerSession,
    tab: AgentId,
    input: &Input,
    app: &mut App,
    handoff: &mut Option<Handoff>,
) -> bool {
    match input {
        Input::Cancel => false,
        Input::Key(code) => match s.picker.key(*code) {
            Some(pick) => {
                if app.window.started() {
                    app.window.model(tab, Named::of(&pick));
                } else {
                    *handoff = Some(Handoff::Start(Box::new(pick)));
                }
                false
            }
            None => true,
        },
        Input::Save | Input::Paste(_) => true,
    }
}
