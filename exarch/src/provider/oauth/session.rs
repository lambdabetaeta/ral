//! Credential ownership and the shared store's transaction boundary.

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

use super::store::{LOCK_FILE, read_at, write_all_at};
use super::{OAuthToken, RefreshError, account_id, refresh};
use crate::failure::{
    CredentialCause, CredentialFailure, CredentialStoreOperation, RecordingFailure, RefreshFailure,
    RefreshOutcome,
};
use crate::file_lock::FileLock;
use crate::provider::credential::Secret;
use crate::provider::identity::{self, AccountId};
use crate::provider::{Admission, EXECUTOR, Submission};
use ral_core::own::OwnDir;
use ral_core::sync::LockExt;
use std::collections::BTreeMap;
use std::fs::TryLockError;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};
use tokio::task::block_in_place;
use tokio::time::{Instant, sleep, timeout, timeout_at};

/// Bounds waiting for the store lease and the decision to submit.
const DEADLINE: Duration = Duration::from_secs(30);
/// A submitted exchange has this budget, whatever the lease wait consumed.
const EXCHANGE_BUDGET: Duration = Duration::from_secs(30);
static GATE: AsyncMutex<()> = AsyncMutex::const_new(());
type Registry = BTreeMap<(PathBuf, AccountId), Arc<SharedSession>>;
// Ambiguous and unsaved outcomes outlive their last consumer.
static HANDLES: Mutex<Registry> = Mutex::new(BTreeMap::new());
type Completion = watch::Receiver<Option<Result<(), PrepareError>>>;

#[derive(Clone, Debug, Error)]
pub(in crate::provider) enum PrepareError {
    #[error("{0}")]
    Credential(CredentialFailure),
    #[error("{0}")]
    Unavailable(RecordingFailure),
}

impl From<CredentialFailure> for PrepareError {
    fn from(why: CredentialFailure) -> Self {
        Self::Credential(why)
    }
}

struct SharedSession {
    store: OwnDir,
    id: AccountId,
    state: Mutex<State>,
}

struct State {
    credential: CredentialState,
    pending: Option<Completion>,
}

/// A credential in service; its token is the one to present.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum TokenState {
    Ready(OAuthToken),
    Uncertain(OAuthToken),
    Unsaved {
        predecessor: OAuthToken,
        successor: OAuthToken,
    },
}

impl TokenState {
    fn token(&self) -> &OAuthToken {
        match self {
            Self::Ready(token) | Self::Uncertain(token) => token,
            Self::Unsaved { successor, .. } => successor,
        }
    }
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum CredentialState {
    Live(TokenState),
    Retired(OAuthToken),
}

impl From<TokenState> for CredentialState {
    fn from(live: TokenState) -> Self {
        Self::Live(live)
    }
}

impl CredentialState {
    fn token(&self) -> &OAuthToken {
        match self {
            Self::Live(live) => live.token(),
            Self::Retired(token) => token,
        }
    }

    /// Never `Retired`: a stored account is live again.
    fn reconcile(&self, disk: &OAuthToken) -> TokenState {
        match self {
            Self::Live(live @ TokenState::Unsaved { predecessor, .. }) if predecessor == disk => {
                live.clone()
            }
            Self::Live(live @ (TokenState::Ready(token) | TokenState::Uncertain(token)))
                if token == disk =>
            {
                live.clone()
            }
            Self::Live(_) | Self::Retired(_) => TokenState::Ready(disk.clone()),
        }
    }
}

/// One service-qualified account; snapshots never wait for network or disk.
#[derive(Clone)]
pub struct CredentialHandle(Arc<SharedSession>);

impl std::fmt::Debug for CredentialHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialHandle").finish_non_exhaustive()
    }
}

impl CredentialHandle {
    #[cfg(any(test, feature = "test-util"))]
    pub fn shares_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn snapshot(&self) -> OAuthToken {
        self.0.state.lock_ignore_poison().credential.token().clone()
    }

    /// The token to present; a signed-out account has none.
    fn live(&self) -> Result<OAuthToken, CredentialFailure> {
        let token = match &self.0.state.lock_ignore_poison().credential {
            CredentialState::Live(live) => Some(live.token().clone()),
            CredentialState::Retired(_) => None,
        };
        token.ok_or_else(|| self.failure(CredentialCause::Removed))
    }

    /// What a request to `endpoint` presents, and the token in it.
    pub(in crate::provider) fn auth_data(
        &self,
        endpoint: &str,
    ) -> Result<(genai::resolver::AuthData, Secret), CredentialFailure> {
        let token = self.live()?;
        Ok((token.auth_data(endpoint), token.access_token))
    }

    pub fn is_retired(&self) -> bool {
        matches!(
            self.0.state.lock_ignore_poison().credential,
            CredentialState::Retired(_)
        )
    }

    /// The token to present, fresh. Dropping a waiter cannot cancel a submitted
    /// rotating-token exchange.
    pub(in crate::provider) async fn prepare(
        &self,
        admit: &Admission,
    ) -> Result<OAuthToken, PrepareError> {
        self.prepare_admitted(Instant::now() + DEADLINE, admit, async |current| {
            refresh(&current).await
        })
        .await?;
        Ok(self.live()?)
    }

    /// `deadline` bounds the lease and the decision to submit, not the exchange.
    async fn prepare_admitted<F, Fut>(
        &self,
        deadline: Instant,
        admit: &Admission,
        exchange: F,
    ) -> Result<(), PrepareError>
    where
        F: FnOnce(OAuthToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<OAuthToken, RefreshError>> + Send,
    {
        let mut exchange = Some(exchange);
        loop {
            let mut result = {
                let mut state = self.0.state.lock_ignore_poison();
                if let Some(pending) = &state.pending {
                    pending.clone()
                } else {
                    let (publish, result) = watch::channel(None);
                    state.pending = Some(result.clone());
                    drop(state);
                    let owner = self.clone();
                    let task = owner.clone();
                    let admit = Arc::clone(admit);
                    let exchange = exchange.take().expect("one preparation per waiter");
                    let rotation = EXECUTOR
                        .spawn(async move { task.rotate(deadline, &admit, exchange).await });
                    EXECUTOR.spawn(async move {
                        let settled = rotation.await.unwrap_or_else(|_| {
                            Err(owner.failure(CredentialCause::OwnerPanicked).into())
                        });
                        let mut state = owner.0.state.lock_ignore_poison();
                        publish.send_replace(Some(settled));
                        state.pending = None;
                    });
                    result
                }
            };
            loop {
                let settled = result.borrow_and_update().clone();
                match settled {
                    // A refusal belongs only to the waiter that supplied admission.
                    Some(Err(PrepareError::Unavailable(_))) if exchange.is_some() => break,
                    Some(settled) => return settled,
                    None => result
                        .changed()
                        .await
                        .map_err(|_| self.failure(CredentialCause::OwnerStopped))?,
                }
            }
        }
    }

    fn failure(&self, cause: CredentialCause) -> CredentialFailure {
        let login = self.0.state.lock_ignore_poison().credential.token().login();
        CredentialFailure {
            account: self.0.id.as_str().to_owned(),
            service: login.service().name.as_str().to_owned(),
            cause,
        }
    }

    fn store_failure(
        &self,
        operation: CredentialStoreOperation,
        error: &ral_core::own::OwnError,
    ) -> CredentialFailure {
        self.failure(store_cause(operation, error.into()))
    }

    fn set(&self, live: TokenState) {
        self.0.state.lock_ignore_poison().credential = live.into();
    }

    /// Adopt the stored token unless this owner already tracks it.
    fn reconcile(&self, disk: &OAuthToken) -> TokenState {
        let mut state = self.0.state.lock_ignore_poison();
        let live = state.credential.reconcile(disk);
        state.credential = live.clone().into();
        live
    }

    /// Whether the store holds this owner's `Ready` token, still fresh. Read
    /// without the lease, so it only compares: to adopt what it read could
    /// undo a commit made since.
    fn is_settled(&self) -> bool {
        let token = match &self.0.state.lock_ignore_poison().credential {
            CredentialState::Live(TokenState::Ready(token)) if !token.is_stale() => token.clone(),
            _ => return false,
        };
        read_at(&self.0.store).is_ok_and(|(_, tokens)| tokens.contains(&token))
    }

    async fn rotate<F, Fut>(
        &self,
        deadline: Instant,
        admit: &Admission,
        exchange: F,
    ) -> Result<(), PrepareError>
    where
        F: FnOnce(OAuthToken) -> Fut,
        Fut: Future<Output = Result<OAuthToken, RefreshError>>,
    {
        if self.is_settled() {
            return Ok(());
        }
        let lease = lease(&self.0.store, deadline)
            .await
            .map_err(|cause| self.failure(cause))?;
        let (host, mut tokens) = read_at(&lease.store)
            .map_err(|error| self.store_failure(CredentialStoreOperation::Read, &error))?;
        let Some(index) = tokens
            .iter()
            .position(|token| account_id(token) == self.0.id)
        else {
            lease.retire(&self.snapshot());
            return Err(self.failure(CredentialCause::Removed).into());
        };
        // In place, so that no other task of the runtime waits for the disk.
        let persist = |tokens: &[OAuthToken], operation| {
            block_in_place(|| write_all_at(&lease.store, host.as_deref(), tokens))
                .map_err(|error| self.store_failure(operation, &error))
        };
        let current = match self.reconcile(&tokens[index]) {
            TokenState::Uncertain(_) => {
                return Err(self.failure(CredentialCause::UnresolvedRotation).into());
            }
            TokenState::Unsaved { successor, .. } => {
                tokens[index] = successor.clone();
                persist(&tokens, CredentialStoreOperation::PersistSuccessor)?;
                lease.publish(&successor);
                successor
            }
            TokenState::Ready(token) => token,
        };
        if !current.is_stale() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(self.failure(CredentialCause::PreparationDeadline).into());
        }
        admit(Submission::Errand).map_err(PrepareError::Unavailable)?;
        let fresh = self.submit(current.clone(), exchange).await?;
        self.set(TokenState::Unsaved {
            predecessor: current,
            successor: fresh.clone(),
        });
        tokens[index] = fresh.clone();
        persist(&tokens, CredentialStoreOperation::PersistFreshRotation)?;
        lease.publish(&fresh);
        drop(lease);
        Ok(())
    }

    /// Only a failure that provably did not rotate `current` leaves it `Ready`.
    async fn submit<F, Fut>(
        &self,
        current: OAuthToken,
        exchange: F,
    ) -> Result<OAuthToken, CredentialFailure>
    where
        F: FnOnce(OAuthToken) -> Fut,
        Fut: Future<Output = Result<OAuthToken, RefreshError>>,
    {
        // `Uncertain` while in flight, so a panic cannot leave a replayable token.
        self.set(TokenState::Uncertain(current.clone()));
        let failure = match timeout(EXCHANGE_BUDGET, exchange(current.clone())).await {
            Ok(Ok(fresh)) => return Ok(fresh),
            Ok(Err(error)) => error,
            Err(_) => RefreshError::Ambiguous(RefreshFailure::TimedOut(EXCHANGE_BUDGET)),
        };
        let (outcome, cause) = match failure {
            RefreshError::Ambiguous(cause) => (RefreshOutcome::Ambiguous, cause),
            RefreshError::NotSubmitted(cause) => {
                self.set(TokenState::Ready(current));
                (RefreshOutcome::NotSubmitted, cause)
            }
            RefreshError::Rejected(cause) => {
                self.set(TokenState::Ready(current));
                (RefreshOutcome::Rejected, cause)
            }
        };
        Err(self.failure(CredentialCause::Refresh { outcome, cause }))
    }
}

/// All credential publishers hold this lease through durable commit.
pub(super) struct StoreLease {
    store: OwnDir,
    _lock: FileLock,
    _gate: tokio::sync::MutexGuard<'static, ()>,
}

impl StoreLease {
    fn attach(&self, token: &OAuthToken) -> CredentialHandle {
        let key = (self.store.path().to_path_buf(), account_id(token));
        let owner = HANDLES
            .lock_ignore_poison()
            .entry(key.clone())
            .or_insert_with(|| {
                Arc::new(SharedSession {
                    store: self.store.clone(),
                    id: key.1,
                    state: Mutex::new(State {
                        credential: TokenState::Ready(token.clone()).into(),
                        pending: None,
                    }),
                })
            })
            .clone();
        CredentialHandle(owner)
    }

    pub(super) fn credentials(&self) -> Result<Vec<CredentialHandle>, String> {
        let (_, tokens) = read_at(&self.store).map_err(|error| error.to_string())?;
        Ok(tokens
            .iter()
            .map(|token| {
                let handle = self.attach(token);
                handle.reconcile(token);
                handle
            })
            .collect())
    }

    fn publish(&self, token: &OAuthToken) -> CredentialHandle {
        let handle = self.attach(token);
        handle.set(TokenState::Ready(token.clone()));
        handle
    }

    fn retire(&self, token: &OAuthToken) {
        let key = (self.store.path().to_path_buf(), account_id(token));
        if let Some(owner) = HANDLES.lock_ignore_poison().get(&key) {
            owner.state.lock_ignore_poison().credential = CredentialState::Retired(token.clone());
        }
    }

    /// A renewal may update a credential or its label, never its full identity,
    /// and only of an account still stored.
    pub(super) fn commit_login(
        &self,
        renewing: Option<&OAuthToken>,
        token: &OAuthToken,
    ) -> Result<(CredentialHandle, bool), String> {
        let (host, mut tokens) = read_at(&self.store).map_err(|error| error.to_string())?;
        let id = account_id(token);
        if let Some(previous) = renewing {
            if account_id(previous) != id {
                let pair = [token, previous].map(super::to_account);
                let [new, previous] = pair
                    .each_ref()
                    .map(|a| identity::label_in_service(a, &pair));
                return Err(format!(
                    "you signed in as {new}, but this sign-in was to renew {previous}; choose that account when asked who is signing in, or sign in as a new account instead"
                ));
            }
            super::renewal_by_id(&tokens, previous.login(), id.as_str())?;
        }
        let replaced =
            if let Some(existing) = tokens.iter_mut().find(|entry| account_id(entry) == id) {
                *existing = token.clone();
                true
            } else {
                tokens.push(token.clone());
                false
            };
        write_all_at(&self.store, host.as_deref(), &tokens).map_err(|error| error.to_string())?;
        Ok((self.publish(token), replaced))
    }

    pub(super) fn host_id(&self) -> Result<String, String> {
        let (host, tokens) = read_at(&self.store).map_err(|error| error.to_string())?;
        if let Some(host) = host {
            return Ok(host);
        }
        let host = uuid::Uuid::new_v4().urn().to_string();
        write_all_at(&self.store, Some(&host), &tokens).map_err(|error| error.to_string())?;
        Ok(host)
    }

    pub(super) fn remove(&self, account: &str) -> Result<Option<OAuthToken>, String> {
        let (host, mut tokens) = read_at(&self.store).map_err(|error| error.to_string())?;
        let accounts: Vec<_> = tokens.iter().map(super::to_account).collect();
        let id = match identity::matching(account, &accounts)[..] {
            [] => return Ok(None),
            [one] => &one.id,
            ref many => return Err(super::ambiguous(account, "log out", many)),
        };
        let Some(pos) = tokens.iter().position(|token| account_id(token) == *id) else {
            return Ok(None);
        };
        let removed = tokens.remove(pos);
        // The host goes with the last account.
        let host = host.filter(|_| !tokens.is_empty());
        write_all_at(&self.store, host.as_deref(), &tokens).map_err(|error| error.to_string())?;
        self.retire(&removed);
        Ok(Some(removed))
    }

    pub(super) fn clear(&self) -> Result<Vec<OAuthToken>, String> {
        let (_, tokens) = read_at(&self.store).map_err(|error| error.to_string())?;
        // Written even if no login was read: a damaged entry may hold secrets.
        write_all_at(&self.store, None, &[]).map_err(|error| error.to_string())?;
        for token in &tokens {
            self.retire(token);
        }
        Ok(tokens)
    }
}

async fn lease(store: &OwnDir, deadline: Instant) -> Result<StoreLease, CredentialCause> {
    timeout_at(deadline, async {
        let gate = GATE.lock().await;
        loop {
            // Never replace or unlink this rendezvous file.
            let file = store.open_write(LOCK_FILE).map_err(|error| {
                store_cause(CredentialStoreOperation::OpenLease, (&error).into())
            })?;
            match FileLock::attempt(file) {
                Ok(lock) => {
                    return Ok(StoreLease {
                        store: store.clone(),
                        _gate: gate,
                        _lock: lock,
                    });
                }
                Err(TryLockError::WouldBlock) => sleep(Duration::from_millis(25)).await,
                Err(TryLockError::Error(error)) => {
                    return Err(store_cause(
                        CredentialStoreOperation::LockLease,
                        ral_core::io::failure(&error),
                    ));
                }
            }
        }
    })
    .await
    .map_err(|_| CredentialCause::LeaseTimedOut)?
}

/// Synchronous callers are startup or background jobs, never a UI frame.
///
/// # Panics
/// On an async worker, which the wait would block or deadlock.
pub(super) fn transaction<R: Send + 'static>(
    store: &OwnDir,
    change: impl FnOnce(&StoreLease) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let store = store.clone();
    let (send, receive) = oneshot::channel();
    EXECUTOR.spawn(async move {
        let result = async {
            let lease = lease(&store, Instant::now() + DEADLINE)
                .await
                .map_err(|cause| cause.to_string())?;
            block_in_place(|| change(&lease))
        }
        .await;
        let _ = send.send(result);
    });
    receive
        .blocking_recv()
        .map_err(|_| "OAuth transaction owner stopped".to_string())?
}

fn store_cause(
    operation: CredentialStoreOperation,
    cause: ral_core::fact::IoCause,
) -> CredentialCause {
    CredentialCause::Store { operation, cause }
}
