//! OAuth credential and refresh failure facts.

use ral_core::data::datum::as_datum;
use ral_core::fact::{IoCause, JsonInputFailure};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use strum::IntoStaticStr;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialCause {
    OwnerPanicked,
    OwnerStopped,
    Removed,
    UnresolvedRotation,
    Store {
        operation: CredentialStoreOperation,
        #[serde(with = "as_datum")]
        cause: IoCause,
    },
    LeaseTimedOut,
    PreparationDeadline,
    Refresh {
        outcome: RefreshOutcome,
        cause: RefreshFailure,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStoreOperation {
    OpenLease,
    LockLease,
    Read,
    PersistSuccessor,
    PersistFreshRotation,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshOutcome {
    NotSubmitted,
    Rejected,
    Ambiguous,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RefreshFailure {
    TimedOut(Duration),
    Service(String),
    /// The issuer says the sign-in no longer holds.
    Expired(String),
    Response {
        status: u16,
        #[serde(with = "as_datum")]
        cause: JsonInputFailure,
    },
    MissingToken(RefreshTokenField),
    EmptyToken(RefreshTokenField),
    InvalidExpiry(u64),
    ExpiryOverflow {
        now: u64,
        seconds: u64,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshTokenField {
    #[strum(serialize = "access-token")]
    Access,
    #[strum(serialize = "refresh-token")]
    Refresh,
    #[strum(serialize = "id-token")]
    Id,
}
impl CredentialFailure {
    pub(crate) fn describe(&self) -> String {
        format!(
            "{} account {:?}: {}",
            <&str>::from(self.service),
            self.account,
            self.cause.describe()
        )
    }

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

impl CredentialCause {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::OwnerPanicked => "the credential owner panicked; a refresh may have rotated the credential; sign in again".to_owned(),
            Self::OwnerStopped => "the credential owner stopped before reporting; the refresh outcome is unknown; sign in again".to_owned(),
            Self::Removed => "the credential was removed from the store; sign in again".to_owned(),
            Self::UnresolvedRotation => "a previous refresh may have rotated this credential; sign in again".to_owned(),
            Self::Store { operation, cause } => {
                let step = match operation {
                    CredentialStoreOperation::OpenLease => "could not open the credential store lease",
                    CredentialStoreOperation::LockLease => "could not lock the credential store lease",
                    CredentialStoreOperation::Read => "could not read the credential store",
                    CredentialStoreOperation::PersistSuccessor
                    | CredentialStoreOperation::PersistFreshRotation => {
                        "the credential rotated, but could not be saved"
                    }
                };
                format!("{step}: {cause}")
            }
            Self::LeaseTimedOut => "timed out waiting for the credential store; another process may be holding it".to_owned(),
            Self::PreparationDeadline => "credential preparation timed out before sending a refresh request; retrying is safe".to_owned(),
            Self::Refresh { outcome, cause } => {
                let outcome = match outcome {
                    RefreshOutcome::NotSubmitted => "refresh request was not sent; retrying is safe",
                    RefreshOutcome::Rejected => {
                        "the issuer rejected the refresh request without rotating the credential"
                    }
                    RefreshOutcome::Ambiguous => {
                        "could not confirm the refresh; the issuer may have rotated the credential; sign in again"
                    }
                };
                format!("{outcome}: {}", cause.describe())
            }
        }
    }
}

impl RefreshFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::TimedOut(value) => {
                format!("timed out: {}", ral_core::text::precise_seconds(*value))
            }
            Self::Service(value) | Self::Expired(value) => value.clone(),
            Self::Response { status, cause } => {
                format!("invalid credential refresh response (HTTP {status}): {cause}")
            }
            Self::MissingToken(value) => format!("missing token: {}", value.describe()),
            Self::EmptyToken(value) => format!("empty token: {}", value.describe()),
            Self::InvalidExpiry(seconds) => {
                format!(
                    "invalid expiry: credential lifetime must be positive, got {seconds} seconds"
                )
            }
            Self::ExpiryOverflow { now, seconds } => format!(
                "expiry overflow: credential lifetime of {seconds} seconds overflows the expiry timestamp from {now} seconds since the Unix epoch"
            ),
        }
    }
}

impl RefreshTokenField {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}
