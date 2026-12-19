//! Decode runtime values and UTF-8 arguments.

use super::{Break, Error, ListRef, MapRef, Value, View};
use crate::data::{FOValue, datum::Datum};
use crate::environ::EnvVars;
use crate::fact::{
    CodecFailure, DecodeCause, Expected, InvalidCause, InvalidFailure, Projection, Reason,
    Utf8Failure, Utf8Subject, ValueShape,
};
use crate::shell::concurrency::HandleInner;

impl Value {
    pub fn expected(&self, operation: &str, expected: Expected) -> Error {
        Error::invalid(
            operation,
            DecodeCause::Shape {
                expected,
                found: self.found(),
            },
        )
    }

    /// Borrow a `String` argument without copying it.
    ///
    /// # Errors
    /// `self` is not a `String`.
    pub fn as_str(&self, ctx: &str) -> Result<&str, Error> {
        match self.view() {
            View::String(s) => Ok(s.as_str()),
            _ => Err(self.expected(ctx, Expected::Shape(ValueShape::String))),
        }
    }

    /// # Errors
    /// `self` is not `Bytes`.
    pub(crate) fn as_bytes(&self, ctx: &str) -> Result<&[u8], Error> {
        match self.view() {
            View::Bytes(b) => Ok(b),
            _ => Err(self.expected(ctx, Expected::Shape(ValueShape::Bytes))),
        }
    }

    /// # Errors
    /// `self` is not a `Handle`.
    pub(crate) fn expect_handle(&self, ctx: &str) -> Result<&HandleInner, Error> {
        match self.view() {
            View::Handle(h) => h.live(),
            _ => Err(self.expected(ctx, Expected::Shape(ValueShape::Handle))),
        }
    }

    /// # Errors
    /// `self` is not a `List`.
    pub fn as_list(&self, ctx: &str) -> Result<ListRef<'_>, Error> {
        match self.view() {
            View::List(items) => Ok(items),
            _ => Err(self.expected(ctx, Expected::Shape(ValueShape::List))),
        }
    }

    /// # Errors
    /// `self` is not a `Map`.
    pub fn as_map(&self, ctx: &str) -> Result<MapRef<'_>, Error> {
        match self.view() {
            View::Map(m) => Ok(m),
            _ => Err(self.expected(ctx, Expected::Shape(ValueShape::Map))),
        }
    }

    /// # Errors
    /// `self` is not a block.
    pub(crate) fn expect_block(&self, ctx: &str) -> Result<(), Error> {
        if matches!(self.view(), View::Thunk { .. } | View::Builtin(_)) {
            Ok(())
        } else {
            Err(self.expected(ctx, Expected::Shape(ValueShape::Block)))
        }
    }

    /// Read an `env` field from a `within` or rc record.
    ///
    /// # Errors
    /// The value is not an environment map; the error starts at `env`.
    pub fn read_env(&self, operation: &str) -> Result<EnvVars, Error> {
        let data = FOValue::try_from(self).map_err(|cause| {
            Error::invalid(operation, InvalidCause::NonData(cause))
                .at(Projection::Field("env".into()))
        })?;
        EnvVars::decode(&data).map_err(|failure| {
            Error::new(Reason::Invalid(Box::new(InvalidFailure::decoding(
                operation.into(),
                failure.field("env"),
            ))))
        })
    }
}

/// # Errors
/// `bytes` is not valid UTF-8.
pub(crate) fn decode_utf8_strict(
    bytes: Vec<u8>,
    operation: &str,
    subject: Utf8Subject,
) -> Result<String, Break> {
    String::from_utf8(bytes).map_err(|error| {
        let cause = error.utf8_error();
        Error::invalid(
            operation,
            InvalidCause::Codec(CodecFailure::Utf8 {
                subject,
                cause: Utf8Failure {
                    valid_up_to: cause.valid_up_to().into(),
                    error_len: cause.error_len().map(Into::into),
                },
            }),
        )
        .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::{Count, Found};

    #[test]
    fn coercions_keep_typed_expectations_and_bounded_previews() {
        let value = Value::string("é".repeat(25));
        let error = value.as_list("map").unwrap_err();
        let Reason::Invalid(failure) = error.reason else {
            panic!("invalid input")
        };
        assert_eq!(failure.operation, "map");
        assert_eq!(
            failure.detail.cause,
            InvalidCause::Decode(DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::List),
                found: value.found(),
            })
        );
        assert_eq!(
            value.found(),
            Found::Text(crate::fact::TextPreview::new(&"é".repeat(25)))
        );
    }

    #[test]
    fn strict_utf8_retains_subject_offsets_and_incomplete_sequences() {
        for (bytes, subject, length) in [
            (
                vec![b'a', 0xff],
                Utf8Subject::Input,
                Some(Count::from(1usize)),
            ),
            (vec![b'a', 0xc3], Utf8Subject::CapturedOutput, None),
        ] {
            let Err(Break::Error(error)) = decode_utf8_strict(bytes, "decode", subject.clone())
            else {
                panic!("invalid UTF-8")
            };
            let Reason::Invalid(failure) = error.reason else {
                panic!("invalid input")
            };
            assert_eq!(
                failure.detail.cause,
                InvalidCause::Codec(CodecFailure::Utf8 {
                    subject,
                    cause: Utf8Failure {
                        valid_up_to: Count::from(1usize),
                        error_len: length,
                    },
                })
            );
        }
    }
}
