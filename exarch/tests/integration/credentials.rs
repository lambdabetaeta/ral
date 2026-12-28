//! [`CredentialStore::resolve_and_scrub`] reads the real environment and
//! scrubs every key from it, so each scenario runs in a process of its own.

use exarch::app::EXARCH;
use exarch::provider::Account;
use exarch::provider::credential::CredentialStore;
use exarch::provider::identity::{AccountId, Auth, Service, ServiceName, built_in_services};
use exarch::provider::keychain::Keychain;

fn service(name: &str) -> AccountId {
    AccountId::of_service(&ServiceName::declared(name).unwrap())
}

/// The store resolved from an environment of just these keys.
fn resolve(keys: &[(&str, &str)], declared: &[Service]) -> CredentialStore {
    unsafe {
        for service in built_in_services() {
            if let Auth::Key(var) = service.auth {
                std::env::remove_var(var);
            }
        }
        for (key, value) in keys {
            std::env::set_var(key, value);
        }
    }
    let store = CredentialStore::resolve_and_scrub(Some(declared));
    for (key, _) in keys {
        assert!(std::env::var(key).is_err(), "{key} is scrubbed");
    }
    store
}

fn available(store: &CredentialStore) -> Vec<AccountId> {
    store.available().into_iter().map(|a| a.id).collect()
}

fn account<'a>(store: &'a CredentialStore, id: &AccountId) -> &'a Account {
    store.known().find(|account| &account.id == id).unwrap()
}

/// The tail of `id`'s key from the environment, the only layer filled here.
fn tail(store: &CredentialStore, id: &AccountId) -> Option<String> {
    let (environment, saved) = account(store, id).tails();
    assert_eq!(saved, None, "{id}");
    environment
}

/// The programs that these tests start are built as this one is.
#[test]
fn no_test_reads_the_keys_of_whoever_runs_it() {
    let vault = Keychain::for_app(EXARCH).vault();
    assert!(vault.contains("keys.json"), "{vault}");
}

/// Both opencode services share one variable; a malformed key is unusable, yet
/// scrubbed, for a child must not inherit it.
#[test]
fn every_key_is_captured_trimmed_and_scrubbed() {
    ral_core::isolated!(every_key_is_captured_trimmed_and_scrubbed, || {
        let endpoint = |name: &str| {
            Service::declared(
                ServiceName::declared(name).unwrap(),
                "http://localhost/v1/",
                genai::adapter::AdapterKind::OpenAI,
            )
            .unwrap()
        };
        let declared = ["local-llama", "ollama", "unset"].map(endpoint);
        let keys = [
            ("ANTHROPIC_API_KEY", "  sk-anthropic-anth  "),
            ("OPENAI_API_KEY", "sk-secret\nwith-newline"),
            ("OPENCODE_API_KEY", " sk-opencode-open "),
            ("META_API_KEY", "sk-meta-meta"),
            ("LOCAL_LLAMA_API_KEY", " sk-llama-lama "),
        ];
        let store = resolve(&keys, &declared);
        let resolved = [
            ("anthropic", Some("anth")),
            ("opencode-zen", Some("open")),
            ("opencode-go", Some("open")),
            ("meta", Some("meta")),
            ("local-llama", Some("lama")),
            ("ollama", None),
            ("unset", None),
        ];
        assert_eq!(available(&store), resolved.map(|(name, _)| service(name)));
        for (name, ending) in resolved {
            assert_eq!(tail(&store, &service(name)).as_deref(), ending, "{name}");
        }
    });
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
        let _store = resolve(&[], &[]);
        let sealed = std::fs::read("/proc/self/environ").unwrap_err();
        assert_eq!(sealed.kind(), std::io::ErrorKind::PermissionDenied);
    });
}
