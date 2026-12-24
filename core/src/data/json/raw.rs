//! First-order data as it crosses: its tokens in one list, so that no depth of
//! data is a depth of JSON.

use crate::data::byte_encoding::{decode_base64, encode_base64};
use crate::data::datum::{Datum, as_datum};
use crate::data::token::{assemble, one_value};
use crate::data::{FOValue, Finite, Token};
use crate::fact::{DecodeCause, DecodeFailure};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::convert::Infallible;
use std::marker::PhantomData;

/// A token as JSON holds it: bytes in base64, a float as its bits.
type Sent<S = String> = Token<S, String, u64>;

fn sent(value: &FOValue) -> impl Iterator<Item = Sent<&str>> {
    value.tokens().map(|token| {
        let bytes = |bytes: &[u8]| Ok::<_, Infallible>(encode_base64(bytes));
        let Ok(token) = token.try_map(|text| text, bytes, |float| Ok(float.get().to_bits()));
        token
    })
}

/// The tokens of a `T`, not yet known to spell one.
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent, bound = "")]
pub struct RawDatum<T> {
    tokens: Vec<Sent>,
    #[serde(skip)]
    marker: PhantomData<fn() -> T>,
}

impl<T: Datum> RawDatum<T> {
    /// # Errors
    /// The first token out of place, the first malformed leaf at its token,
    /// or `T`'s own refusal.
    pub fn validate(self) -> Result<T, DecodeFailure> {
        one_value(&self.tokens)
            .map_err(|at| DecodeFailure::new(DecodeCause::Token).index(at.into()))?;
        let tokens = (self.tokens.into_iter()).map(|token| {
            token.try_map(
                |text| text,
                |text| decode_base64(&text).map_err(|failure| failure.payload("bytes")),
                |bits| Finite::from_bits(bits).map_err(|failure| failure.payload("float")),
            )
        });
        let value = assemble(tokens).map_err(|(at, failure)| failure.index(at.into()))?;
        T::decode(&value)
    }

    pub fn from_datum(value: T) -> Self {
        let owned = |token: Sent<&str>| {
            let Ok(token) = token.try_map(str::to_owned, Ok::<_, Infallible>, Ok);
            token
        };
        Self {
            tokens: sent(&value.encode()).map(owned).collect(),
            marker: PhantomData,
        }
    }
}

impl Serialize for FOValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(sent(self))
    }
}

impl<'de> Deserialize<'de> for FOValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        as_datum::deserialize(deserializer)
    }
}
