//! The process's async runtime and HTTP client, shared by everything that asks a
//! service.

use crate::app::App;
use ral_core::own::OwnDir;
use ral_core::path::XdgKind;
use std::future::Future;
use std::panic::RefUnwindSafe;
use std::sync::Arc;

/// One runtime and one client; who asks, and where, ride each request.
pub struct Pool {
    runtime: tokio::runtime::Runtime,
    http: reqwest::Client,
    /// genai over `http`.
    chat: genai::Client,
    /// Directory for the price catalog.
    catalog_dir: Option<OwnDir>,
}

// The clients guard their own shared state, so a caught panic leaves none torn.
impl RefUnwindSafe for Pool {}

impl Pool {
    /// Build the process engine and set the price catalog loading.
    pub(super) fn new(app: App) -> Arc<Self> {
        let mut pool = Self::with_client(super::tls::client(false));
        pool.catalog_dir = app.own(XdgKind::State).ok();
        pool.runtime
            .spawn(super::pricing::keep_asking(pool.catalog_dir.clone()));
        Arc::new(pool)
    }

    /// Wait until the price catalog, which also says what each model admits, came
    /// or failed to come once. Never from within a runtime.
    pub fn await_pricing(&self) {
        self.block_on(super::pricing::asked(self.catalog_dir.as_ref()));
    }

    pub(super) fn with_client(http: reqwest::Client) -> Self {
        Self {
            runtime: tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("build tokio multi-thread runtime"),
            chat: genai::Client::builder()
                .with_reqwest(http.clone())
                .build()
                .expect("with_reqwest supplies the client, so build() cannot fail"),
            http,
            catalog_dir: None,
        }
    }

    pub(super) fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    pub(super) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(super) fn chat(&self) -> &genai::Client {
        &self.chat
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod loopback {
    use super::*;
    use crate::provider::identity::Meter;
    use crate::provider::{Account, Backend, Billing, ModelSelection, Provider};
    use std::time::Duration;

    impl Pool {
        /// A provider asking as `account` with `key`, on this engine.
        pub(in crate::provider) fn keyed_for_test(
            self: &Arc<Self>,
            account: &Account,
            key: &str,
            model: &str,
        ) -> Provider {
            let selected = ModelSelection {
                label: account.service.name.as_str().into(),
                service: account.service.name.as_str().into(),
                account: account.id.as_str().into(),
                ..ModelSelection::for_test(model)
            };
            account.save(key.into());
            let mut account = account.clone();
            // A meter has an address of its own, which no test asks.
            account.service.meter = Meter::Unpublished;
            Provider {
                backend: Backend::Live(Arc::clone(self)),
                account,
                selected,
            }
        }

        /// An engine whose client goes nowhere but where it is told, once.
        pub(in crate::provider) fn direct_for_test() -> Arc<Self> {
            let http = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap();
            Arc::new(Self::with_client(http))
        }

        pub(crate) fn loopback_for_test(endpoint: String, billing: Billing) -> Provider {
            let mut account = Account::built_in("anthropic");
            account.service.billing = billing;
            account.service.endpoint = endpoint;
            Self::direct_for_test().keyed_for_test(
                &account,
                "loopback-fixture",
                "claude-stream-fixture",
            )
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::provider::Account;
    use crate::provider::fixture::{Peer, greet};

    /// Each is refused in words that quote the key, which its failure leaves out.
    #[test]
    fn accounts_alike_but_for_their_address_each_reach_their_own() {
        let key = "sk-the-same-key";
        let engine = Pool::direct_for_test();
        let peers = [(); 2].map(|()| engine.block_on(Peer::start()));
        let providers = peers.each_ref().map(|peer| {
            // Twice, so a misdirected request is answered rather than awaited.
            for _ in 0..2 {
                let refusal = format!(r#"{{"error":{{"message":"refused {key}"}}}}"#);
                peer.reply(400, &refusal);
            }
            let mut account = Account::declared("local");
            account.service.endpoint = format!("{}/v1/", peer.url);
            engine.keyed_for_test(&account, key, "m")
        });
        for provider in &providers {
            let logged = serde_json::to_string(&greet(provider, &|| {})).unwrap();
            assert!(
                logged.contains("refused") && !logged.contains(key),
                "{logged}"
            );
        }
        assert_eq!(peers.map(|peer| peer.waiting()), [1, 1]);
    }
}
