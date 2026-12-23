//! Credential binding and the per-process transport cache.

use super::credential::Credential;
use super::identity::{Account, AccountId, Billing, HostedSearch, Service};
use super::oauth;
use genai::adapter::AdapterKind;
use genai::resolver::{AuthData, AuthResolver, Endpoint, ServiceTargetResolver};
use genai::{Client, ModelIden, ServiceTarget};
use ral_core::sync::LockExt;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

/// One [`Transport`] per account, credential, and wire adapter, not per
/// model — only API-key `OpenAI` splits, where the model picks the adapter.
/// Two signed-in accounts share a service, hence an endpoint and an adapter,
/// but never a token cell, so the key must name the account and not just the
/// service.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TransportKey {
    account: AccountId,
    fingerprint: CredFingerprint,
    adapter: AdapterKind,
}

impl TransportKey {
    fn for_selection(account: &Account, model: &str, credential: &Credential) -> Self {
        Self {
            account: account.id.clone(),
            fingerprint: CredFingerprint::of(credential),
            adapter: account.service.model_protocol.adapter_for_model(model),
        }
    }
}

/// An API key is fingerprinted by content, so a rotated key misses the cache and
/// rebuilds. OAuth collapses to one variant: the transport holds the token cell,
/// not a token, so a refresh never needs a new transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CredFingerprint {
    ApiKey(u64),
    OAuth,
}

impl CredFingerprint {
    fn of(credential: &Credential) -> Self {
        match credential {
            Credential::ApiKey(key) => {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                key.hash(&mut hasher);
                Self::ApiKey(hasher.finish())
            }
            Credential::OAuth(_) => Self::OAuth,
        }
    }
}

/// A genai client bound to one credential and wire adapter.
pub(super) struct Transport {
    client: Client,
    adapter: AdapterKind,
    credential: Option<oauth::CredentialHandle>,
    billing: Billing,
    hosted_search: HostedSearch,
}

impl Transport {
    fn build(service: &Service, model: &str, credential: &Credential) -> Arc<Self> {
        let (client, adapter) = build_client(service, model, credential);
        Arc::new(Self {
            client,
            adapter,
            credential: match credential {
                Credential::OAuth(cell) => Some(cell.clone()),
                Credential::ApiKey(_) => None,
            },
            billing: service.billing,
            hosted_search: service.hosted_search,
        })
    }

    pub(super) async fn prepare(
        &self,
        cancel: &ral_core::process::Scope,
        admission: &super::Admission,
    ) -> Result<(), super::ProviderError> {
        use super::error::CancelSite;
        let cancelled = || super::ProviderError::Cancelled(CancelSite::BeforeRequest);
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let Some(credential) = &self.credential else {
            return Ok(());
        };
        tokio::select! {
            biased;
            () = super::retry::wait_for_cancel(cancel) => Err(cancelled()),
            result = credential.prepare(Some(admission)) => result.map_err(|why| match why {
                oauth::PrepareError::Credential(why) => super::ProviderError::Credential(why),
                oauth::PrepareError::Unavailable(why) => super::ProviderError::Unavailable(why),
            }),
        }
    }

    pub(super) fn client(&self) -> &Client {
        &self.client
    }

    pub(super) fn adapter(&self) -> AdapterKind {
        self.adapter
    }

    pub(super) fn hosted_search(&self) -> HostedSearch {
        self.hosted_search
    }

    /// The sole authority on whether this transport's turns cost money —
    /// `service.billing`, read once at build time, and nothing else.
    pub(super) fn metered(&self) -> bool {
        self.billing == Billing::Metered
    }
}

/// The shared async runtime and credential-keyed transport cache.
pub struct Pool {
    runtime: tokio::runtime::Runtime,
    /// Sent as the provider's prompt-cache key on every request, so this run's
    /// requests share one cache lineage instead of colliding with another
    /// process's.
    cache_key: String,
    transports: Mutex<HashMap<TransportKey, Arc<Transport>>>,
}

impl Pool {
    /// Build the process engine and prime pricing.
    pub fn new() -> Arc<Self> {
        let runtime = make_runtime();
        prime_pricing(&runtime);
        Arc::new(Self {
            runtime,
            cache_key: fresh_cache_key(),
            transports: Mutex::new(HashMap::new()),
        })
    }

    pub(super) fn transport_for(
        &self,
        account: &Account,
        model: &str,
        credential: &Credential,
    ) -> Arc<Transport> {
        self.transports
            .lock_ignore_poison()
            .entry(TransportKey::for_selection(account, model, credential))
            .or_insert_with(|| Transport::build(&account.service, model, credential))
            .clone()
    }

    pub(super) fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    pub(super) fn cache_key(&self) -> &str {
        &self.cache_key
    }
}

fn fresh_cache_key() -> String {
    format!("exarch-{}", std::process::id())
}

fn make_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio multi-thread runtime")
}

fn build_client(service: &Service, model: &str, credential: &Credential) -> (Client, AdapterKind) {
    let adapter = service.model_protocol.adapter_for_model(model);
    let key = match credential {
        Credential::ApiKey(key) => key.clone(),
        Credential::OAuth(cell) => {
            return (build_oauth_client(adapter, cell.clone()), adapter);
        }
    };
    // An explicit endpoint needs a service-target resolver to repoint genai at
    // it; otherwise genai knows the default, so auth keyed on the adapter is all.
    let client = if let Some(base_url) = service.endpoint.clone() {
        let endpoint = Endpoint::from_owned(base_url);
        let resolver = ServiceTargetResolver::from_resolver_fn(move |target: ServiceTarget| {
            Ok(ServiceTarget {
                endpoint: endpoint.clone(),
                auth: AuthData::from_single(key.clone()),
                model: ModelIden::new(adapter, target.model.model_name),
            })
        });
        Client::builder()
            .with_reqwest(super::tls::client())
            .with_service_target_resolver(resolver)
            .build()
            .expect("with_reqwest supplies the client, so build() cannot fail")
    } else {
        let auth = AuthResolver::from_resolver_fn(move |identity: ModelIden| {
            if identity.adapter_kind == adapter {
                Ok(Some(AuthData::from_single(key.clone())))
            } else {
                Ok(None)
            }
        });
        Client::builder()
            .with_reqwest(super::tls::client())
            .with_adapter_kind(adapter)
            .with_auth_resolver(auth)
            .build()
            .expect("with_reqwest supplies the client, so build() cannot fail")
    };
    (client, adapter)
}

/// Read current authentication for every request, without rebuilding the client.
fn build_oauth_client(adapter: AdapterKind, cell: oauth::CredentialHandle) -> Client {
    Client::builder()
        .with_reqwest(super::tls::client())
        .with_adapter_kind(adapter)
        .with_auth_resolver(oauth_auth_resolver(adapter, cell))
        .build()
        .expect("with_reqwest supplies the client, so build() cannot fail")
}

fn oauth_auth_resolver(adapter: AdapterKind, cell: oauth::CredentialHandle) -> AuthResolver {
    AuthResolver::from_resolver_fn(move |identity: ModelIden| {
        if identity.adapter_kind == adapter && !cell.is_retired() {
            Ok(Some(cell.snapshot().auth_data()))
        } else {
            Ok(None)
        }
    })
}

/// Fill the pricing cache up front so the first usage lookup never pays the fetch.
fn prime_pricing(runtime: &tokio::runtime::Runtime) {
    runtime.block_on(super::pricing::ensure_loaded());
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod loopback {
    use super::*;

    impl Pool {
        pub(crate) fn loopback_for_test(
            endpoint: String,
            billing: Billing,
        ) -> crate::provider::Provider {
            use crate::provider::credential::Roster;
            use crate::provider::{Backend, Provider, Rations, Selected};
            use std::time::Duration;

            let mut account = Account::built_in("anthropic");
            account.service.billing = billing;
            account.service.endpoint = Some(endpoint.clone());
            let endpoint = Endpoint::from_owned(endpoint);
            let resolver = ServiceTargetResolver::from_resolver_fn(move |target: ServiceTarget| {
                Ok(ServiceTarget {
                    endpoint: endpoint.clone(),
                    auth: AuthData::from_single("loopback-fixture"),
                    model: ModelIden::new(AdapterKind::Anthropic, target.model.model_name),
                })
            });
            let client = Client::builder()
                .with_reqwest(
                    reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .retry(reqwest::retry::never())
                        .timeout(Duration::from_secs(10))
                        .build()
                        .unwrap(),
                )
                .with_service_target_resolver(resolver)
                .build()
                .unwrap();
            let engine = Arc::new(Self {
                runtime: make_runtime(),
                cache_key: fresh_cache_key(),
                transports: Mutex::default(),
            });
            let transport = Arc::new(Transport {
                client,
                adapter: AdapterKind::Anthropic,
                credential: None,
                billing,
                hosted_search: account.service.hosted_search,
            });
            let selected = Selected {
                label: account.service.name.as_str().into(),
                service: account.service.name.as_str().into(),
                account: account.id.as_str().into(),
                ..Selected::for_test("claude-stream-fixture")
            };
            Provider::build(
                Backend::Live {
                    engine,
                    transport,
                    meters: super::super::allowance::LiveMeters::new(Roster::default()),
                    rations: Arc::new(Rations::default()),
                },
                &account,
                selected,
            )
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::provider::fixture;
    use crate::provider::{Admission, Login, ProviderError};
    use ral_core::own::{OwnDir, TestDir};
    use ral_core::process::{CancelCause, SessionScope};

    fn token(login: Login, access_token: &str) -> oauth::OAuthToken {
        oauth::OAuthToken {
            access_token: access_token.into(),
            expires_at: u64::MAX,
            ..fixture::token(login, "subject", Some("me@example.com"))
        }
    }

    #[test]
    fn a_transport_key_separates_api_keys_and_accounts_but_not_a_logins_secrets() {
        let key =
            |account: &Account, credential| TransportKey::for_selection(account, "m", &credential);
        let anthropic = Account::built_in("anthropic");
        let api = |secret: &str| key(&anthropic, Credential::ApiKey(secret.into()));
        assert_eq!(api("original"), api("original"));
        assert_ne!(api("original"), api("rotated"));

        let state = OwnDir::for_test("transport-key").unwrap();
        let login = |login, issued, secret| {
            let cell = oauth::commit_for_test(&state, &token(login, secret));
            let account = Account::login(login, issued, "me@example.com");
            key(&account, Credential::OAuth(cell))
        };
        let first = login(Login::Codex, "a", "first");
        assert_eq!(first, login(Login::Codex, "a", "second"));
        assert_ne!(first, login(Login::Codex, "b", "first"));
        assert_ne!(first, login(Login::Chatgpt, "a", "first"));
    }

    #[test]
    fn the_oauth_resolver_reads_the_current_cell_and_refuses_other_adapters() {
        for login in Login::ALL {
            let adapter = login.service().model_protocol.default_adapter();
            let state = OwnDir::for_test("auth-resolver").unwrap();
            let cell = oauth::commit_for_test(&state, &token(login, "old"));
            let AuthResolver::ResolverFn(resolver) = oauth_auth_resolver(adapter, cell) else {
                panic!("a sign-in resolves synchronously")
            };
            let resolve = |kind| resolver.exec_fn(ModelIden::new(kind, "m")).unwrap();
            for secret in ["old", "new"] {
                oauth::commit_for_test(&state, &token(login, secret));
                match (login, resolve(adapter).unwrap()) {
                    (Login::Chatgpt | Login::Grok, AuthData::Key(key)) => assert_eq!(key, secret),
                    (Login::Codex, AuthData::RequestOverride { url, headers }) => {
                        assert_eq!(url, oauth::codex::RESPONSES_URL);
                        for (name, value) in [
                            ("authorization", &*format!("Bearer {secret}")),
                            ("chatgpt-account-id", "backend"),
                            ("openai-beta", "responses=experimental"),
                            ("originator", "codex_cli_rs"),
                            ("accept", "text/event-stream"),
                        ] {
                            let mut named = headers.iter().filter(|(key, _)| *key == name);
                            assert_eq!(named.next().unwrap().1, value);
                        }
                    }
                    _ => panic!("{login:?} chose another's authentication"),
                }
            }
            assert!(resolve(AdapterKind::Anthropic).is_none());
        }
    }

    /// A stale sign-in, whose preparation needs the store's lease.
    async fn grok(name: &'static str) -> (TestDir, Arc<Transport>) {
        let state = OwnDir::for_test(name).unwrap();
        let store = (*state).clone();
        let stale = fixture::token(Login::Grok, "subject", None);
        let commit = move || oauth::commit_for_test(&store, &stale);
        let handle = tokio::task::spawn_blocking(commit).await.unwrap();
        let credential = Credential::OAuth(handle);
        let transport = Transport::build(&Login::Grok.service(), "m", &credential);
        (state, transport)
    }

    #[tokio::test]
    async fn cancelling_a_preparation_does_not_wait_for_the_store_lease() {
        let (state, transport) = grok("cancel-prepare").await;
        let lock = state.open_write("oauth.lock").unwrap();
        lock.lock().unwrap();
        let cancel = SessionScope::default().child();
        let admit: Admission = Arc::new(|_| Ok(()));
        let preparation = transport.prepare(&cancel, &admit);
        tokio::pin!(preparation);
        assert!(futures_util::poll!(&mut preparation).is_pending());
        cancel.cancel(CancelCause::Interrupted);
        let prompt = std::time::Duration::from_secs(5);
        for result in [
            tokio::time::timeout(prompt, preparation).await.unwrap(),
            transport.prepare(&cancel, &admit).await,
        ] {
            assert!(matches!(
                result,
                Err(ProviderError::Cancelled(
                    super::super::CancelSite::BeforeRequest
                ))
            ));
        }
    }

    #[tokio::test]
    async fn a_failed_preparation_keeps_the_credentials_cause() {
        use crate::failure::{CredentialCause, CredentialStoreOperation};
        let (state, transport) = grok("credential-prepare").await;
        std::fs::write(state.path().join("oauth.json"), b"{").unwrap();
        let cancel = SessionScope::default().child();
        let admit: Admission = Arc::new(|_| Ok(()));
        let Err(ProviderError::Credential(failure)) = transport.prepare(&cancel, &admit).await
        else {
            panic!("the store is unreadable")
        };
        assert!(matches!(
            failure.cause,
            CredentialCause::Store {
                operation: CredentialStoreOperation::Read,
                ..
            }
        ));
    }

    #[test]
    fn a_subscriptions_turns_report_tokens_but_never_a_cost() {
        let state = OwnDir::for_test("transport").unwrap();
        let login = oauth::commit_for_test(&state, &token(Login::Codex, "live"));
        let key = || Credential::ApiKey("k".into());
        let raw = genai::chat::Usage {
            prompt_tokens: Some(1_000),
            completion_tokens: Some(50),
            ..Default::default()
        };
        for (service, credential, metered) in [
            (Login::Codex.service(), Credential::OAuth(login), false),
            (Account::built_in("opencode-go").service, key(), false),
            (Account::built_in("anthropic").service, key(), true),
        ] {
            let transport = Transport::build(&service, "m", &credential);
            assert_eq!(transport.metered(), metered);
            let adapter = transport.adapter();
            let usage = super::super::usage::usage_from("m", &raw, metered, adapter);
            assert_eq!(usage.parts().input, "1000");
            assert_eq!(usage.parts().cost == "subscription", !metered);
        }
    }
}
