//! Cancellation-aware retry policy for the attempt loop in `stream.rs`, keyed
//! on the variant `error.rs` classified.

use super::{CancelSite, ProviderError, Refusal};
use crate::clock;
use jiff::Timestamp;
use ral_core::process::Scope;
use std::time::Duration;

/// Retry budget for transient stream and network failures.
pub(crate) const MAX_ATTEMPTS: u32 = 3;
/// A 429 asks for time; it is not a broken request, so it earns a longer leash.
const RATE_LIMIT_MAX_ATTEMPTS: u32 = 6;
const BASE_DELAY_MS: u64 = 750;
const MAX_DELAY_MS: u64 = 8_000;
/// High enough to honour the tens of seconds a `Retry-After` commonly asks for.
const RATE_LIMIT_MAX_DELAY_MS: u64 = 30_000;

/// A server-named wait the patient tier sits out in place: only
/// [`Wait::patient`] makes one, so no provider value can stall the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait(Duration);

impl Wait {
    /// `None` past the patient tier's ceiling: a wait the loop does not sit
    /// out in place.
    pub(super) fn patient(wait: Duration) -> Option<Self> {
        (wait <= Duration::from_millis(RATE_LIMIT_MAX_DELAY_MS)).then_some(Self(wait))
    }

    pub fn get(self) -> Duration {
        self.0
    }
}

/// What the retry loop does with a refusal, read from its named wait alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Back off and ask again, for the server's own wait when it named one.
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

/// The server's own [`Wait`] wins when present; the shift cap only guards
/// `1u64 << shift` against overflow.
async fn backoff_sleep(attempt: u32, retry_after: Option<Wait>, max_delay_ms: u64) {
    if let Some(wait) = retry_after {
        tokio::time::sleep(wait.0).await;
        return;
    }
    let shift = attempt.saturating_sub(1).min(16);
    let delay_ms = BASE_DELAY_MS
        .saturating_mul(1u64 << shift)
        .min(max_delay_ms);
    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
}

pub(super) enum Attempt<T> {
    /// A completed attempt, including a committed partial stream.
    Done(T),
    Failed(ProviderError),
}

/// `(max attempts, max delay ms, server wait)` the loop grants a failure;
/// `None` surfaces it at once.
fn budget(error: &ProviderError) -> Option<(u32, u64, Option<Wait>)> {
    match error {
        ProviderError::Refused(refusal) => match refusal.recovery() {
            Recovery::InPlace(wait) => {
                Some((RATE_LIMIT_MAX_ATTEMPTS, RATE_LIMIT_MAX_DELAY_MS, wait))
            }
            Recovery::Deferred(_) => None,
        },
        ProviderError::Transient { .. } => Some((MAX_ATTEMPTS, MAX_DELAY_MS, None)),
        _ => None,
    }
}

impl ProviderError {
    /// The retry driver's own verdict, shared with the stream's partial-reply rule.
    pub(super) fn retryable(&self) -> bool {
        budget(self).is_some()
    }
}

/// Drive `one` through the shared retry policy: only `Transient` and a
/// `Refused` waited in place are retried, each judged and backed off by the
/// failures of its own kind, and cancellation races the backoff sleep, so a cancel mid-delay never waits it
/// out. `one` sees `None` on the first attempt, then the failure it replaces.
pub(super) async fn retry_with_backoff<T>(
    cancel_site: CancelSite,
    cancel: &Scope,
    mut one: impl AsyncFnMut(Option<&ProviderError>) -> Attempt<T>,
) -> Result<T, ProviderError> {
    let (mut refused, mut broken) = (0, 0);
    let mut replaced = None;
    loop {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled(cancel_site));
        }
        let mut error = match one(replaced.as_ref()).await {
            Attempt::Done(value) => return Ok(value),
            Attempt::Failed(error @ ProviderError::Cancelled(_)) => return Err(error),
            Attempt::Failed(error) => error,
        };
        let Some((max_attempts, max_delay_ms, retry_after)) = budget(&error) else {
            return Err(error);
        };
        let failures = match error {
            ProviderError::Refused(_) => &mut refused,
            _ => &mut broken,
        };
        *failures += 1;
        if *failures >= max_attempts {
            if let ProviderError::Transient { attempts, .. } = &mut error {
                *attempts = *failures;
            }
            return Err(error);
        }
        tokio::select! {
            biased;
            () = wait_for_cancel(cancel) => {
                return Err(ProviderError::Cancelled(cancel_site));
            }
            () = backoff_sleep(*failures, retry_after, max_delay_ms) => {}
        }
        replaced = Some(error);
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

    /// Fails every attempt with `error`, giving what each was told it replaces.
    async fn attempts(error: &ProviderError) -> (Vec<Option<ProviderError>>, ProviderError) {
        let mut replaced = Vec::new();
        let scope = SessionScope::default().child();
        let failed: Result<(), _> =
            retry_with_backoff(CancelSite::BeforeRequest, &scope, async |previous| {
                replaced.push(previous.cloned());
                Attempt::Failed(error.clone())
            })
            .await;
        (replaced, failed.unwrap_err())
    }

    #[tokio::test(start_paused = true)]
    async fn a_transient_failure_is_retried_then_surfaced_with_its_attempts() {
        let error = ProviderError::stream_ended_without_end("fixture", "m");
        let (replaced, surfaced) = attempts(&error).await;
        assert_eq!(replaced.len(), MAX_ATTEMPTS as usize);
        assert!(replaced[0].is_none());
        for previous in &replaced[1..] {
            assert_eq!(previous.as_ref().unwrap().summary(), error.summary());
        }
        assert!(matches!(
            surfaced,
            ProviderError::Transient {
                attempts: MAX_ATTEMPTS,
                ..
            }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_is_waited_in_place_only_up_to_the_patient_ceiling() {
        for (secs, tries) in [(30, RATE_LIMIT_MAX_ATTEMPTS), (31, 1)] {
            let refusal = Refusal::for_test(Limit::Rate, Some(Duration::from_secs(secs)));
            let start = tokio::time::Instant::now();
            let (replaced, surfaced) = attempts(&ProviderError::Refused(refusal)).await;
            assert_eq!(replaced.len(), tries as usize);
            let waited = Duration::from_secs(secs) * (tries - 1);
            assert_eq!(start.elapsed().as_secs(), waited.as_secs());
            assert!(matches!(surfaced, ProviderError::Refused(_)));
        }
        let unnamed = Refusal::for_test(Limit::Rate, None);
        assert_eq!(unnamed.recovery(), Recovery::InPlace(None));
    }

    #[tokio::test(start_paused = true)]
    async fn refusals_and_broken_attempts_spend_and_back_off_apart() {
        let broken = ProviderError::stream_ended_without_end("fixture", "m");
        let refused = ProviderError::Refused(Refusal::for_test(Limit::Rate, None));
        let mut failures = [&refused, &refused, &broken, &broken].into_iter();
        let start = tokio::time::Instant::now();
        let scope = SessionScope::default().child();
        let site = CancelSite::BeforeRequest;
        retry_with_backoff(site, &scope, async |_| {
            failures
                .next()
                .map_or(Attempt::Done(()), |error| Attempt::Failed(error.clone()))
        })
        .await
        .unwrap();
        let one_kind = BASE_DELAY_MS + 2 * BASE_DELAY_MS;
        let waited = Duration::from_millis(2 * one_kind);
        assert_eq!(start.elapsed().as_millis(), waited.as_millis());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_interrupts_a_backoff() {
        let cancel = SessionScope::default().child();
        let error = ProviderError::stream_ended_without_end("fixture", "m");
        let failing = async |_: Option<&_>| Attempt::<()>::Failed(error.clone());
        let (ended, ()) = tokio::join!(
            retry_with_backoff(CancelSite::Backoff, &cancel, failing),
            async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                cancel.cancel(CancelCause::Interrupted);
            }
        );
        let site = CancelSite::Backoff;
        assert!(matches!(ended, Err(ProviderError::Cancelled(at)) if at == site));
    }
}
