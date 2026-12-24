//! Which platforms' rules a grant's raw payload is live on, and why one is
//! refused on every platform.

use super::head::{HeadKind, parse_bytes};
use crate::data::datum::Datum;
use crate::path::PathRules;

/// Which platforms' rules admit a raw `absolute` payload as a live grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EligibleOn {
    Posix,
    Windows,
    Both,
}

impl EligibleOn {
    pub(crate) fn admits(self, rules: PathRules) -> bool {
        match rules {
            PathRules::Posix => matches!(self, Self::Posix | Self::Both),
            PathRules::Windows => matches!(self, Self::Windows | Self::Both),
        }
    }
}

/// Why a raw `absolute` payload is refused on every platform; its words follow the payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, thiserror::Error)]
pub enum AbsolutePathRefusal {
    #[error(
        "is no well-formed UNC or verbatim path; a UNC path needs a server and a share, as in '\\\\server\\share\\x'; a verbatim path is '\\\\?\\C:\\x' or '\\\\?\\UNC\\server\\share\\x'.  A '?' is no server name, '.' and '..' are neither a server nor a share name, and device paths are not accepted"
    )]
    Malformed,
    #[error(
        "opens with two different separators, which Windows reads as a UNC or device path and POSIX does not"
    )]
    MixedHead,
    #[error("is an NT object-manager path")]
    NtObject,
    #[error("names no drive")]
    Driveless,
    #[error("is drive-relative")]
    DriveRelative,
    /// Relative on both platforms, or a native path absolute only on the other platform.
    #[error("is not an absolute path")]
    ForeignOrRelative,
}

/// Classify a raw `absolute` payload from one [`parse_bytes`] call under
/// Windows rules into the platforms it is live on or the refusal it raises.
pub(crate) fn grant_eligibility(raw: &str) -> Result<EligibleOn, AbsolutePathRefusal> {
    let parsed = parse_bytes(raw.as_bytes(), PathRules::Windows);
    match parsed.kind {
        HeadKind::Posix => Ok(EligibleOn::Posix),
        HeadKind::Unc { .. }
            if parsed.spelling.namespace.is_none() && parsed.spelling.opens_with_slash =>
        {
            Ok(EligibleOn::Both)
        }
        HeadKind::Drive { .. } | HeadKind::Unc { .. } => Ok(EligibleOn::Windows),
        _ if parsed.is_mixed_head() => Err(AbsolutePathRefusal::MixedHead),
        HeadKind::Device | HeadKind::Malformed => Err(AbsolutePathRefusal::Malformed),
        _ if parsed.is_nt_object() => Err(AbsolutePathRefusal::NtObject),
        HeadKind::Driveless => Err(AbsolutePathRefusal::Driveless),
        HeadKind::DriveRelative { .. } => Err(AbsolutePathRefusal::DriveRelative),
        HeadKind::Relative => Err(AbsolutePathRefusal::ForeignOrRelative),
    }
}

/// Why a relative `subpath` payload is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum RelativeSubpathRefusal {
    Empty,
    Drive,
    MixedHead,
    Rooted,
    NtObject,
    Driveless,
}

/// Classify a relative `subpath` payload, judged under Windows rules so a
/// profile fails alike on every platform.
pub(crate) fn classify_subpath(s: &str) -> Result<(), RelativeSubpathRefusal> {
    let parsed = parse_bytes(s.as_bytes(), PathRules::Windows);
    match parsed.kind {
        HeadKind::Relative if s.is_empty() => Err(RelativeSubpathRefusal::Empty),
        HeadKind::Relative => Ok(()),
        _ if parsed.has_drive() => Err(RelativeSubpathRefusal::Drive),
        _ if parsed.is_mixed_head() => Err(RelativeSubpathRefusal::MixedHead),
        _ if parsed.spelling.opens_with_slash => Err(RelativeSubpathRefusal::Rooted),
        _ if parsed.is_nt_object() => Err(RelativeSubpathRefusal::NtObject),
        _ => Err(RelativeSubpathRefusal::Driveless),
    }
}
