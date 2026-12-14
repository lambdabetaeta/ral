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
    use crate::fact::{
        Base64Failure, Base64FailureInvalidByte, Base64FailureInvalidLastSymbol,
        Base64FailureInvalidLength, Count, DecodeCause, DecodeFailure,
    };
    STANDARD.decode(text).map_err(|error| {
        let cause = match error {
            base64::DecodeError::InvalidByte(index, byte) => {
                Base64Failure::InvalidByte(Base64FailureInvalidByte {
                    index: Count::from(index),
                    byte,
                })
            }
            base64::DecodeError::InvalidLength(length) => {
                Base64Failure::InvalidLength(Base64FailureInvalidLength {
                    length: Count::from(length),
                })
            }
            base64::DecodeError::InvalidLastSymbol {
                offset,
                symbol,
                symbol_value: _,
            } => Base64Failure::InvalidLastSymbol(Base64FailureInvalidLastSymbol {
                index: Count::from(offset),
                byte: symbol,
            }),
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
    use crate::fact::{DecodeCause, JsonInputFailure, JsonShape, JsonShapeFailure};

    #[test]
    fn json_bytes_are_lossless_and_compact() {
        for bytes in [vec![], (0..=255).cycle().take(4096).collect()] {
            let encoded_len = bytes.len().div_ceil(3) * 4;
            let value: FOValue = FOValue::Bytes { value: bytes };
            let json = serde_json::to_string(&value).unwrap();
            assert_eq!(serde_json::from_str::<FOValue>(&json).unwrap(), value);
            assert!(json.starts_with(r#"{"bytes":{"value":""#));
            let wrapper_len = r#"{"bytes":{"value":""}}"#.len();
            assert_eq!(json.len(), encoded_len + wrapper_len);
        }
    }

    /// The walk's refusal of `json`, which serde carries as its text.
    fn refusal(json: &str) -> DecodeCause {
        let Err(JsonInputFailure::Decode(failure)) =
            crate::data::json::from_slice::<FOValue>(json.as_bytes())
        else {
            panic!("{json} is refused as data")
        };
        let error = serde_json::from_str::<FOValue>(json).unwrap_err();
        assert!(error.to_string().starts_with(&failure.to_string()));
        *failure.cause
    }

    #[test]
    fn json_byte_arrays_are_refused() {
        assert!(matches!(
            refusal(r#"{"bytes":{"value":[0,128,255]}}"#),
            DecodeCause::JsonShape(JsonShapeFailure {
                found: JsonShape::Array,
                ..
            })
        ));
    }

    #[test]
    fn malformed_base64_is_refused() {
        assert!(matches!(
            refusal(r#"{"bytes":{"value":"??"}}"#),
            DecodeCause::Base64(_)
        ));
    }

    #[test]
    fn decode_base64_retains_noncanonical_final_symbol() {
        use crate::fact::{Base64Failure, Base64FailureInvalidLastSymbol, Count, DecodeFailure};

        assert_eq!(
            super::decode_base64("Zh=="),
            Err(DecodeFailure::new(DecodeCause::Base64(
                Base64Failure::InvalidLastSymbol(Base64FailureInvalidLastSymbol {
                    index: Count::from_u64(1),
                    byte: b'h',
                })
            )))
        );
    }
}
