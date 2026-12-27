//! Encode a parent image for in-process and out-of-process children.

use crate::data::json::{JsonDocument, JsonFormat, decode_structural, serialize_structural};
use crate::fact::{DecodeCause, DecodeFailure, ProtocolData, ProtocolFailure, Reason};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{Error, Image, Runtime};

use crate::protocol::Marshalled;

mod read;
pub(crate) use read::Unadmitted;
mod flat;
mod write;

pub(crate) fn write(image: Image, grant: &SpawnGrant) -> Marshalled {
    Marshalled(serialize_structural(&write::flatten(image, grant), JsonFormat::Compact).into())
}

/// Reacquire the grant stack's exclusions in the receiving runtime.
/// The spawn grant is returned unresolved.
///
/// # Errors
/// A decode failure at the refusing path, wrapped as a malformed parent.
pub(crate) fn read(runtime: &Runtime, parent: &Marshalled) -> Result<(Image, SpawnGrant), Error> {
    let decode = || {
        // The raw tree and the document drop recursively inside.
        stacker::grow(read::STACK, || {
            let document = JsonDocument::parse(&parent.0)
                .map_err(|cause| DecodeFailure::new(DecodeCause::JsonSyntax(cause)))?;
            read::nesting(document.root())?;
            let flat = decode_structural::<flat::Flat>(document.root())?;
            read::image(runtime, flat)
        })
    };
    decode().map_err(|cause| {
        Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
            kind: ProtocolData::Parent,
            operation: "child".into(),
            cause,
        })))
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
