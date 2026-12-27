//! The model picker's orchestration (`/model`), in a session or before one.
//!
//! [`Picker`] is display and input only; this module, its one caller, reaches
//! the [`ProviderSource`] holding the credentials and the model catalog with its
//! [`ModelSource`](crate::provider::models::ModelSource). It sends the pick
//! to the run, which records the switch if accepted.
//! [`super::login`] mirrors the split.

use std::sync::Arc;

use crate::provider::identity::{Account, AccountId};
use crate::provider::listing::{Fetches, lists};
use crate::provider::models::{Listed, ProviderEndpoint, names};
use crate::provider::{Named, ProviderSource, Tuning, pricing, unrecorded};
use crate::record::AgentId;

use super::app::{App, CommandCtx, Handoff, Input, Overlay};
use super::picker::{self, Picker};

/// An open picker with the fetches that fill it.
pub(super) struct PickerSession {
    pub(super) picker: Picker,
    lists: Fetches<AccountId, Vec<Listed>>,
    endpoints: Fetches<String, Vec<ProviderEndpoint>>,
}

impl PickerSession {
    /// Fold landed fetches into the picker and start the one it needs next.
    pub(super) fn poll(&mut self, provider_source: &ProviderSource) {
        for (id, fetched) in self.lists.landed() {
            let models = fetched.map(|listed| names(&listed));
            self.picker.set_models(&id, models.into());
        }
        for (model, fetched) in self.endpoints.landed() {
            self.picker.set_endpoints(&model, fetched.into());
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

/// A picker over `accounts` opened on `tuning`, each account asked anew. `None`
/// when the provider source is scripted and has no catalog.
fn open(
    provider_source: &ProviderSource,
    accounts: Vec<Account>,
    tuning: &Tuning,
) -> Option<PickerSession> {
    let lists = lists(&accounts, &provider_source.stores()?.catalog);
    Some(PickerSession {
        picker: Picker::new(accounts, tuning, pricing::caps_or_default),
        lists,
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
