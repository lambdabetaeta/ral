//! The process's async runtime and HTTP client, shared by everything that asks a
//! service.

use std::future::Future;
use std::panic::RefUnwindSafe;
use std::sync::Arc;

/// One runtime and one client; who asks, and where, ride each request.
pub struct Pool {
    runtime: tokio::runtime::Runtime,
    http: reqwest::Client,
    /// genai over `http`.
    chat: genai::Client,
    /// Sent as the provider's prompt-cache key on every request, so this run's
    /// requests share one cache lineage instead of colliding with another
    /// process's.
    cache_key: String,
}

// The clients guard their own shared state, so a caught panic leaves none torn.
impl RefUnwindSafe for Pool {}

impl Pool {
    /// Build the process engine and set the price catalog loading.
    pub(super) fn new() -> Arc<Self> {
        let pool = Self::over(super::tls::client());
        pool.runtime.spawn(super::pricing::ensure_loaded());
        Arc::new(pool)
    }

    /// Wait for the price catalog, which also says what each model admits. Never
    /// from within a runtime.
    pub fn await_pricing(&self) {
        self.block_on(super::pricing::ensure_loaded());
    }

    pub(super) fn over(http: reqwest::Client) -> Self {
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
            cache_key: format!("exarch-{}", std::process::id()),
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

    pub(super) fn cache_key(&self) -> &str {
        &self.cache_key
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod loopback {
    use super::*;
    use crate::provider::{Account, Backend, Billing, Provider, Selected};
    use std::time::Duration;

    impl Pool {
        /// A provider asking as `account` with `key`, on this engine.
        pub(in crate::provider) fn keyed_for_test(
            self: &Arc<Self>,
            account: &Account,
            key: &str,
            model: &str,
        ) -> Provider {
            let selected = Selected {
                label: account.service.name.as_str().into(),
                service: account.service.name.as_str().into(),
                account: account.id.as_str().into(),
                ..Selected::for_test(model)
            };
            account.save(key.into());
            Provider {
                backend: Backend::Live(Arc::clone(self)),
                account: account.clone(),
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
            Arc::new(Self::over(http))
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
    use crate::provider::fixture::Peer;
    use crate::provider::{Account, Admission, Request, Toolset};
    use genai::chat::ChatMessage;
    use ral_core::process::SessionScope;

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
        let admit: Admission = Arc::new(|_| Ok(()));
        for provider in &providers {
            let request = Request {
                system: "system",
                transcript: &[ChatMessage::user("hello")],
                tools: Toolset::default(),
                search: false,
            };
            let cancel = SessionScope::default().child();
            let failed = provider.complete(request, &mut |_| {}, &admit, &cancel);
            let logged = serde_json::to_string(&failed.err().unwrap()).unwrap();
            assert!(
                logged.contains("refused") && !logged.contains(key),
                "{logged}"
            );
        }
        assert_eq!(peers.map(|peer| peer.waiting()), [1, 1]);
    }
}
