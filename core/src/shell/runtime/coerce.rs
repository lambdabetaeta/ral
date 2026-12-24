//! Decode runtime values and UTF-8 arguments.

use super::{Break, Error, ListRef, MapRef, Value, View};
use crate::data::{FOValue, datum::Datum};
use crate::environ::EnvVars;
use crate::fact::{
    CodecFailure, Expected, InvalidCause, InvalidFailure, InvariantFailure, Projection, Reason,
    Utf8Failure, Utf8Subject, ValueShape,
};
use crate::shell::concurrency::HandleInner;

impl Value {
    /// The refusal of a value that no typed program brings here.
    pub fn expected(&self, operation: &str, expected: impl Into<Expected>) -> Error {
        Error::new(Reason::Invariant(Box::new(InvariantFailure::IllTyped {
            operation: operation.into(),
            expected: expected.into(),
            found: self.found(),
        })))
    }

    /// Borrow a `String` argument without copying it.
    ///
    /// # Errors
    /// `self` is not a `String`.
    pub fn as_str(&self, ctx: &str) -> Result<&str, Error> {
        match self.view() {
            View::String(s) => Ok(s.as_str()),
            _ => Err(self.expected(ctx, ValueShape::String)),
        }
    }

    /// # Errors
    /// `self` is not an `Int`.
    pub fn expect_int(&self, ctx: &str) -> Result<i64, Error> {
        match self.view() {
            View::Int(n) => Ok(n),
            _ => Err(self.expected(ctx, ValueShape::Int)),
        }
    }

    /// # Errors
    /// `self` is not `Bytes`.
    pub(crate) fn as_bytes(&self, ctx: &str) -> Result<&[u8], Error> {
        match self.view() {
            View::Bytes(b) => Ok(b),
            _ => Err(self.expected(ctx, ValueShape::Bytes)),
        }
    }

    /// # Errors
    /// `self` is not a `Handle`.
    pub(crate) fn expect_handle(&self, ctx: &str) -> Result<&HandleInner, Error> {
        match self.view() {
            View::Handle(h) => h.live(),
            _ => Err(self.expected(ctx, ValueShape::Handle)),
        }
    }

    /// # Errors
    /// `self` is not a `List`.
    pub fn as_list(&self, ctx: &str) -> Result<ListRef<'_>, Error> {
        match self.view() {
            View::List(items) => Ok(items),
            _ => Err(self.expected(ctx, ValueShape::List)),
        }
    }

    /// # Errors
    /// `self` is not a `Map`.
    pub fn as_map(&self, ctx: &str) -> Result<MapRef<'_>, Error> {
        match self.view() {
            View::Map(m) => Ok(m),
            _ => Err(self.expected(ctx, ValueShape::Map)),
        }
    }

    /// # Errors
    /// `self` is not a block.
    pub(crate) fn expect_block(&self, ctx: &str) -> Result<(), Error> {
        if matches!(self.view(), View::Thunk { .. } | View::Builtin(_)) {
            Ok(())
        } else {
            Err(self.expected(ctx, ValueShape::Block))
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

    #[test]
    fn strict_utf8_says_where_a_sequence_is_invalid_or_cut() {
        for (bytes, length) in [(*b"a\xff", Some(1usize.into())), (*b"a\xc3", None)] {
            let Err(Break::Error(error)) =
                decode_utf8_strict(bytes.into(), "decode", Utf8Subject::Input)
            else {
                panic!("invalid UTF-8")
            };
            let failure = CodecFailure::Utf8 {
                subject: Utf8Subject::Input,
                cause: Utf8Failure {
                    valid_up_to: 1usize.into(),
                    error_len: length,
                },
            };
            let refusal = Error::invalid("decode", InvalidCause::Codec(failure));
            assert_eq!(error.reason, refusal.reason);
        }
    }
}
