//! Decode runtime values and UTF-8 arguments.

use super::{Break, Error, ListRef, MapRef, Value, View};
use crate::data::{FOValue, datum::Datum};
use crate::environ::EnvVars;
use crate::fact::{
    CodecFailure, Expected, IntOrFloat, InvalidCause, InvalidFailure, InvariantFailure, Number,
    NumberFault, Projection, Reason, Utf8Subject, ValueShape,
};
use crate::shell::concurrency::HandleInner;
use crate::ty::Kind;
use std::num::IntErrorKind;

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

    /// The integer that a number is, or that text spells: what `int` reads.
    ///
    /// # Errors
    /// `self` is no integer and spells none.
    pub(crate) fn read_int(&self, ctx: &str) -> Result<i64, Error> {
        let cause = match self.view() {
            View::Int(n) => return Ok(n),
            View::Float(f) if f.get().fract() == 0.0 => match f.to_i64() {
                Some(n) => return Ok(n),
                None => InvalidCause::IntegerRange(f),
            },
            View::Float(f) => InvalidCause::NonIntegral(f),
            View::String(s) => match s.trim().parse::<i64>() {
                Ok(n) => return Ok(n),
                Err(error) => InvalidCause::Number {
                    text: s.to_string(),
                    target: IntOrFloat::Int,
                    why: match error.kind() {
                        IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => {
                            NumberFault::OutOfRange
                        }
                        _ => NumberFault::Syntax,
                    },
                },
            },
            _ => return Err(self.expected(ctx, Kind::Numeric)),
        };
        Err(Error::invalid(ctx, cause))
    }

    /// The `Int` that `self`, a status that a script gives, stands for.
    ///
    /// # Errors
    /// As [`Self::read_int`].
    pub(crate) fn status(&self, ctx: &str) -> Result<Self, Error> {
        self.read_int(ctx)
            .map(Self::int)
            .map_err(|error| error.with_hint("a status is a whole number, as in `exit 1`"))
    }

    /// The `Int` that `self` is, from `minimum` to `maximum`, as a `T`.
    ///
    /// # Errors
    /// `self` is no `Int`, or is outside those bounds or `T`'s.
    pub fn expect_in<T: TryFrom<i64>>(
        &self,
        ctx: &str,
        minimum: i64,
        maximum: i64,
    ) -> Result<T, Error> {
        let n = self.expect_int(ctx)?;
        let within = (minimum..=maximum)
            .contains(&n)
            .then(|| T::try_from(n).ok());
        within.flatten().ok_or_else(|| {
            let cause = InvalidCause::Range {
                value: Number::Int(n),
                minimum: Number::Int(minimum),
                maximum: Number::Int(maximum),
            };
            Error::invalid(ctx, cause)
        })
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

    /// The `T` that `self` spells, for `operation`.
    ///
    /// # Errors
    /// `self` holds a block or a handle, or spells no `T`.
    pub(crate) fn read<T: Datum>(&self, operation: &str) -> Result<T, Error> {
        let data = FOValue::try_from(self)
            .map_err(|cause| Error::invalid(operation, InvalidCause::NonData(cause)))?;
        T::decode(&data).map_err(|failure| {
            Error::new(Reason::Invalid(Box::new(InvalidFailure::decoding(
                operation.into(),
                failure,
            ))))
        })
    }

    /// Read an `env` field from a `within` or rc record.
    ///
    /// # Errors
    /// The value is not an environment map; the error starts at `env`.
    pub fn read_env(&self, operation: &str) -> Result<EnvVars, Error> {
        self.read(operation)
            .map_err(|error| error.at(Projection::Field("env".into())))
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
        Error::invalid(
            operation,
            InvalidCause::Codec(CodecFailure::Utf8 {
                subject,
                cause: error.utf8_error().into(),
            }),
        )
        .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::Utf8Failure;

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
