//! [`ModelCatalog`]'s on-disk half.
//!
//! The cache lives under `$XDG_CACHE_HOME`, which the scenario must set for
//! real, so it runs isolated in its own process. One scenario, because the
//! stages share one file: fetch, serve from disk, upsert, expire.

use exarch::app::App;
use exarch::provider::identity::{ServiceName, built_in};
use exarch::provider::models::{Listed, ModelCatalog, ModelSource, ProviderEndpoint, listing_of};
use exarch::provider::{Account, Admission, unrecorded};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn account(name: &str) -> Account {
    Account::of_service(built_in(&ServiceName::declared(name).unwrap()).unwrap())
}

/// Counts the fetches no cache could absorb.
#[derive(Clone, Default)]
struct FakeSource(Arc<AtomicUsize>);

impl ModelSource for FakeSource {
    fn list(&self, _account: &Account, _: &Admission) -> Result<Vec<Listed>, String> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(listed())
    }

    fn endpoints(
        &self,
        _account: &Account,
        _model: &str,
        _: &Admission,
    ) -> Result<Vec<ProviderEndpoint>, String> {
        Err("this scenario never routes".into())
    }
}

fn listed() -> Vec<Listed> {
    vec![
        Listed {
            id: "model-a".into(),
            context_window: Some(200_000),
        },
        Listed::bare("model-b"),
    ]
}

#[test]
fn disk_cache_serves_a_fresh_entry_and_refetches_a_stale_one() {
    ral_core::isolated!(
        disk_cache_serves_a_fresh_entry_and_refetches_a_stale_one,
        || {
            let dir = tempfile::tempdir().unwrap();
            unsafe { std::env::set_var("XDG_CACHE_HOME", dir.path()) };
            let path = dir.path().join("exarch").join("models.json");
            let read_cache = || -> serde_json::Value {
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
            };
            let source = FakeSource::default();
            let catalog = || ModelCatalog::new(source.clone(), App::new("exarch"));
            let fetches = || source.0.load(Ordering::Relaxed);
            let anthropic = account("anthropic");

            assert_eq!(
                listing_of(&Mutex::new(catalog()), &anthropic, &unrecorded()),
                Ok(listed())
            );
            assert_eq!(fetches(), 1);

            // The next session remembers nothing, so a hit is the file's doing.
            let mut session = catalog();
            assert_eq!(session.cached_listing(&anthropic.id), Some(listed()));

            // A second account lands beside the first rather than over it.
            session.record(&account("deepseek").id, vec![Listed::bare("model-c")]);
            let mut file = read_cache();
            let kept = &file["providers"]["anthropic"]["models"];
            assert_eq!(*kept, serde_json::to_value(listed()).unwrap());
            assert_eq!(file["providers"]["deepseek"]["models"][0]["id"], "model-c");

            // Aged past its time to live, the entry is fetched and stamped anew.
            let stale = file["providers"]["anthropic"]["fetched_at"]
                .as_u64()
                .unwrap()
                - 7 * 3600;
            file["providers"]["anthropic"]["fetched_at"] = stale.into();
            std::fs::write(&path, file.to_string()).unwrap();
            let later = Mutex::new(catalog());
            assert_eq!(later.lock().unwrap().cached(&anthropic.id), None);
            assert_eq!(listing_of(&later, &anthropic, &unrecorded()), Ok(listed()));
            assert_eq!(fetches(), 2);
            let stamp = &read_cache()["providers"]["anthropic"]["fetched_at"];
            assert!(stamp.as_u64().unwrap() > stale);
        }
    );
}
