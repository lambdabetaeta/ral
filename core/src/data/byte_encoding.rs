use base64::Engine as _;
use base64::display::Base64Display;
use base64::engine::general_purpose::STANDARD;
use serde::de::{Error, Visitor};
use serde::{Deserializer, Serializer};
use std::fmt;

pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    if serializer.is_human_readable() {
        serializer.collect_str(&Base64Display::new(bytes, &STANDARD))
    } else {
        serializer.serialize_bytes(bytes)
    }
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    if deserializer.is_human_readable() {
        deserializer.deserialize_str(ByteVisitor)
    } else {
        deserializer.deserialize_byte_buf(ByteVisitor)
    }
}

pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub(crate) fn decode_base64(text: &str) -> Result<Vec<u8>, crate::fact::DecodeFailure> {
    use crate::fact::{Base64Failure, Count, DecodeCause, DecodeFailure};
    STANDARD.decode(text).map_err(|error| {
        let cause = match error {
            base64::DecodeError::InvalidByte(index, byte) => Base64Failure::InvalidByte {
                index: Count::from(index),
                byte,
            },
            base64::DecodeError::InvalidLength(length) => {
                Base64Failure::InvalidLength(Count::from(length))
            }
            base64::DecodeError::InvalidLastSymbol {
                offset,
                symbol,
                symbol_value: _,
            } => Base64Failure::InvalidLastSymbol {
                index: Count::from(offset),
                byte: symbol,
            },
            base64::DecodeError::InvalidPadding => Base64Failure::InvalidPadding,
        };
        DecodeFailure::new(DecodeCause::Base64(cause))
    })
}

struct ByteVisitor;

impl Visitor<'_> for ByteVisitor {
    type Value = Vec<u8>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a base64 byte string")
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
        decode_base64(value)
            .map_err(|error| E::custom(format!("invalid base64 byte string: {error}")))
    }

    fn visit_bytes<E: Error>(self, value: &[u8]) -> Result<Self::Value, E> {
        Ok(value.to_vec())
    }

    fn visit_byte_buf<E: Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use crate::data::FOValue;

    /// Serde carries as its text what the JSON walk refuses.
    #[test]
    fn serde_refuses_the_bytes_the_walk_refuses() {
        for json in [
            r#"{"bytes":{"value":[0,128,255]}}"#,
            r#"{"bytes":{"value":"??"}}"#,
        ] {
            let Err(crate::fact::JsonInputFailure::Decode(failure)) =
                crate::data::json::from_datum_slice::<FOValue>(json.as_bytes())
            else {
                panic!("{json} is refused as data")
            };
            let error = serde_json::from_str::<FOValue>(json).unwrap_err();
            assert!(error.to_string().starts_with(&failure.to_string()));
        }
    }
}
