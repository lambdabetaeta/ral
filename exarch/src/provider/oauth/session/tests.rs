use super::*;
use crate::provider::oauth::{self, Grant, TOKEN_FILE, grok};
use ral_core::own::TestDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

struct Request {
    body: String,
    reply: oneshot::Sender<&'static str>,
}

struct Issuer {
    url: String,
    requests: mpsc::UnboundedReceiver<Request>,
    task: tokio::task::JoinHandle<()>,
}

impl Issuer {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let (send, requests) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let body = loop {
                    let mut buf = [0; 4096];
                    let n = stream.read(&mut buf).await.unwrap();
                    assert_ne!(n, 0);
                    request.extend_from_slice(&buf[..n]);
                    if let Some(head) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                        let headers =
                            String::from_utf8_lossy(&request[..head]).to_ascii_lowercase();
                        let length: usize = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length: "))
                            .unwrap()
                            .parse()
                            .unwrap();
                        if request.len() >= head + 4 + length {
                            break String::from_utf8(request[head + 4..].to_vec()).unwrap();
                        }
                    }
                };
                let (reply, receive) = oneshot::channel();
                if send.send(Request { body, reply }).is_err() {
                    return;
                }
                let Ok(body) = receive.await else { return };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        Self {
            url,
            requests,
            task,
        }
    }

    async fn request(&mut self) -> Request {
        tokio::time::timeout(Duration::from_secs(5), self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }
}

impl Drop for Issuer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

const FRESH: &str = r#"{"access_token":"a1","refresh_token":"r1","expires_in":3600}"#;
const NEXT: &str = r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#;

fn token() -> OAuthToken {
    OAuthToken {
        access_token: "a0".into(),
        refresh_token: "r0".into(),
        issued: "account".into(),
        email: None,
        expires_at: 0,
        grant: Grant::Grok,
    }
}

#[test]
fn reconciliation_preserves_unresolved_outcomes_until_disk_changes() {
    let predecessor = token();
    let successor = OAuthToken {
        access_token: "a1".into(),
        refresh_token: "r1".into(),
        ..predecessor.clone()
    };
    let replacement = OAuthToken {
        access_token: "another-login".into(),
        refresh_token: "another-refresh".into(),
        ..predecessor.clone()
    };
    for live in [
        Live::Ready(predecessor.clone()),
        Live::Uncertain(predecessor.clone()),
        Live::Unsaved {
            predecessor: predecessor.clone(),
            successor: successor.clone(),
        },
    ] {
        let state = CredentialState::Live(live.clone());
        assert_eq!(state.reconcile(&predecessor), live);
        assert_eq!(
            state.reconcile(&replacement),
            Live::Ready(replacement.clone())
        );
    }
    let unsaved = CredentialState::Live(Live::Unsaved {
        predecessor: predecessor.clone(),
        successor: successor.clone(),
    });
    assert_eq!(unsaved.token(), &successor);
    assert_eq!(unsaved.reconcile(&successor), Live::Ready(successor));
    let retired = CredentialState::Retired(predecessor.clone());
    assert_eq!(retired.reconcile(&replacement), Live::Ready(replacement));
    assert_eq!(retired.reconcile(&predecessor), Live::Ready(predecessor));
}

async fn fixture() -> (TestDir, CredentialHandle) {
    tokio::task::spawn_blocking(|| {
        let state = OwnDir::for_test("oauth-owner").unwrap();
        let handle = oauth::commit_for_test(&state, &token());
        (state, handle)
    })
    .await
    .unwrap()
}

impl CredentialHandle {
    async fn prepare_until<F, Fut>(
        &self,
        deadline: Instant,
        exchange: F,
    ) -> Result<(), CredentialFailure>
    where
        F: FnOnce(OAuthToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<OAuthToken, RefreshError>> + Send,
    {
        self.prepare_admitted(deadline, None, exchange)
            .await
            .map_err(|why| match why {
                PrepareError::Credential(why) => why,
                PrepareError::Unavailable(_) => unreachable!("frontend preparation is not gated"),
            })
    }
}

async fn prepare(handle: &CredentialHandle, url: String) -> Result<(), CredentialFailure> {
    handle
        .prepare_until(
            Instant::now() + Duration::from_secs(5),
            async move |current| {
                let client = reqwest::Client::builder().no_proxy().build().unwrap();
                grok::refresh_at(&client, &url, &current)
                    .await
                    .map(|update| update.finish(&current, |()| Grant::Grok))
            },
        )
        .await
}

fn credential(handle: &CredentialHandle) -> CredentialState {
    handle.0.state.lock_ignore_poison().credential.clone()
}

#[tokio::test]
async fn concurrent_waiters_share_rotation_and_the_next_exchange_uses_its_successor() {
    let (state, handle) = fixture().await;
    let mut issuer = Issuer::new().await;
    let first = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    let request = issuer.request().await;
    assert!(request.body.contains("refresh_token=r0"));
    let second = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    request.reply.send(FRESH).unwrap();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    assert!(issuer.requests.try_recv().is_err());
    assert_eq!(handle.snapshot().access_token, "a1");
    let mut saved = read_at(&state).unwrap().1.remove(0);
    assert_eq!(saved.refresh_token, "r1");
    saved.expires_at = 0;
    let store = (*state).clone();
    tokio::task::spawn_blocking(move || oauth::commit_for_test(&store, &saved))
        .await
        .unwrap();
    let next = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    let request = issuer.request().await;
    assert!(request.body.contains("refresh_token=r1"));
    request.reply.send(NEXT).unwrap();
    next.await.unwrap().unwrap();
    assert_eq!(read_at(&state).unwrap().1[0].refresh_token, "r2");
}

#[tokio::test]
async fn cancelling_every_waiter_does_not_discard_a_submitted_rotation() {
    let (state, handle) = fixture().await;
    let mut issuer = Issuer::new().await;
    let waiter = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    let request = issuer.request().await;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let survivor = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    request.reply.send(FRESH).unwrap();
    survivor.await.unwrap().unwrap();
    assert_eq!(handle.snapshot().refresh_token, "r1");
    assert_eq!(read_at(&state).unwrap().1[0].refresh_token, "r1");
    assert!(issuer.requests.try_recv().is_err());
}

#[tokio::test]
async fn queued_login_wins_and_delayed_admission_cannot_restore_the_old_snapshot() {
    let (state, handle) = fixture().await;
    let mut issuer = Issuer::new().await;
    let refreshing = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    let request = issuer.request().await;
    let mut login = token();
    login.access_token = "new-login".into();
    login.refresh_token = "new-refresh".into();
    login.expires_at = u64::MAX;
    let state_clone = (*state).clone();
    let committed =
        tokio::task::spawn_blocking(move || oauth::commit_for_test(&state_clone, &login));
    request.reply.send(FRESH).unwrap();
    refreshing.await.unwrap().unwrap();
    let renewed = committed.await.unwrap();
    assert!(handle.shares_owner(&renewed));
    assert_eq!(handle.snapshot().access_token, "new-login");
    let mut credentials = crate::provider::credential::CredentialStore::default();
    let account = credentials.add_login(&handle).unwrap();
    let Some(crate::provider::credential::Credential::OAuth(current)) =
        credentials.get(&account.id)
    else {
        panic!("missing login")
    };
    assert_eq!(current.snapshot().refresh_token, "new-refresh");
}

#[tokio::test]
async fn queued_logout_wins_and_cached_owners_cannot_resurrect_it() {
    let (state, handle) = fixture().await;
    let mut issuer = Issuer::new().await;
    let refreshing = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    let request = issuer.request().await;
    let store = (*state).clone();
    let removed = tokio::task::spawn_blocking(move || oauth::remove_at(&store, "account"));
    request.reply.send(FRESH).unwrap();
    refreshing.await.unwrap().unwrap();
    assert_eq!(removed.await.unwrap().unwrap().unwrap().refresh_token, "r1");
    assert!(handle.is_retired());
    assert!(prepare(&handle, issuer.url.clone()).await.is_err());
    assert_eq!(read_at(&state).unwrap().1, []);
    assert!(issuer.requests.try_recv().is_err());
    assert!(
        crate::provider::credential::CredentialStore::default()
            .add_login(&handle)
            .is_err()
    );
}

#[tokio::test]
async fn failed_persistence_keeps_the_successor_and_retries_only_its_write() {
    let (state, handle) = fixture().await;
    let mut issuer = Issuer::new().await;
    let refreshing = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    let request = issuer.request().await;
    state.remove(TOKEN_FILE).unwrap();
    state.make_dir(TOKEN_FILE).unwrap();
    request.reply.send(FRESH).unwrap();
    let error = refreshing.await.unwrap().unwrap_err();
    assert!(matches!(
        error.cause,
        CredentialCause::Store {
            operation: CredentialStoreOperation::PersistFreshRotation,
            ..
        }
    ));
    assert_eq!(handle.snapshot().refresh_token, "r1");
    std::fs::remove_dir(state.path().join(TOKEN_FILE)).unwrap();
    write_all_at(&state, None, &[token()]).unwrap();
    prepare(&handle, issuer.url.clone()).await.unwrap();
    assert_eq!(read_at(&state).unwrap().1[0].refresh_token, "r1");
    assert!(issuer.requests.try_recv().is_err());
}

/// A failed exchange, then a retry that reaches the issuer and rotates.
async fn retry_after(failure: RefreshError) -> CredentialFailure {
    let (state, handle) = fixture().await;
    let error = handle
        .prepare_until(Instant::now() + Duration::from_secs(5), async move |_| {
            Err(failure)
        })
        .await
        .unwrap_err();
    assert_eq!(
        credential(&handle),
        CredentialState::Live(Live::Ready(token()))
    );
    let mut issuer = Issuer::new().await;
    let retry = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    issuer.request().await.reply.send(FRESH).unwrap();
    retry.await.unwrap().unwrap();
    assert_eq!(read_at(&state).unwrap().1[0].refresh_token, "r1");
    error
}

#[tokio::test]
async fn a_refresh_that_was_never_submitted_leaves_the_account_usable() {
    let request_error = reqwest::Client::new()
        .post(":invalid-url")
        .build()
        .unwrap_err();
    let cause = crate::provider::service_from_reqwest(
        &request_error,
        "xai-grok",
        crate::failure::ServiceOperation::RefreshRequest,
    );
    let error = retry_after(RefreshError::NotSubmitted(RefreshFailure::Service(cause))).await;
    assert!(matches!(
        error.cause,
        CredentialCause::Refresh {
            outcome: RefreshOutcome::NotSubmitted,
            ..
        }
    ));
}

#[tokio::test]
async fn a_refresh_the_issuer_rejected_leaves_the_account_usable() {
    let response = oauth::refresh_failure(
        reqwest::StatusCode::BAD_REQUEST,
        r#"{"error":"invalid_grant"}"#,
        &token(),
    );
    let cause = crate::failure::ServiceFailure {
        service: "xai-grok".into(),
        operation: crate::failure::ServiceOperation::RefreshResponse,
        context: Vec::new(),
        cause: Box::new(crate::failure::ServiceCause::RefreshResponse(response)),
    };
    let error = retry_after(RefreshError::Rejected(RefreshFailure::Service(cause))).await;
    assert!(matches!(
        error.cause,
        CredentialCause::Refresh {
            outcome: RefreshOutcome::Rejected,
            ..
        }
    ));
}

#[tokio::test]
async fn an_ambiguous_exchange_is_not_replayed() {
    let (_state, handle) = fixture().await;
    let mut issuer = Issuer::new().await;
    let refreshing = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    // The issuer hangs up on a request it has fully received.
    drop(issuer.request().await.reply);
    let error = refreshing.await.unwrap().unwrap_err();
    assert!(matches!(
        error.cause,
        CredentialCause::Refresh {
            outcome: RefreshOutcome::Ambiguous,
            ..
        }
    ));
    assert_eq!(
        credential(&handle),
        CredentialState::Live(Live::Uncertain(token()))
    );
    assert!(prepare(&handle, issuer.url.clone()).await.is_err());
    assert!(issuer.requests.try_recv().is_err());
}

#[tokio::test]
async fn the_exchange_budget_does_not_shrink_with_the_lease_wait() {
    let (state, handle) = fixture().await;
    let mut issuer = Issuer::new().await;
    let file = state.open_write("oauth.lock").unwrap();
    // Blocking: a sibling test's fork may still share the fixture's lease.
    file.lock().unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let refreshing = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move {
            handle
                .prepare_until(deadline, async move |current| {
                    let client = reqwest::Client::builder().no_proxy().build().unwrap();
                    grok::refresh_at(&client, &url, &current)
                        .await
                        .map(|update| update.finish(&current, |()| Grant::Grok))
                })
                .await
        }
    });
    sleep(Duration::from_millis(200)).await;
    drop(file);
    let request = issuer.request().await;
    // The caller's deadline passes while the exchange is in flight.
    tokio::time::sleep_until(deadline + Duration::from_millis(100)).await;
    request.reply.send(FRESH).unwrap();
    refreshing.await.unwrap().unwrap();
    assert_eq!(read_at(&state).unwrap().1[0].refresh_token, "r1");
}

#[tokio::test]
async fn a_held_file_lock_obeys_the_operation_deadline_without_submitting_http() {
    let (state, handle) = fixture().await;
    let file = state.open_write("oauth.lock").unwrap();
    // Blocking: a sibling test's fork may still share the fixture's lease.
    file.lock().unwrap();
    let result = handle
        .prepare_until(
            Instant::now() + Duration::from_millis(100),
            async |_| -> Result<OAuthToken, RefreshError> { panic!("issuer called while locked") },
        )
        .await;
    assert!(matches!(
        result,
        Err(CredentialFailure {
            cause: CredentialCause::LeaseTimedOut,
            ..
        })
    ));
    drop(file);
    let mut issuer = Issuer::new().await;
    let retry = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    issuer.request().await.reply.send(FRESH).unwrap();
    retry.await.unwrap().unwrap();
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
    assert!(
        !HANDLES
            .lock_ignore_poison()
            .contains_key(&(store.path().to_path_buf(), account_id(&token())))
    );
}

#[test]
fn process_login() {
    if std::env::var_os("RAL_OAUTH_TEST_LOGIN").is_none() {
        return;
    }
    let store = oauth::state().unwrap();
    oauth::commit_for_test(&store, &external_login());
}

fn external_login() -> OAuthToken {
    OAuthToken {
        access_token: "new-login".into(),
        refresh_token: "new-refresh".into(),
        expires_at: u64::MAX,
        ..token()
    }
}

#[tokio::test]
async fn another_process_can_renew_a_retired_owner_by_preparation_or_loading() {
    for reload in [false, true] {
        let root = OwnDir::for_test("oauth-external-login").unwrap();
        let store = root.make_dir("exarch").unwrap();
        let owner = {
            let store = store.clone();
            tokio::task::spawn_blocking(move || oauth::commit_for_test(&store, &token()))
                .await
                .unwrap()
        };
        let removal = lease(&store, Instant::now() + DEADLINE).await.unwrap();
        removal.remove("account").unwrap().unwrap();
        drop(removal);
        assert!(owner.is_retired());
        assert!(
            owner
                .prepare_until(
                    Instant::now() + DEADLINE,
                    async |_| -> Result<OAuthToken, RefreshError> {
                        panic!("removed account refreshed")
                    },
                )
                .await
                .is_err()
        );
        let mut child = Child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "provider::oauth::session::tests::process_login"])
                .env("XDG_STATE_HOME", root.path())
                .env("RAL_OAUTH_TEST_LOGIN", "1")
                .spawn()
                .unwrap(),
        );
        child.finish().await;
        assert!(
            owner.is_retired(),
            "a peer does not mutate this process's memory"
        );
        if reload {
            let lease = lease(&store, Instant::now() + DEADLINE).await.unwrap();
            let loaded = lease.credentials().unwrap().remove(0);
            assert!(owner.shares_owner(&loaded));
            drop(lease);
        } else {
            owner
                .prepare_until(
                    Instant::now() + DEADLINE,
                    async |_| -> Result<OAuthToken, RefreshError> {
                        panic!("fresh login refreshed")
                    },
                )
                .await
                .unwrap();
        }
        assert!(!owner.is_retired());
        assert_eq!(owner.snapshot(), external_login());
    }
}

#[test]
fn process_lock() {
    if std::env::var_os("RAL_OAUTH_TEST_LOCK").is_none() {
        return;
    }
    let store = oauth::state().unwrap();
    let file = store.open_write("oauth.lock").unwrap();
    file.try_lock().unwrap();
    drop(store.open_write("held").unwrap());
    loop {
        std::thread::park();
    }
}

#[tokio::test]
async fn killing_a_lock_holder_releases_the_lease_without_deleting_its_file() {
    let root = OwnDir::for_test("oauth-lock-holder").unwrap();
    let store = root.make_dir("exarch").unwrap();
    let handle = {
        let store = store.clone();
        tokio::task::spawn_blocking(move || oauth::commit_for_test(&store, &token()))
            .await
            .unwrap()
    };
    let mut child = Child(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "provider::oauth::session::tests::process_lock"])
            .env("XDG_STATE_HOME", root.path())
            .env("RAL_OAUTH_TEST_LOCK", "1")
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::metadata(store.path().join("held")).is_err() {
        assert!(
            Instant::now() < deadline,
            "lock holder did not become ready"
        );
        sleep(Duration::from_millis(10)).await;
    }
    assert!(
        handle
            .prepare_until(
                Instant::now() + Duration::from_millis(100),
                async |_| -> Result<OAuthToken, RefreshError> { panic!("locked issuer") }
            )
            .await
            .is_err()
    );
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let mut issuer = Issuer::new().await;
    let refreshing = tokio::spawn({
        let handle = handle.clone();
        let url = issuer.url.clone();
        async move { prepare(&handle, url).await }
    });
    issuer.request().await.reply.send(FRESH).unwrap();
    refreshing.await.unwrap().unwrap();
}

#[test]
fn process_refresh() {
    let Some(url) = std::env::var_os("RAL_OAUTH_TEST_ISSUER") else {
        return;
    };
    let store = oauth::state().unwrap();
    let owner = transaction(&store, StoreLease::credentials)
        .unwrap()
        .remove(0);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(prepare(&owner, url.into_string().unwrap()))
        .unwrap();
    assert_eq!(owner.snapshot().refresh_token, "r1");
}

struct Child(std::process::Child);

impl Child {
    async fn finish(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            assert!(Instant::now() < deadline, "OAuth child did not finish");
            sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn two_processes_share_one_rotation_and_preserve_sibling_accounts_and_host() {
    let root = OwnDir::for_test("oauth-processes").unwrap();
    let store = root.make_dir("exarch").unwrap();
    let mut sibling = token();
    sibling.issued = "sibling".into();
    sibling.expires_at = u64::MAX;
    write_all_at(&store, Some("host-id"), &[token(), sibling.clone()]).unwrap();
    let mut issuer = Issuer::new().await;
    let start = || {
        Child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "provider::oauth::session::tests::process_refresh",
                    "--nocapture",
                ])
                .env("XDG_STATE_HOME", root.path())
                .env("RAL_OAUTH_TEST_ISSUER", &issuer.url)
                .spawn()
                .unwrap(),
        )
    };
    let mut first = start();
    let mut second = start();
    let request = issuer.request().await;
    assert!(request.body.contains("refresh_token=r0"));
    request.reply.send(FRESH).unwrap();
    first.finish().await;
    second.finish().await;
    assert!(issuer.requests.try_recv().is_err());
    let (host, saved) = read_at(&store).unwrap();
    assert_eq!(host.as_deref(), Some("host-id"));
    assert_eq!(saved.len(), 2);
    assert_eq!(
        saved
            .iter()
            .find(|token| token.issued == "account")
            .unwrap()
            .refresh_token,
        "r1"
    );
    assert_eq!(
        saved
            .iter()
            .find(|token| token.issued == "sibling")
            .unwrap(),
        &sibling
    );
}

#[tokio::test]
async fn owner_panic_retains_uncertainty_but_not_panic_text() {
    let (_state, handle) = fixture().await;
    let error = handle
        .prepare_until(
            Instant::now() + DEADLINE,
            async |_| -> Result<OAuthToken, RefreshError> { panic!("secret panic payload") },
        )
        .await
        .unwrap_err();
    assert_eq!(error.cause, CredentialCause::OwnerPanicked);
    assert_eq!(error.account, account_id(&token()).as_str());
    assert_eq!(error.service, CredentialService::Grok);
    assert_eq!(
        credential(&handle),
        CredentialState::Live(Live::Uncertain(token()))
    );
    assert!(!error.describe().contains("secret panic payload"));
    let error = handle
        .prepare_until(
            Instant::now() + DEADLINE,
            async |_| -> Result<OAuthToken, RefreshError> {
                panic!("uncertain credentials must not be replayed")
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.cause, CredentialCause::UnresolvedRotation);
}

#[tokio::test]
async fn a_closed_completion_is_an_owner_stoppage() {
    let (_state, handle) = fixture().await;
    let (publish, result) = watch::channel(None);
    handle.0.state.lock_ignore_poison().pending = Some(result);
    drop(publish);
    let error = handle
        .prepare_until(
            Instant::now() + DEADLINE,
            async |_| -> Result<OAuthToken, RefreshError> {
                panic!("closed completion must not submit")
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.cause, CredentialCause::OwnerStopped);
}

#[tokio::test]
async fn unreadable_store_and_removed_account_have_distinct_preparation_causes() {
    let (state, handle) = fixture().await;
    std::fs::write(state.path().join(TOKEN_FILE), b"{").unwrap();
    let error = handle
        .prepare_until(
            Instant::now() + DEADLINE,
            async |_| -> Result<OAuthToken, RefreshError> {
                panic!("unreadable store must not submit")
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error.cause,
        CredentialCause::Store {
            operation: CredentialStoreOperation::Read,
            ..
        }
    ));
    write_all_at(&state, None, &[]).unwrap();
    let error = handle
        .prepare_until(
            Instant::now() + DEADLINE,
            async |_| -> Result<OAuthToken, RefreshError> {
                panic!("removed account must not submit")
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.cause, CredentialCause::Removed);
}

#[tokio::test]
async fn opening_the_lease_preserves_its_owned_file_cause() {
    let (state, handle) = fixture().await;
    state.remove("oauth.lock").unwrap();
    state.make_dir("oauth.lock").unwrap();
    let error = handle
        .prepare_until(
            Instant::now() + DEADLINE,
            async |_| -> Result<OAuthToken, RefreshError> { panic!("no lease must not submit") },
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error.cause,
        CredentialCause::Store {
            operation: CredentialStoreOperation::OpenLease,
            ..
        }
    ));
}
