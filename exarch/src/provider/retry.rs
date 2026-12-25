//! What waiting can mend, and for how long it is tried.

use super::{Delta, ProviderError, Refusal};
use crate::clock;
use jiff::Timestamp;
use ral_core::process::Scope;
use std::time::Duration;
use tokio::time::Instant;

/// How long after its first failure a request is given another try.
///
/// A restart of the service or of a network passes in it, and a request that
/// itself breaks the service is made some 25 times at most. The clock stands
/// while the machine sleeps.
pub const PATIENCE: Duration = Duration::from_mins(10);
const FIRST_WAIT: Duration = Duration::from_millis(500);
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// A server-named wait that is sat out in place: only [`Wait::patient`] makes
/// one, so no provider value can stall the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait(Duration);

impl Wait {
    /// `None` past [`PATIENCE`].
    pub(super) fn patient(wait: Duration) -> Option<Self> {
        (wait <= PATIENCE).then_some(Self(wait))
    }

    pub fn get(self) -> Duration {
        self.0
    }
}

/// What the retry loop does with a refusal, read from its named wait alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Ask again, no sooner than after the server's own wait when it named one.
    InPlace(Option<Wait>),
    /// The reset lies past what the loop waits in place: surfaced at once.
    Deferred(Timestamp),
}

impl Refusal {
    /// The one reading of its wait, shared by the loop, the renderers, the
    /// hold and the resume.
    pub fn recovery(&self) -> Recovery {
        let Some(at) = self.resets_at else {
            return Recovery::InPlace(None);
        };
        match Wait::patient(clock::until(at, self.received)) {
            Some(wait) => Recovery::InPlace(Some(wait)),
            None => Recovery::Deferred(at),
        }
    }
}

pub(super) enum Attempt<T> {
    /// A completed attempt, including a committed partial stream.
    Done(T),
    Failed(ProviderError),
}

impl ProviderError {
    /// The least wait after which asking again may succeed; `None` where no
    /// wait mends it.
    fn mended_after(&self) -> Option<Duration> {
        match self {
            Self::Refused(refusal) => match refusal.recovery() {
                Recovery::InPlace(wait) => Some(wait.map_or(Duration::ZERO, Wait::get)),
                Recovery::Deferred(_) => None,
            },
            Self::Transient { .. } => Some(Duration::ZERO),
            Self::Credential(why) if why.unsent() => Some(Duration::ZERO),
            _ => None,
        }
    }
}

/// Make `one` again while waiting may mend its failure and [`PATIENCE`] lasts,
/// telling `on_delta` of each failure as its wait begins. A wait once begun is
/// sat out, so a reset the server named is always tried. A stop ends it.
pub(super) async fn retry_with_backoff<T, D: FnMut(Delta<'_>)>(
    cancel: &Scope,
    on_delta: &mut D,
    mut one: impl AsyncFnMut(&mut D) -> Attempt<T>,
) -> Result<T, ProviderError> {
    let mut first_failure = None;
    let mut failures = 0;
    let mut backoff = FIRST_WAIT;
    loop {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let mut error = match one(on_delta).await {
            Attempt::Done(value) => return Ok(value),
            Attempt::Failed(error) => error,
        };
        failures += 1;
        let began: Instant = *first_failure.get_or_insert_with(Instant::now);
        let least = (error.mended_after()).filter(|_| began.elapsed() < PATIENCE);
        let Some(least) = least else {
            if let ProviderError::Transient { attempts, .. } = &mut error {
                *attempts = failures;
            }
            return Err(error);
        };
        on_delta(Delta::Retry(&error));
        tokio::select! {
            biased;
            () = wait_for_cancel(cancel) => return Err(ProviderError::Cancelled),
            () = tokio::time::sleep(least.max(backoff)) => {}
        }
        backoff = (backoff * 2).min(LONGEST_WAIT);
    }
}

/// A scope has no waker; the 50 ms poll is the cancellation latency.
pub(super) async fn wait_for_cancel(cancel: &Scope) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Limit;
    use ral_core::process::{CancelCause, SessionScope};

    fn down() -> ProviderError {
        ProviderError::stream_ended_without_end("fixture", "m")
    }

    /// Ask a service that fails so until `well`: how it ends, and when each
    /// attempt was made.
    async fn asked(
        failure: &ProviderError,
        well: Duration,
    ) -> (Result<(), ProviderError>, Vec<Duration>) {
        let start = Instant::now();
        let mut made = Vec::new();
        let mut told = 0;
        let scope = SessionScope::default().child();
        let ended = retry_with_backoff(&scope, &mut |_| told += 1, async |_| {
            made.push(start.elapsed());
            if start.elapsed() < well {
                Attempt::Failed(failure.clone())
            } else {
                Attempt::Done(())
            }
        })
        .await;
        assert_eq!(told, made.len() - 1, "each failure that is waited out");
        (ended, made)
    }

    #[tokio::test(start_paused = true)]
    async fn an_outage_of_minutes_is_lived_through() {
        let (ended, made) = asked(&down(), Duration::from_mins(9)).await;
        assert!(ended.is_ok());
        assert!(made.len() < 30, "{made:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn patience_ends_and_says_how_often_it_asked() {
        let (ended, made) = asked(&down(), Duration::MAX).await;
        let last = *made.last().unwrap();
        assert!(last >= PATIENCE && last <= PATIENCE + LONGEST_WAIT);
        let tries = u32::try_from(made.len()).unwrap();
        assert!(
            matches!(ended, Err(ProviderError::Transient { attempts, .. }) if attempts == tries)
        );
    }

    /// Nor is a server that names no wait, or none worth the name, asked at once.
    #[tokio::test(start_paused = true)]
    async fn a_servers_wait_is_sat_out_whole_or_not_begun() {
        let over = PATIENCE + Duration::from_secs(1);
        for (named, second) in [
            (Some(Duration::from_mins(5)), Some(Duration::from_mins(5))),
            (Some(PATIENCE), Some(PATIENCE)),
            (Some(over), None),
            (Some(Duration::ZERO), Some(FIRST_WAIT)),
            (None, Some(FIRST_WAIT)),
        ] {
            let refusal = ProviderError::Refused(Refusal::for_test(Limit::Rate, named));
            let (ended, made) = asked(&refusal, Duration::from_millis(1)).await;
            assert_eq!(ended.is_ok(), second.is_some());
            assert_eq!(
                made.get(1).map(Duration::as_secs),
                second.as_ref().map(Duration::as_secs)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_interrupts_a_backoff() {
        let cancel = SessionScope::default().child();
        let start = Instant::now();
        let mut ignore = |_: Delta<'_>| {};
        let failing = async |_: &mut _| Attempt::<()>::Failed(down());
        let (ended, ()) = tokio::join!(retry_with_backoff(&cancel, &mut ignore, failing), async {
            tokio::time::sleep(Duration::from_secs(100)).await;
            cancel.cancel(CancelCause::Interrupted);
        });
        assert!(matches!(ended, Err(ProviderError::Cancelled)));
        assert!(start.elapsed() < Duration::from_millis(100_100));
    }
}
