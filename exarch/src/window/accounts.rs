//! What a window asks of an exarchate's accounts, and the answers, which hold no credential. Before
//! there is an exarchate, the window has the same answers from the stores of its own machine.

use crate::board::{Page, Posts};
use crate::provider::allowance::Allowance;
use crate::provider::credential::CredentialStore;
use crate::provider::identity::{Account, label};
use crate::provider::listing::{ModelsState, fetch_lists};
use crate::provider::models::{ModelSource as _, ProviderEndpoint, names};
use crate::provider::{ProviderStores, accounts, unrecorded};
use crate::record::posting::Posting;
use ral_core::sync::LockExt as _;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Question {
    Models,
    /// Who serves `model` to the `account` of a service that routes.
    Upstreams {
        account: String,
        model: String,
    },
    Limits,
    /// Posts of the board, read by the person, who sees all.
    Board {
        of: Posts,
        page: Page,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    /// Every account, as it stands: said at once, and again as each service has answered.
    Models(Vec<AccountModels>),
    Upstreams {
        model: String,
        found: Result<Vec<ProviderEndpoint>, String>,
    },
    /// What each account, by its label, says is left of its ration.
    Limits(Vec<(String, Result<Vec<Allowance>, String>)>),
    Board(Result<Vec<Posting>, String>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountModels {
    pub id: String,
    pub label: String,
    /// Whether an upstream may be chosen for its models.
    pub routes: bool,
    pub models: ModelsState,
}

/// Answer `question` from `stores`, `tell`ing each part as it comes; it waits for the services, and
/// first for `reread` where it matters which accounts there are.
pub(crate) fn answer(
    stores: &ProviderStores,
    question: Question,
    reread: impl FnOnce(&Mutex<CredentialStore>),
    tell: impl Fn(Answer),
) {
    match question {
        Question::Models => {
            reread(&stores.store);
            list_models(stores, tell);
        }
        Question::Upstreams { account, model } => {
            // The store is not held while the service is asked.
            let account = accounts::find(&stores.store.lock_ignore_poison(), &account);
            let found = account.and_then(|account| {
                (stores.catalog.source).endpoints(&account, &model, &unrecorded())
            });
            tell(Answer::Upstreams { model, found });
        }
        Question::Limits => {
            reread(&stores.store);
            tell(Answer::Limits(stores.survey_allowances()));
        }
        // Asked of an exarchate alone.
        Question::Board { .. } => {}
    }
}

impl AccountModels {
    /// All the `accounts`, with the lists that are kept.
    pub fn known(accounts: &[Account]) -> Vec<Self> {
        let known = |account: &Account| Self {
            id: account.id.as_str().to_owned(),
            label: label(account, accounts),
            routes: account.service.routes,
            models: (account.listing()).map_or(ModelsState::Loading, |kept| {
                ModelsState::Loaded(names(&kept))
            }),
        };
        accounts.iter().map(known).collect()
    }
}

fn list_models(stores: &ProviderStores, tell: impl Fn(Answer)) {
    let accounts = stores.store.lock_ignore_poison().available();
    let mut listed = AccountModels::known(&accounts);
    tell(Answer::Models(listed.clone()));
    for (id, fetched) in fetch_lists(&accounts, &stores.catalog) {
        let account = listed.iter_mut().find(|account| account.id == id.as_str());
        let models = &mut account.expect("it was asked").models;
        // No failure takes a kept list back.
        if fetched.is_ok() || !matches!(models, ModelsState::Loaded(_)) {
            *models = fetched.map(|fetched| names(&fetched)).into();
        }
        tell(Answer::Models(listed.clone()));
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::account_store::StoreErrors;
    use crate::agent::testkit;
    use crate::provider::fixture::Peer;
    use crate::provider::identity::{Service, ServiceName, adapter_for_protocol};
    use crate::provider::{EXECUTOR, ProviderSource};
    use crate::window::messages::ExarchateInfo;
    use crate::window::serve::Hub;
    use crate::window::window_log::tests::WAIT;
    use crate::window::{Window, WindowEvent};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn answered(window: &mut Window) -> Answer {
        loop {
            if let WindowEvent::Answer(1, answer) = window.within(WAIT).expect("an answer") {
                return answer;
            }
        }
    }

    #[test]
    fn each_window_has_its_own_answers_and_a_refusal_takes_back_no_list_and_tells_no_key() {
        const KEY: &str = "sk-planted-in-the-store";
        let peer = EXECUTOR.block_on(Peer::start());
        peer.reply(200, r#"{"object": "list", "data": [{"id": "m"}]}"#);
        for _ in 0..2 {
            peer.reply(401, &format!(r#"{{"error": {{"message": "no {KEY}"}}}}"#));
        }
        let name = ServiceName::declared("fake").unwrap();
        let adapter = adapter_for_protocol("completions", "fake").unwrap();
        let service = Service::declared(name, &peer.url, adapter).unwrap();
        let store = CredentialStore::of(&[service]);
        accounts::find(&store, "fake").unwrap().save(KEY.into());
        let host = testkit::host(testkit::trunk(false));
        let hub = Hub::new(
            host.directory(),
            Arc::new(ProviderSource::Live(ProviderStores::offline_for_test(
                store,
            ))),
            ExarchateInfo::for_test(BTreeMap::new()),
            Arc::new(|_| StoreErrors::new()),
        );
        let states = |window: &mut Window| {
            window.ask(1, Question::Models);
            [(); 2].map(|()| match answered(window) {
                Answer::Models(accounts) => {
                    let fake = accounts.into_iter().find(|account| account.id == "fake");
                    fake.unwrap().models
                }
                other => panic!("it was not asked for: {other:?}"),
            })
        };
        hub.host(|dial| {
            let [mut one, mut two] = [(); 2].map(|()| Window::open(dial).unwrap());
            let listed = ModelsState::Loaded(vec!["m".into()]);
            assert_eq!(states(&mut one), [ModelsState::Loading, listed.clone()]);
            assert_eq!(states(&mut one), [listed.clone(), listed]);
            two.ask(1, Question::Limits);
            assert!(matches!(answered(&mut two), Answer::Limits(_)));
            let before = host.directory().cursors().written;
            let newest = Question::Board {
                of: Posts::All,
                page: Page::Before(None),
            };
            two.ask(1, newest);
            let answer = answered(&mut two);
            assert!(matches!(answer, Answer::Board(Ok(posts)) if posts.is_empty()));
            assert_eq!(host.directory().cursors().written, before);
            let question = Question::Upstreams {
                account: "fake".into(),
                model: "m".into(),
            };
            one.ask(1, question);
            let Answer::Upstreams {
                found: Err(why), ..
            } = answered(&mut one)
            else {
                panic!("the service refused");
            };
            assert!(why.contains("401") && !why.contains(KEY), "{why}");
        });
    }
}
