//! [`CredentialStore::resolve_and_scrub`] reads the real environment and
//! scrubs every key from it, so each scenario runs in a process of its own.

use exarch::provider::credential::{Credential, CredentialStore, NO_AUTH_PLACEHOLDER};
use exarch::provider::identity::{AccountId, Auth, Login, Service, ServiceName, built_in_services};
use exarch::provider::oauth::{self, Grant, OAuthToken};

fn service(name: &str) -> AccountId {
    AccountId::of_service(&ServiceName::declared(name).unwrap())
}

/// The store resolved from an environment of just these keys, and a state
/// directory that `sign_in` has filled.
fn resolve(
    keys: &[(&str, &str)],
    declared: Vec<Service>,
    sign_in: impl FnOnce(),
) -> CredentialStore {
    let state = tempfile::tempdir().unwrap();
    unsafe {
        for service in built_in_services() {
            if let Auth::Key(var) = service.auth {
                std::env::remove_var(var);
            }
        }
        std::env::set_var("XDG_STATE_HOME", state.path());
        for (key, value) in keys {
            std::env::set_var(key, value);
        }
    }
    sign_in();
    let store = CredentialStore::resolve_and_scrub(declared);
    for (key, _) in keys {
        assert!(std::env::var(key).is_err(), "{key} is scrubbed");
    }
    store
}

fn available(store: &CredentialStore) -> Vec<AccountId> {
    store.available().into_iter().map(|a| a.id).collect()
}

fn key(store: &CredentialStore, id: &AccountId) -> String {
    match store.get(id) {
        Some(Credential::ApiKey(key)) => key.expose().to_owned(),
        _ => panic!("{id} has no key"),
    }
}

/// Both opencode services share one variable; a malformed key is unusable, yet
/// scrubbed, for a child must not inherit it.
#[test]
fn every_key_is_captured_trimmed_and_scrubbed() {
    ral_core::isolated!(every_key_is_captured_trimmed_and_scrubbed, || {
        let endpoint = |name: &str, auth| {
            Service::declared(
                ServiceName::declared(name).unwrap(),
                "http://localhost/v1/",
                genai::adapter::AdapterKind::OpenAI,
                auth,
            )
            .unwrap()
        };
        let declared = vec![
            endpoint("local-llama", Auth::Key("LOCAL_LLAMA_API_KEY".into())),
            endpoint("ollama", Auth::Keyless),
            endpoint("unset", Auth::Key("UNSET_API_KEY".into())),
        ];
        let keys = [
            ("ANTHROPIC_API_KEY", "  sk-secret  "),
            ("OPENAI_API_KEY", "sk-secret\nwith-newline"),
            ("OPENCODE_API_KEY", " oc-secret "),
            ("META_API_KEY", "meta-secret"),
            ("LOCAL_LLAMA_API_KEY", " llama-secret "),
        ];
        let store = resolve(&keys, declared, || ());
        let resolved = [
            ("anthropic", "sk-secret"),
            ("opencode-zen", "oc-secret"),
            ("opencode-go", "oc-secret"),
            ("meta", "meta-secret"),
            ("local-llama", "llama-secret"),
            ("ollama", NO_AUTH_PLACEHOLDER),
        ];
        assert_eq!(available(&store), resolved.map(|(name, _)| service(name)));
        for (name, secret) in resolved {
            assert_eq!(key(&store, &service(name)), secret, "{name}");
        }
    });
}

/// A sign-in is an account of its own beside a keyed service, and no variable
/// spells one.
#[test]
fn stored_sign_ins_load_beside_keys_and_no_variable_makes_one() {
    ral_core::isolated!(
        stored_sign_ins_load_beside_keys_and_no_variable_makes_one,
        || {
            let sign_ins = [
                (
                    Login::Chatgpt,
                    Grant::Chatgpt {
                        id_token: "id".into(),
                        client_id: "client".into(),
                    },
                ),
                (Login::Grok, Grant::Grok),
            ];
            let token = |login: Login, grant: Grant| OAuthToken {
                access_token: format!("{login:?}").into(),
                refresh_token: "rt".into(),
                issued: "same".into(),
                email: Some("same@work".into()),
                expires_at: u64::MAX,
                grant,
            };
            let tokens = sign_ins.map(|(login, grant)| token(login, grant));
            let store = resolve(&[("OPENAI_API_KEY", "sk-env")], vec![], || {
                unsafe { std::env::set_var("OPENAI_CODEX_API_KEY", "not-a-login") };
                for token in &tokens {
                    assert!(!oauth::save_one(token).unwrap());
                }
            });
            let ids = tokens
                .each_ref()
                .map(|token| AccountId::of_login(&token.login().service().name, &token.issued));
            let mut expected = vec![service("openai")];
            expected.extend(ids.clone());
            assert_eq!(available(&store), expected);
            assert_eq!(key(&store, &expected[0]), "sk-env");
            for (id, token) in ids.iter().zip(&tokens) {
                let Some(Credential::OAuth(cell)) = store.get(id) else {
                    panic!("{id} is no sign-in")
                };
                assert_eq!(cell.snapshot(), *token);
            }
        }
    );
}

/// Not even the process itself can read its launch environment back.
#[cfg(target_os = "linux")]
#[test]
fn resolution_seals_proc_environ() {
    ral_core::isolated!(resolution_seals_proc_environ, || {
        // Root's `CAP_SYS_PTRACE` reads a sealed process anyway.
        // SAFETY: `geteuid` has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            ral_core::errln!("skipped: root can read a sealed process");
            return;
        }
        let _store = resolve(&[], vec![], || ());
        let sealed = std::fs::read("/proc/self/environ").unwrap_err();
        assert_eq!(sealed.kind(), std::io::ErrorKind::PermissionDenied);
    });
}
