//! Launching an exarch process with the choices from the dialog.

use crate::desktop_app::{RuntimeMode, StartOptions};
use crate::page::messages::{Choice, ChosenFolder};
use exarch::provider::ProviderStores;
use exarch::provider::models::resolve_account;
use exarch::window::{self, Opening};
use ral_core::sync::LockExt as _;
use std::ffi::OsString;

/// Begin the exarchate of a conversation, and `notify` whenever there is more to hear of it.
pub(crate) fn begin(
    options: StartOptions,
    folders: &[ChosenFolder],
    holdings: &ProviderStores,
    choice: Choice,
    notify: impl Fn() + Send + 'static,
) -> Result<Opening, String> {
    let known = holdings.store.lock_ignore_poison().available();
    if resolve_account(&choice.account, &known).is_none() {
        return Err(
            "The account of the chosen model is not set up on this computer. Under Accounts, sign \
             in or add its key; or choose another model."
                .into(),
        );
    }
    window::begin(&flags(options, folders, choice), &holdings.store, notify)
        .map_err(|why| format!("The assistant could not be started: {why}"))
}

fn flags(options: StartOptions, folders: &[ChosenFolder], choice: Choice) -> Vec<OsString> {
    let StartOptions { runtime, profile } = options;
    let Choice {
        account,
        model,
        effort,
        via,
    } = choice;
    let folder = |folder: &ChosenFolder| {
        // The slash, so that a name's own `:ro` is not taken for the flag's.
        let access = if folder.read_only { ":ro" } else { "/" };
        format!("--folder={}{access}", folder.path)
    };
    [format!("--provider={account}"), format!("--model={model}")]
        .into_iter()
        .chain(effort.map(|effort| format!("--effort={effort}")))
        .chain(via.map(|via| format!("--via={}", via.tags().join(","))))
        .chain(profile.map(|profile| format!("--base={profile}")))
        .chain((runtime == RuntimeMode::Vm).then(|| "--vm".into()))
        .chain(folders.iter().map(folder))
        .map(OsString::from)
        .collect()
}
