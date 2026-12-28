use super::*;
use crate::provider::credential::CredentialStore;
use crate::provider::fixture::{self, Peer};
use crate::provider::identity::Login;
use crate::provider::oauth::store::TOKEN_FILE;
use crate::provider::oauth::{self, grok};
use crate::provider::unrecorded;
use ral_core::own::TestDir;
use tokio::task::JoinHandle;

const FRESH: &str = r#"{"access_token":"a1","refresh_token":"r1","expires_in":3600}"#;
const NEXT: &str = r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#;
const SOON: Duration = Duration::from_secs(5);

fn token() -> OAuthToken {
    fixture::token(Login::Grok, "account", None)
}

fn login() -> OAuthToken {
    OAuthToken {
        access_token: "new-login".into(),
        refresh_token: "new-refresh".into(),
        expires_at: u64::MAX,
        ..token()
    }
}

async fn commit(store: &OwnDir, token: OAuthToken) -> CredentialHandle {
    let store = store.clone();
    tokio::task::spawn_blocking(move || oauth::commit_for_test(&store, &token))
        .await
        .unwrap()
}

async fn fixture() -> (TestDir, CredentialHandle) {
    let state = OwnDir::for_test("oauth-owner").unwrap();
    let handle = commit(&state, token()).await;
    (state, handle)
}

fn saved(store: &OwnDir) -> String {
    let (_, tokens) = read_at(store).unwrap();
    tokens[0].refresh_token.expose().to_owned()
}

fn credential(handle: &CredentialHandle) -> CredentialState {
    handle.0.state.lock_ignore_poison().credential.clone()
}

async fn prepare<F, Fut>(
    handle: &CredentialHandle,
    within: Duration,
    exchange: F,
) -> Result<(), CredentialFailure>
where
    F: FnOnce(OAuthToken) -> Fut + Send + 'static,
    Fut: Future<Output = Result<OAuthToken, RefreshError>> + Send,
{
    let admit = unrecorded();
    let prepared = handle.prepare_admitted(Instant::now() + within, &admit, exchange);
    prepared.await.map_err(|why| match why {
        PrepareError::Credential(why) => why,
        PrepareError::Unavailable(_) => unreachable!("no admission was asked for"),
    })
}

async fn refresh_from(handle: &CredentialHandle, url: String) -> Result<(), CredentialFailure> {
    let exchange = async move |current| grok::refresh_at(&fixture::client(), &url, &current).await;
    prepare(handle, SOON, exchange).await
}

fn refreshing(
    handle: &CredentialHandle,
    issuer: &Peer,
) -> JoinHandle<Result<(), CredentialFailure>> {
    let (handle, url) = (handle.clone(), issuer.url.clone());
    tokio::spawn(async move { refresh_from(&handle, url).await })
}

/// Why `handle` cannot be prepared, having submitted nothing.
async fn withheld(handle: &CredentialHandle, within: Duration) -> CredentialCause {
    let exchange = async |_| -> Result<OAuthToken, RefreshError> { panic!("submitted") };
    prepare(handle, within, exchange).await.unwrap_err().cause
}

#[test]
fn reconciliation_preserves_unresolved_outcomes_until_disk_changes() {
    let (old, new) = (token(), login());
    let successor = OAuthToken {
        access_token: "a1".into(),
        ..old.clone()
    };
    let unsaved = TokenState::Unsaved {
        predecessor: old.clone(),
        successor: successor.clone(),
    };
    for live in [
        TokenState::Ready(old.clone()),
        TokenState::Uncertain(old.clone()),
        unsaved.clone(),
    ] {
        let state = CredentialState::Live(live.clone());
        assert_eq!(state.reconcile(&old), live);
        assert_eq!(state.reconcile(&new), TokenState::Ready(new.clone()));
    }
    assert_eq!(unsaved.token(), &successor);
    let unsaved = CredentialState::Live(unsaved);
    assert_eq!(unsaved.reconcile(&successor), TokenState::Ready(successor));
    let retired = CredentialState::Retired(old.clone());
    assert_eq!(retired.reconcile(&old), TokenState::Ready(old));
}

#[tokio::test]
async fn concurrent_waiters_share_rotation_and_the_next_exchange_uses_its_successor() {
    let (state, handle) = fixture().await;
    let mut issuer = Peer::start().await;
    let first = refreshing(&handle, &issuer);
    assert_eq!(issuer.request().await.form()["refresh_token"], "rt");
    let second = refreshing(&handle, &issuer);
    issuer.reply(200, FRESH);
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(issuer.waiting(), 0);
    assert_eq!(handle.snapshot().access_token.expose(), "a1");
    assert_eq!(saved(&state), "r1");

    let stale = OAuthToken {
        expires_at: 0,
        ..handle.snapshot()
    };
    commit(&state, stale).await;
    let next = refreshing(&handle, &issuer);
    assert_eq!(issuer.request().await.form()["refresh_token"], "r1");
    issuer.reply(200, NEXT);
    next.await.unwrap().unwrap();
    assert_eq!(saved(&state), "r2");
}

#[tokio::test]
async fn cancelling_every_waiter_does_not_discard_a_submitted_rotation() {
    let (state, handle) = fixture().await;
    let mut issuer = Peer::start().await;
    let waiter = refreshing(&handle, &issuer);
    issuer.request().await;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let survivor = refreshing(&handle, &issuer);
    issuer.reply(200, FRESH);
    survivor.await.unwrap().unwrap();
    assert_eq!(handle.snapshot().refresh_token.expose(), "r1");
    assert_eq!(saved(&state), "r1");
    assert_eq!(issuer.waiting(), 0);
}

#[tokio::test]
async fn a_login_queued_behind_a_rotation_wins_in_every_holder() {
    let (state, handle) = fixture().await;
    let mut issuer = Peer::start().await;
    let rotation = refreshing(&handle, &issuer);
    issuer.request().await;
    let store = (*state).clone();
    let committed = tokio::spawn(async move { commit(&store, login()).await });
    issuer.reply(200, FRESH);
    rotation.await.unwrap().unwrap();
    assert!(handle.shares_owner(&committed.await.unwrap()));
    assert_eq!(handle.snapshot(), login());
}

#[tokio::test]
async fn a_logout_queued_behind_a_rotation_wins_and_no_holder_resurrects_it() {
    let (state, handle) = fixture().await;
    let mut issuer = Peer::start().await;
    let rotation = refreshing(&handle, &issuer);
    issuer.request().await;
    let store = (*state).clone();
    let removed = tokio::task::spawn_blocking(move || oauth::remove_at(&store, "account"));
    issuer.reply(200, FRESH);
    rotation.await.unwrap().unwrap();
    assert_eq!(
        removed
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .refresh_token
            .expose(),
        "r1"
    );
    assert!(handle.is_retired());
    assert_eq!(withheld(&handle, SOON).await, CredentialCause::Removed);
    assert_eq!(read_at(&state).unwrap().1, []);
    let mut store = CredentialStore::default();
    store.renew(0, None, Some(vec![handle]));
    assert_eq!(store.known().len(), 0);
}

#[tokio::test]
async fn failed_persistence_keeps_the_successor_and_retries_only_its_write() {
    let (state, handle) = fixture().await;
    let mut issuer = Peer::start().await;
    let rotation = refreshing(&handle, &issuer);
    issuer.request().await;
    state.remove(TOKEN_FILE).unwrap();
    state.make_dir(TOKEN_FILE).unwrap();
    issuer.reply(200, FRESH);
    assert!(matches!(
        rotation.await.unwrap().unwrap_err().cause,
        CredentialCause::Store {
            operation: CredentialStoreOperation::PersistFreshRotation,
            ..
        }
    ));
    assert_eq!(handle.snapshot().refresh_token.expose(), "r1");
    std::fs::remove_dir(state.path().join(TOKEN_FILE)).unwrap();
    write_all_at(&state, None, &[token()]).unwrap();
    refresh_from(&handle, issuer.url.clone()).await.unwrap();
    assert_eq!(saved(&state), "r1");
    assert_eq!(issuer.waiting(), 0);
}

#[tokio::test]
async fn a_refresh_that_did_not_rotate_leaves_the_account_usable() {
    let timed_out = || RefreshFailure::TimedOut(SOON);
    for (failure, expected) in [
        (
            RefreshError::NotSubmitted(timed_out()),
            RefreshOutcome::NotSubmitted,
        ),
        (
            RefreshError::Rejected(timed_out()),
            RefreshOutcome::Rejected,
        ),
    ] {
        let (state, handle) = fixture().await;
        let failed = prepare(&handle, SOON, async move |_| Err(failure)).await;
        assert!(matches!(
            failed.unwrap_err().cause,
            CredentialCause::Refresh { outcome, .. } if outcome == expected
        ));
        assert_eq!(credential(&handle), TokenState::Ready(token()).into());
        let issuer = Peer::start().await;
        issuer.reply(200, FRESH);
        refresh_from(&handle, issuer.url.clone()).await.unwrap();
        assert_eq!(saved(&state), "r1");
    }
}

#[tokio::test]
async fn an_ambiguous_exchange_is_not_replayed() {
    let (_state, handle) = fixture().await;
    let issuer = Peer::start().await;
    // The issuer has the whole request when it goes.
    issuer.hang_up();
    let failed = refresh_from(&handle, issuer.url.clone()).await;
    assert!(matches!(
        failed.unwrap_err().cause,
        CredentialCause::Refresh {
            outcome: RefreshOutcome::Ambiguous,
            ..
        }
    ));
    assert_eq!(credential(&handle), TokenState::Uncertain(token()).into());
    assert_eq!(
        withheld(&handle, SOON).await,
        CredentialCause::UnresolvedRotation
    );
}

#[tokio::test]
async fn a_panicked_exchange_is_ambiguous_and_keeps_its_text_to_itself() {
    let (_state, handle) = fixture().await;
    let exchange = async |_| -> Result<OAuthToken, RefreshError> { panic!("secret payload") };
    let error = prepare(&handle, SOON, exchange).await.unwrap_err();
    assert_eq!(error.cause, CredentialCause::OwnerPanicked);
    assert_eq!(error.account, account_id(&token()).as_str());
    assert_eq!(error.service, CredentialService::Grok);
    assert!(!error.describe().contains("secret payload"));
    assert_eq!(credential(&handle), TokenState::Uncertain(token()).into());
}

#[tokio::test]
async fn an_exchange_outlives_the_deadline_to_submit_it() {
    let (state, handle) = fixture().await;
    let within = Duration::from_millis(400);
    let exchange = async move |current: OAuthToken| {
        sleep(within).await;
        Ok(OAuthToken {
            refresh_token: "r1".into(),
            ..current
        })
    };
    prepare(&handle, within, exchange).await.unwrap();
    assert_eq!(saved(&state), "r1");
}

#[tokio::test]
async fn loading_waits_for_removal_before_attaching_any_owner() {
    let store = OwnDir::for_test("oauth-attachment").unwrap();
    let lease = lease(&store, Instant::now() + DEADLINE).await.unwrap();
    write_all_at(&store, None, &[token()]).unwrap();
    let (started, waiting) = oneshot::channel();
    let loading = tokio::task::spawn_blocking({
        let store = (*store).clone();
        move || {
            started.send(()).unwrap();
            transaction(&store, StoreLease::credentials)
        }
    });
    waiting.await.unwrap();
    assert!(!loading.is_finished());
    assert!(lease.remove("account").unwrap().is_some());
    drop(lease);
    assert!(loading.await.unwrap().unwrap().is_empty());
    let key = (store.path().to_path_buf(), account_id(&token()));
    assert!(!HANDLES.lock_ignore_poison().contains_key(&key));
}

#[tokio::test]
async fn a_login_written_elsewhere_renews_a_retired_owner_when_prepared_or_loaded() {
    for reload in [false, true] {
        let (store, owner) = fixture().await;
        let held = lease(&store, Instant::now() + DEADLINE).await.unwrap();
        held.remove("account").unwrap().unwrap();
        write_all_at(&store, None, &[login()]).unwrap();
        assert!(owner.is_retired());
        if reload {
            let loaded = held.credentials().unwrap().remove(0);
            assert!(owner.shares_owner(&loaded));
        } else {
            drop(held);
            let exchange = async |_| panic!("a fresh login was refreshed");
            prepare(&owner, SOON, exchange).await.unwrap();
        }
        assert!(!owner.is_retired());
        assert_eq!(owner.snapshot(), login());
    }
}

/// An issuer that hangs holds the lease through another account's refresh.
#[tokio::test]
async fn only_a_token_that_is_stale_or_not_the_stored_one_waits_for_the_lease() {
    let state = OwnDir::for_test("oauth-settled").unwrap();
    let handle = commit(&state, login()).await;
    let soon = Duration::from_millis(100);
    let held = lease(&state, Instant::now() + DEADLINE).await.unwrap();
    let exchange = async |_| panic!("a fresh token was refreshed");
    prepare(&handle, soon, exchange).await.unwrap();
    let renewed = OAuthToken {
        access_token: "renewed-elsewhere".into(),
        ..login()
    };
    for stored in [vec![renewed], vec![]] {
        write_all_at(&state, None, &stored).unwrap();
        assert_eq!(
            withheld(&handle, soon).await,
            CredentialCause::LeaseTimedOut
        );
        assert_eq!(handle.snapshot(), login());
    }
    drop(held);
    let stale = commit(&state, token()).await;
    let _held = lease(&state, Instant::now() + DEADLINE).await.unwrap();
    assert_eq!(withheld(&stale, soon).await, CredentialCause::LeaseTimedOut);
}

struct Child(std::process::Child);

/// The store of a [`Child`] that keeps its state under `home`.
fn credentials_in(home: &OwnDir) -> OwnDir {
    let state = home.make_dir("exarch").unwrap();
    state.secret_dir(crate::provider::CREDENTIALS).unwrap()
}

impl Child {
    /// Runs the test `name` alone in a process keeping its state under `home`.
    fn spawn(name: &str, home: &OwnDir, (key, value): (&str, &str)) -> Self {
        let test = format!("provider::oauth::session::tests::{name}");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env("XDG_STATE_HOME", home.path())
            .env(key, value)
            .spawn();
        Self(child.unwrap())
    }

    async fn finish(&mut self) {
        let deadline = Instant::now() + 2 * SOON;
        while self.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the child did not finish");
            sleep(Duration::from_millis(10)).await;
        }
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn process_lock() {
    if std::env::var_os("RAL_OAUTH_TEST_LOCK").is_none() {
        return;
    }
    let store = oauth::store::state().unwrap();
    let file = store.open_write("oauth.lock").unwrap();
    file.try_lock().unwrap();
    drop(store.open_write("held").unwrap());
    loop {
        std::thread::park();
    }
}

#[tokio::test]
async fn a_held_lease_times_out_and_its_holders_death_releases_it() {
    let root = OwnDir::for_test("oauth-lock-holder").unwrap();
    let store = credentials_in(&root);
    let handle = commit(&store, token()).await;
    let child = Child::spawn("process_lock", &root, ("RAL_OAUTH_TEST_LOCK", "1"));
    let deadline = Instant::now() + SOON;
    while store.try_stat("held").unwrap().is_none() {
        assert!(Instant::now() < deadline, "the child took no lease");
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        withheld(&handle, Duration::from_millis(100)).await,
        CredentialCause::LeaseTimedOut
    );
    drop(child);
    let issuer = Peer::start().await;
    issuer.reply(200, FRESH);
    refresh_from(&handle, issuer.url.clone()).await.unwrap();
}

#[test]
fn process_refresh() {
    let Some(url) = std::env::var_os("RAL_OAUTH_TEST_ISSUER") else {
        return;
    };
    let store = oauth::store::state().unwrap();
    let mut owners = transaction(&store, StoreLease::credentials).unwrap();
    let owner = owners.remove(0);
    let refreshed = refresh_from(&owner, url.into_string().unwrap());
    oauth::runtime().unwrap().block_on(refreshed).unwrap();
    assert_eq!(owner.snapshot().refresh_token.expose(), "r1");
}

#[tokio::test]
async fn two_processes_share_one_rotation_and_preserve_sibling_accounts_and_host() {
    let root = OwnDir::for_test("oauth-processes").unwrap();
    let store = credentials_in(&root);
    let sibling = OAuthToken {
        issued: "sibling".into(),
        ..login()
    };
    write_all_at(&store, Some("host-id"), &[token(), sibling.clone()]).unwrap();
    let mut issuer = Peer::start().await;
    let start = || {
        Child::spawn(
            "process_refresh",
            &root,
            ("RAL_OAUTH_TEST_ISSUER", &issuer.url),
        )
    };
    let mut children = [start(), start()];
    issuer.request().await;
    issuer.reply(200, FRESH);
    for child in &mut children {
        child.finish().await;
    }
    assert_eq!(issuer.waiting(), 0);
    let (host, tokens) = read_at(&store).unwrap();
    assert_eq!(host.as_deref(), Some("host-id"));
    let [account, kept] = &tokens[..] else {
        panic!("{} accounts", tokens.len())
    };
    assert_eq!(account.refresh_token.expose(), "r1");
    assert_eq!(kept, &sibling);
}

#[tokio::test]
async fn each_failure_to_reach_the_stored_account_keeps_its_cause() {
    let store_failure = |cause, operation| matches!(cause, CredentialCause::Store { operation: at, .. } if at == operation);
    let (state, handle) = fixture().await;
    std::fs::write(state.path().join(TOKEN_FILE), b"{").unwrap();
    let cause = withheld(&handle, SOON).await;
    assert!(store_failure(cause, CredentialStoreOperation::Read));

    write_all_at(&state, None, &[]).unwrap();
    assert_eq!(withheld(&handle, SOON).await, CredentialCause::Removed);

    state.remove("oauth.lock").unwrap();
    state.make_dir("oauth.lock").unwrap();
    let cause = withheld(&handle, SOON).await;
    assert!(store_failure(cause, CredentialStoreOperation::OpenLease));

    let (publish, result) = watch::channel(None);
    handle.0.state.lock_ignore_poison().pending = Some(result);
    drop(publish);
    assert_eq!(withheld(&handle, SOON).await, CredentialCause::OwnerStopped);
}
