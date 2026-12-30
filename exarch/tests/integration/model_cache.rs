//! [`ModelCatalog`]'s on-disk half.
//!
//! The cache lives under `$XDG_STATE_HOME`, which the scenario must set for
//! real, so it runs isolated in its own process. One scenario, because the
//! stages share one file: fetch, serve from disk, upsert, expire, move.

use exarch::app::EXARCH;
use exarch::provider::credential::Credential;
use exarch::provider::identity::{Service, ServiceName};
use exarch::provider::models::{
    ListedModel, ListingNeed, ModelCatalog, ModelSource, ProviderEndpoint, resolve_model_provider,
};
use exarch::provider::{Account, Admission, unrecorded};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A launch's account: declared, so it has a credential from the start.
fn account(name: &str) -> Account {
    let service = Service::declared(
        ServiceName::declared(name).unwrap(),
        "http://localhost/v1/",
        genai::adapter::AdapterKind::OpenAI,
    );
    Account::of_service(service.unwrap())
}

/// Counts the fetches no cache could absorb, and fails them where it is offline.
#[derive(Clone, Default)]
struct FakeSource(Arc<AtomicUsize>, bool);

impl ModelSource for FakeSource {
    fn list(&self, _: &Account, _: &Credential, _: &Admission) -> Result<Vec<ListedModel>, String> {
        self.0.fetch_add(1, Ordering::Relaxed);
        (!self.1).then(listed).ok_or_else(|| "offline".into())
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

fn listed() -> Vec<ListedModel> {
    vec![
        ListedModel {
            id: "model-a".into(),
            context_window: Some(200_000),
        },
        ListedModel::bare("model-b"),
    ]
}

#[test]
fn disk_cache_serves_a_fresh_entry_and_refetches_a_stale_one() {
    ral_core::isolated!(
        disk_cache_serves_a_fresh_entry_and_refetches_a_stale_one,
        || {
            let dir = tempfile::tempdir().unwrap();
            unsafe { std::env::set_var("XDG_STATE_HOME", dir.path()) };
            let path = dir.path().join("exarch").join("models.json");
            let read_cache = || -> serde_json::Value {
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
            };
            let source = FakeSource::default();
            let launch = |accounts: &[Account]| ModelCatalog::new(source.clone(), EXARCH, accounts);
            let fetches = || source.0.load(Ordering::Relaxed);

            let first = account("near");
            assert_eq!(
                launch(slice::from_ref(&first)).listing(
                    &first,
                    ListingNeed::AnyFresh,
                    &unrecorded(),
                ),
                Ok(listed())
            );
            assert_eq!(fetches(), 1);

            // The next launch remembers nothing, so a hit is the file's doing.
            let next = account("near");
            let session = launch(slice::from_ref(&next));
            assert_eq!(next.listing(), Some(listed()));

            // A second account lands beside the first rather than over it.
            let late = account("far");
            session
                .listing(&late, ListingNeed::AnyFresh, &unrecorded())
                .unwrap();
            assert_eq!(fetches(), 2);
            let mut file = read_cache();
            for name in ["near", "far"] {
                let kept = &file["providers"][name]["models"];
                assert_eq!(*kept, serde_json::to_value(listed()).unwrap());
            }

            // The file is read at launch: a later credential gets nothing of it.
            session
                .listing(&account("far"), ListingNeed::AnyFresh, &unrecorded())
                .unwrap();
            assert_eq!(fetches(), 3);

            // Aged past its time to live, the entry is fetched and stamped anew.
            let stale = file["providers"]["near"]["fetched_at"].as_u64().unwrap() - 7 * 3600;
            file["providers"]["near"]["fetched_at"] = stale.into();
            std::fs::write(&path, file.to_string()).unwrap();
            let later = account("near");
            let session = launch(slice::from_ref(&later));
            assert_eq!(later.listing(), Some(listed()), "shown however old");

            // Offline the old list answers, but not for a model that it lacks.
            let offline = FakeSource(Arc::default(), true);
            let both = [later.clone(), account("far")];
            let offline = ModelCatalog::new(offline, EXARCH, &both);
            let need = |need| offline.listing(&later, need, &unrecorded());
            assert_eq!(need(ListingNeed::AnyFresh), Ok(listed()));
            assert_eq!(
                need(ListingNeed::Containing("model-c")),
                Err("offline".into())
            );
            let lists =
                |of: &Account, need: ListingNeed<'_>| offline.listing(of, need, &unrecorded());
            let shared = resolve_model_provider("model-a", &both, lists, "say which");
            let shared = shared.unwrap_err();
            assert!(
                shared.contains("near") && shared.contains("far"),
                "{shared}"
            );
            assert_eq!(
                session.listing(&later, ListingNeed::AnyFresh, &unrecorded()),
                Ok(listed())
            );
            assert_eq!(fetches(), 4);
            let stamp = &read_cache()["providers"]["near"]["fetched_at"];
            assert!(stamp.as_u64().unwrap() > stale);

            // Declared again elsewhere, the name gets nothing of the old address.
            let mut moved = account("near");
            moved.service.endpoint = "http://elsewhere.example/v1/".into();
            let session = launch(slice::from_ref(&moved));
            assert_eq!(moved.listing(), None);
            session
                .listing(&moved, ListingNeed::AnyFresh, &unrecorded())
                .unwrap();
            assert_eq!(fetches(), 5);
        }
    );
}
