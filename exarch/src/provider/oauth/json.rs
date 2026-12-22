//! Structural OAuth DTOs; token validation runs after decoding.

use super::{RawStore, RefreshResponse};
use ral_core::data::json::{
    JsonDecode, JsonEncode, JsonFormat, JsonRef, decode_structural, serialize_structural,
};
use ral_core::fact::{DecodeFailure, JsonEncodeFailure};

impl JsonDecode for RawStore {
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        decode_structural(value)
    }
}

impl JsonEncode for RawStore {
    fn encode_json(&self, format: JsonFormat) -> Result<Vec<u8>, JsonEncodeFailure> {
        Ok(serialize_structural(self, format))
    }
}

impl JsonDecode for RefreshResponse {
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        decode_structural(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::data::json::from_slice;
    use ral_core::fact::{DecodeCause, JsonInputFailure, Projection};

    fn refused<T: JsonDecode>(input: &str) -> DecodeFailure {
        match from_slice::<T>(input.as_bytes()) {
            Err(JsonInputFailure::Decode(failure)) => failure,
            _ => panic!("{input} is a structural failure"),
        }
    }

    #[test]
    fn a_structural_failure_names_its_field_and_never_a_secret() {
        let one = refused::<RefreshResponse>("{}");
        assert_eq!(*one.cause, DecodeCause::MissingField("access_token".into()));
        let twice = refused::<RefreshResponse>(r#"{"access_token":"a","access_token":"b"}"#);
        let duplicate = DecodeCause::DuplicateField("access_token".into());
        assert_eq!(*twice.cause, duplicate);

        let shape = refused::<RefreshResponse>(r#"{"access_token":{"secret":"hidden"}}"#);
        assert_eq!(shape.path, [Projection::Field("access_token".into())]);
        assert!(!shape.describe().contains("hidden"));
        let nested = refused::<RawStore>(
            r#"{"accounts":{"a":{"service":"xai-grok","issued":"id","access_token":false}}}"#,
        );
        let path = ["accounts", "a", "access_token"];
        assert_eq!(nested.path, path.map(|key| Projection::Field(key.into())));
        assert!(matches!(*nested.cause, DecodeCause::JsonShape { .. }));
    }
}
