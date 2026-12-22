//! Typed JSON boundaries: syntax, structural representation, then validation.

mod de;
mod raw;
mod syntax;
pub mod user;
pub mod write;

pub use de::decode_structural;
pub(crate) use raw::{RawDatum, RawFOValue};
pub use syntax::{JsonDocument, JsonRef};
pub use write::write;

use super::datum::Datum;
use crate::fact::{DecodeFailure, JsonEncodeFailure, JsonInputFailure};
use serde::Serialize;
use serde_json::ser::CompactFormatter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonFormat {
    Compact,
    Pretty,
}

pub trait JsonDecode: Sized {
    /// # Errors
    /// Returns a structural or semantic failure with its logical path.
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure>;
}

pub trait JsonEncode {
    /// # Errors
    /// Returns a typed refusal for a value the JSON schema cannot represent.
    fn encode_json(&self, format: JsonFormat) -> Result<Vec<u8>, JsonEncodeFailure>;
}

/// # Errors
/// Returns JSON syntax, structural or semantic validation failures.
pub fn from_slice<T: JsonDecode>(bytes: &[u8]) -> Result<T, JsonInputFailure> {
    let document = JsonDocument::parse(bytes).map_err(JsonInputFailure::Syntax)?;
    T::decode_json(document.root()).map_err(JsonInputFailure::Decode)
}

/// # Errors
/// Returns the schema's typed JSON encoding refusal.
pub fn to_vec<T: JsonEncode + ?Sized>(value: &T) -> Result<Vec<u8>, JsonEncodeFailure> {
    value.encode_json(JsonFormat::Compact)
}

/// # Errors
/// Returns the schema's typed JSON encoding refusal.
pub fn to_vec_pretty<T: JsonEncode + ?Sized>(value: &T) -> Result<Vec<u8>, JsonEncodeFailure> {
    value.encode_json(JsonFormat::Pretty)
}

/// # Errors
/// Returns syntax, malformed-node or canonical `Datum` validation failures.
pub fn from_datum_slice<T: Datum>(bytes: &[u8]) -> Result<T, JsonInputFailure> {
    let document = JsonDocument::parse(bytes).map_err(JsonInputFailure::Syntax)?;
    let value = raw::walk(document.root()).map_err(JsonInputFailure::Decode)?;
    T::decode(&value).map_err(JsonInputFailure::Decode)
}

/// `value` as its first-order encoding in the transport spelling.
pub fn to_datum_vec<T: Datum>(value: T) -> Vec<u8> {
    write(
        &value.encode(),
        CompactFormatter,
        write::JsonDialect::Transport,
    )
    .into_bytes()
}

/// A type read and written by its serde. Its `Serialize` must be total: a
/// non-UTF-8 `PathBuf`, or a map with non-string keys, panics the encoder.
#[derive(Debug, PartialEq, Eq)]
pub struct Structural<T>(pub T);

impl<T: serde::de::DeserializeOwned> JsonDecode for Structural<T> {
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        decode_structural(value).map(Self)
    }
}

impl<T: Serialize> JsonEncode for Structural<T> {
    fn encode_json(&self, format: JsonFormat) -> Result<Vec<u8>, JsonEncodeFailure> {
        Ok(serialize_structural(&self.0, format))
    }
}

/// `value` as its serde writes it, at any depth of data.
///
/// # Panics
/// If `T`'s `Serialize` is not total.
pub fn serialize_structural<T: Serialize + ?Sized>(value: &T, format: JsonFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    match format {
        JsonFormat::Compact => {
            let mut serializer = serde_json::Serializer::new(&mut bytes);
            value
                .serialize(serde_stacker::Serializer::new(&mut serializer))
                .expect("a structural Serialize is total");
        }
        JsonFormat::Pretty => {
            let mut serializer = serde_json::Serializer::pretty(&mut bytes);
            value
                .serialize(serde_stacker::Serializer::new(&mut serializer))
                .expect("a structural Serialize is total");
        }
    }
    bytes
}

/// Stack growth for recursive conversion, independent of compiler stacks.
pub(crate) fn on_json_stack<T>(f: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, f)
}

#[cfg(test)]
mod tests;
