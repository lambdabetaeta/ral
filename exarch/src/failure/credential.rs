//! OAuth credential and refresh failure facts.

use super::provider::{ReqwestFailure, ServiceCause, ServiceFailure};
use ral_core::fact::{Count, IoCause, JsonInputFailure};
use ral_core::{label, record, variant};
use std::time::Duration;
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialFailure {
    pub account: String,
    pub service: CredentialService,
    pub cause: CredentialCause,
}
record!(CredentialFailure {
    account: "account",
    service: "service",
    cause: "cause"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum CredentialService {
    Chatgpt,
    Codex,
    Grok,
}
label!(CredentialService);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialCause {
    OwnerPanicked,
    OwnerStopped,
    Removed,
    UnresolvedRotation,
    Store {
        operation: CredentialStoreOperation,
        cause: IoCause,
    },
    LeaseTimedOut,
    PreparationDeadline,
    Refresh {
        outcome: RefreshOutcome,
        cause: RefreshFailure,
    },
}
variant!(CredentialCause {
    OwnerPanicked: "owner-panicked",
    OwnerStopped: "owner-stopped",
    Removed: "removed",
    UnresolvedRotation: "unresolved-rotation",
    Store { operation: "operation", cause: "cause" }: "store",
    LeaseTimedOut: "lease-timed-out",
    PreparationDeadline: "preparation-deadline",
    Refresh { outcome: "outcome", cause: "cause" }: "refresh",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum CredentialStoreOperation {
    OpenLease,
    LockLease,
    Read,
    PersistSuccessor,
    PersistFreshRotation,
}
label!(CredentialStoreOperation);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RefreshOutcome {
    NotSubmitted,
    Rejected,
    Ambiguous,
}
label!(RefreshOutcome);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshFailure {
    TimedOut(Duration),
    Service(ServiceFailure),
    Response {
        status: u32,
        cause: JsonInputFailure,
    },
    MissingToken(RefreshTokenField),
    EmptyToken(RefreshTokenField),
    InvalidExpiry(Count),
    ExpiryOverflow {
        now: Count,
        seconds: Count,
    },
}
variant!(RefreshFailure {
    TimedOut(Duration): "timed-out",
    Service(ServiceFailure): "service",
    Response { status: "status", cause: "cause" }: "response",
    MissingToken(RefreshTokenField): "missing-token",
    EmptyToken(RefreshTokenField): "empty-token",
    InvalidExpiry(Count): "invalid-expiry",
    ExpiryOverflow { now: "now", seconds: "seconds" }: "expiry-overflow",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
pub enum RefreshTokenField {
    #[strum(serialize = "access-token")]
    Access,
    #[strum(serialize = "refresh-token")]
    Refresh,
    #[strum(serialize = "id-token")]
    Id,
}
label!(RefreshTokenField);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshServiceResponse {
    pub status: u32,
    pub body: RefreshResponseBody,
}
record!(RefreshServiceResponse {
    status: "status",
    body: "body"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshResponseBody {
    Detail {
        code: Option<String>,
        detail: RefreshResponseDetail,
    },
    ReadFailed(ReqwestFailure),
}
variant!(RefreshResponseBody {
    Detail { code: "code", detail: "detail" }: "detail",
    ReadFailed(ReqwestFailure): "read-failed",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshResponseDetail {
    /// Sanitized response prefix, at most 200 characters, with no appended ellipsis.
    Text {
        preview: String,
        truncated: bool,
    },
    Html,
    Empty,
}
variant!(RefreshResponseDetail {
    Text { preview: "preview", truncated: "truncated" }: "text",
    Html: "html",
    Empty: "empty",
});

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
            &self.cause,
            CredentialCause::Refresh {
                cause: RefreshFailure::Service(service),
                ..
            } if matches!(
                service.cause.as_ref(),
                ServiceCause::RefreshResponse(response) if response.expired_or_revoked()
            )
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
                format!("{step}: {}", cause.describe())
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
            Self::Service(value) => value.describe(),
            Self::Response { status, cause } => format!(
                "invalid credential refresh response (HTTP {status}): {}",
                cause.describe()
            ),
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

impl RefreshServiceResponse {
    pub(crate) fn describe(&self) -> String {
        format!(
            "credential refresh returned HTTP {}: {}",
            self.status,
            self.body.describe()
        )
    }

    pub(crate) fn expired_or_revoked(&self) -> bool {
        self.status == 401
            || match &self.body {
                RefreshResponseBody::Detail { code, .. } => code.as_deref().is_some_and(|code| {
                    matches!(
                        code,
                        "invalid_grant"
                            | "invalid_refresh_token"
                            | "token_expired"
                            | "refresh_token_expired"
                            | "refresh_token_invalidated"
                            | "refresh_token_reused"
                    )
                }),
                RefreshResponseBody::ReadFailed(_) => false,
            }
    }
}

impl RefreshResponseBody {
    fn describe(&self) -> String {
        match self {
            Self::Detail { code, detail } => match code {
                Some(code) => format!("{} (code {code:?})", detail.describe()),
                None => detail.describe(),
            },
            Self::ReadFailed(value) => format!("could not read the response: {}", value.describe()),
        }
    }
}

impl RefreshResponseDetail {
    fn describe(&self) -> String {
        match self {
            Self::Text { preview, truncated } => {
                format!("{preview}{}", if *truncated { "…" } else { "" })
            }
            Self::Html => "HTML response".into(),
            Self::Empty => "empty response".into(),
        }
    }
}
