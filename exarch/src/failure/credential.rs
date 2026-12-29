//! OAuth credential and refresh failure facts.

use ral_core::data::datum::as_datum;
use ral_core::fact::{IoCause, JsonInputFailure};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use strum::IntoStaticStr;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{} account {account:?}: {cause}", <&str>::from(*.service))]
#[serde(deny_unknown_fields)]
pub struct CredentialFailure {
    pub account: String,
    pub service: CredentialService,
    pub cause: CredentialCause,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, Serialize, Deserialize)]
#[strum(serialize_all = "kebab-case")]
#[serde(rename_all = "snake_case")]
pub enum CredentialService {
    Chatgpt,
    Codex,
    Grok,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialCause {
    #[error(
        "the credential owner panicked; a refresh may have rotated the credential; sign in again"
    )]
    OwnerPanicked,
    #[error(
        "the credential owner stopped before reporting; the refresh outcome is unknown; sign in again"
    )]
    OwnerStopped,
    #[error("the credential was removed from the store; sign in again")]
    Removed,
    #[error("a previous refresh may have rotated this credential; sign in again")]
    UnresolvedRotation,
    #[error("{operation}: {cause}")]
    Store {
        operation: CredentialStoreOperation,
        #[serde(with = "as_datum")]
        cause: IoCause,
    },
    #[error("timed out waiting for the credential store; another process may be holding it")]
    LeaseTimedOut,
    #[error("credential preparation timed out before sending a refresh request; retrying is safe")]
    PreparationDeadline,
    #[error("{outcome}: {cause}")]
    Refresh {
        outcome: RefreshOutcome,
        cause: RefreshFailure,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStoreOperation {
    #[error("could not open the credential store lease")]
    OpenLease,
    #[error("could not lock the credential store lease")]
    LockLease,
    #[error("could not read the credential store")]
    Read,
    #[error("the credential rotated, but could not be saved")]
    PersistSuccessor,
    #[error("the credential rotated, but could not be saved")]
    PersistFreshRotation,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case")]
pub enum RefreshOutcome {
    #[error("refresh request was not sent; retrying is safe")]
    NotSubmitted,
    #[error("the issuer rejected the refresh request without rotating the credential")]
    Rejected,
    #[error(
        "could not confirm the refresh; the issuer may have rotated the credential; sign in again"
    )]
    Ambiguous,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RefreshFailure {
    #[error("timed out: {}", ral_core::text::precise_seconds(*.0))]
    TimedOut(Duration),
    #[error("{0}")]
    Service(String),
    /// The issuer says the sign-in no longer holds.
    #[error("{0}")]
    Expired(String),
    #[error("invalid credential refresh response (HTTP {status}): {cause}")]
    Response {
        status: u16,
        #[serde(with = "as_datum")]
        cause: JsonInputFailure,
    },
    #[error("missing token: {0}")]
    MissingToken(RefreshTokenField),
    #[error("empty token: {0}")]
    EmptyToken(RefreshTokenField),
    #[error("invalid expiry: credential lifetime must be positive, got {0} seconds")]
    InvalidExpiry(u64),
    #[error(
        "expiry overflow: credential lifetime of {seconds} seconds overflows the expiry timestamp \
         from {now} seconds since the Unix epoch"
    )]
    ExpiryOverflow { now: u64, seconds: u64 },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case")]
pub enum RefreshTokenField {
    #[error("access token")]
    Access,
    #[error("refresh token")]
    Refresh,
    #[error("id token")]
    Id,
}
impl CredentialFailure {
    fn expired_or_revoked(&self) -> bool {
        matches!(
            self.cause,
            CredentialCause::Refresh {
                cause: RefreshFailure::Expired(_),
                ..
            }
        )
    }

    /// Whether no request went out, so that asking again is safe and may help.
    pub(crate) fn unsent(&self) -> bool {
        matches!(
            self.cause,
            CredentialCause::LeaseTimedOut
                | CredentialCause::PreparationDeadline
                | CredentialCause::Refresh {
                    outcome: RefreshOutcome::NotSubmitted,
                    ..
                }
        )
    }

    pub(crate) fn requires_sign_in(&self) -> bool {
        self.expired_or_revoked()
            || match &self.cause {
                CredentialCause::OwnerPanicked
                | CredentialCause::OwnerStopped
                | CredentialCause::Removed
                | CredentialCause::UnresolvedRotation => true,
                CredentialCause::Refresh { outcome, .. } => *outcome == RefreshOutcome::Ambiguous,
                CredentialCause::Store { .. }
                | CredentialCause::LeaseTimedOut
                | CredentialCause::PreparationDeadline => false,
            }
    }

    pub(crate) fn advice(&self) -> Vec<String> {
        let service = <&str>::from(self.service);
        if self.expired_or_revoked() {
            vec![format!(
                "the {service} login for {:?} has expired or been revoked; use account {:?} on {service} to sign in again",
                self.account, self.account,
            )]
        } else if self.requires_sign_in() {
            vec![format!(
                "use account {:?} on {service} to sign in again",
                self.account,
            )]
        } else {
            Vec::new()
        }
    }
}
