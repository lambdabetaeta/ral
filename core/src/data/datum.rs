//! Typed codecs for first-order data.

use crate::data::{FOValue, Finite, Payload};
use crate::fact::{
    Count, CountRule, DecodeCause, DecodeFailure, DecodeIntegerTarget, Expected, Found, ValueShape,
};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU8;
use std::sync::Arc;
use std::time::Duration;

#[doc(hidden)]
pub use strum;

pub trait Datum: Sized {
    fn encode(self) -> FOValue;

    /// # Errors
    /// The rejected shape, value or domain constraint, with its data path.
    fn decode(v: &FOValue) -> Result<Self, DecodeFailure>;
}

fn expected(shape: ValueShape, v: &FOValue) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::Shape {
        expected: Expected::Shape(shape),
        found: Found::of(v),
    })
}

fn integer_range(value: i64, target: DecodeIntegerTarget) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::IntegerRange { value, target })
}

/// A tagged value; `Unit` is represented by an absent payload.
pub fn tag(label: &str, payload: Option<FOValue>) -> FOValue {
    FOValue::Variant {
        label: label.into(),
        payload: payload
            .filter(|p| !matches!(p, FOValue::Unit))
            .map(Payload::from),
    }
}

/// A variant's label and payload, a `Unit` payload read as absent; `None` for anything else.
pub fn untag(v: &FOValue) -> Option<(&str, Option<&FOValue>)> {
    match v {
        FOValue::Variant { label, payload } => Some((
            label,
            payload.as_deref().filter(|p| !matches!(p, FOValue::Unit)),
        )),
        _ => None,
    }
}

/// A variant's label and payload, as [`untag`] reads them.
///
/// # Errors
/// A value that is no variant: a shape error offering `tags`.
pub fn tagged<'a>(
    v: &'a FOValue,
    tags: &[impl AsRef<str>],
) -> Result<(&'a str, Option<&'a FOValue>), DecodeFailure> {
    untag(v).ok_or_else(|| {
        DecodeFailure::new(DecodeCause::Shape {
            expected: Expected::Tags(tags.iter().map(|tag| tag.as_ref().into()).collect()),
            found: Found::of(v),
        })
    })
}

/// The refusal of a label that is none of `tags`.
pub fn unknown_tag(tag: &str, tags: &[impl AsRef<str>]) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::UnknownTag {
        tag: tag.into(),
        offered: tags.iter().map(|tag| tag.as_ref().into()).collect(),
    })
}

/// A tag that carries nothing.
///
/// # Errors
/// An unexpected payload.
pub fn bare(tag: &str, payload: Option<&FOValue>) -> Result<(), DecodeFailure> {
    payload.map_or(Ok(()), |found| {
        Err(DecodeFailure::new(DecodeCause::UnexpectedPayload {
            tag: tag.into(),
            found: Found::of(found),
        }))
    })
}

/// The payload a tag requires.
///
/// # Errors
/// A missing payload.
pub fn carried<'a>(tag: &str, payload: Option<&'a FOValue>) -> Result<&'a FOValue, DecodeFailure> {
    payload.ok_or_else(|| DecodeFailure::new(DecodeCause::MissingPayload(tag.into())))
}

/// Decode a tag's payload, interpreting absence as `Unit` if accepted.
///
/// # Errors
/// `MissingPayload` at the tag if absence is not accepted; otherwise a
/// present payload's decode error under the tag.
pub fn payload<T: Datum>(tag: &str, payload: Option<&FOValue>) -> Result<T, DecodeFailure> {
    match payload {
        Some(value) => T::decode(value).map_err(|why| why.payload(tag)),
        None => T::decode(&FOValue::Unit)
            .map_err(|_| DecodeFailure::new(DecodeCause::MissingPayload(tag.into()))),
    }
}

/// One record field, decoded.
///
/// # Errors
/// The field's absence, or its own decode error under its name.
pub fn field<T: Datum>(v: &FOValue, key: &str) -> Result<T, DecodeFailure> {
    optional_field(v, key)?.ok_or_else(|| DecodeFailure::new(DecodeCause::MissingField(key.into())))
}

/// One record field that may be absent, decoded.
///
/// # Errors
/// A duplicate field, or its own decode error under its name.
pub fn optional_field<T: Datum>(v: &FOValue, key: &str) -> Result<Option<T>, DecodeFailure> {
    let FOValue::Map { entries } = v else {
        return Err(expected(ValueShape::Map, v));
    };
    let mut values = entries.iter().filter(|(name, _)| name == key);
    let Some((_, value)) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(DecodeFailure::new(DecodeCause::DuplicateField(key.into())));
    }
    T::decode(value).map(Some).map_err(|why| why.field(key))
}

/// Refuse duplicate keys and keys outside `keys`.
///
/// # Errors
/// The first duplicate or unknown key, or a value that is not a record.
pub fn exact_keys(v: &FOValue, keys: &[&str]) -> Result<(), DecodeFailure> {
    let FOValue::Map { entries } = v else {
        return Err(DecodeFailure::new(DecodeCause::Shape {
            expected: Expected::Record(keys.iter().map(|key| (*key).into()).collect()),
            found: Found::of(v),
        }));
    };
    let mut seen = std::collections::HashSet::new();
    for (k, _) in entries {
        if !keys.contains(&k.as_str()) {
            return Err(DecodeFailure::new(DecodeCause::UnknownField {
                field: k.clone(),
                offered: keys.iter().map(|key| (*key).into()).collect(),
            }));
        }
        if !seen.insert(k.as_str()) {
            return Err(DecodeFailure::new(DecodeCause::DuplicateField(k.clone())));
        }
    }
    Ok(())
}

/// A canonical map, keys sorted, for [`record!`](crate::record!) and struct arms
/// of [`variant!`](crate::variant!).
pub fn record_map(mut entries: Vec<(String, FOValue)>) -> FOValue {
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    FOValue::Map {
        entries: entries.into(),
    }
}

/// A [`Datum`] for a struct that is a record, one `field: "key"` per field.
///
/// An `Option` field written `field?: "key"` is left out when `None` and read
/// as `None` when absent.  Type parameters, with their bounds, come first:
/// `record!(<R: Datum> Pair<R> { … })`.
///
/// Its decode refuses a missing, duplicate or unknown key, and its encoding is
/// canonical, keys sorted.  With `typed`, also its [`Typed`](crate::ty::Typed)
/// record type, field types read off the fields themselves.
#[macro_export]
macro_rules! record {
    (@entry $value:expr, $key:literal) => {
        (::std::string::String::from($key), $crate::data::datum::Datum::encode($value))
    };
    (@entry_opt $value:expr, : $key:literal) => {
        ::std::option::Option::Some($crate::record!(@entry $value, $key))
    };
    (@entry_opt $value:expr, ?: $key:literal) => {
        $value.map(|value| $crate::record!(@entry value, $key))
    };
    (@encode $this:ident, $($field:ident : $key:literal),*) => {
        $crate::data::datum::record_map(::std::vec![$(
            $crate::record!(@entry $this.$field, $key)
        ),*])
    };
    (@encode $this:ident, $($field:ident $(: $key:literal)? $(?: $optional:literal)?),*) => {
        $crate::data::datum::record_map([
            $($crate::record!(@entry_opt $this.$field, $(: $key)? $(?: $optional)?)),*
        ].into_iter().flatten().collect())
    };
    (@field $v:ident, : $key:literal) => { $crate::data::datum::field($v, $key)? };
    (@field $v:ident, ?: $key:literal) => { $crate::data::datum::optional_field($v, $key)? };
    (typed $ty:ty { $($field:ident: $key:literal),* $(,)? }) => {
        $crate::record!($ty { $($field: $key),* });
        impl $crate::ty::Typed for $ty {
            fn ty() -> $crate::ty::Ty {
                $crate::memoized_ty!($crate::ty::closed_record(&[$((
                    $key,
                    $crate::ty::field_ty(|s: &$ty| &s.$field),
                )),*]))
            }
        }
    };
    (
        <$($param:ident: $first:ident $(+ $rest:ident)*),*>
        $ty:ty { $($field:ident $(: $key:literal)? $(?: $optional:literal)?),* $(,)? }
    ) => {
        impl<$($param: $first $(+ $rest)*),*> $crate::data::datum::Datum for $ty {
            fn encode(self) -> $crate::data::FOValue {
                $crate::record!(@encode self, $($field $(: $key)? $(?: $optional)?),*)
            }

            fn decode(
                v: &$crate::data::FOValue,
            ) -> ::std::result::Result<Self, $crate::fact::DecodeFailure> {
                $crate::data::datum::exact_keys(v, &[$($($key)? $($optional)?),*])?;
                ::std::result::Result::Ok(Self {
                    $($field: $crate::record!(@field v, $(: $key)? $(?: $optional)?)),*
                })
            }
        }
    };
    ($ty:ty { $($fields:tt)* }) => {
        $crate::record!(<> $ty { $($fields)* });
    };
}

/// A [`Datum`] for an enum of bare tags, each variant's label its kebab-case
/// name.
///
/// The enum derives `IntoStaticStr` and `VariantArray` with
/// `#[strum(serialize_all = "kebab-case")]`.  With `typed`, also its closed
/// variant type.
#[macro_export]
macro_rules! label {
    (typed $ty:ty) => {
        $crate::label!($ty);
        impl $crate::ty::Typed for $ty {
            fn ty() -> $crate::ty::Ty {
                $crate::memoized_ty!($crate::ty::closed_variant(
                    &<$ty as $crate::data::datum::strum::VariantArray>::VARIANTS
                        .iter()
                        .map(|v| (<&str>::from(*v), $crate::ty::Ty::unit()))
                        .collect::<Vec<_>>(),
                ))
            }
        }
    };
    ($ty:ty) => {
        impl $crate::data::datum::Datum for $ty {
            fn encode(self) -> $crate::data::FOValue {
                $crate::data::datum::tag(<&str>::from(self), None)
            }

            fn decode(v: &$crate::data::FOValue) -> Result<Self, $crate::fact::DecodeFailure> {
                let all = <$ty as $crate::data::datum::strum::VariantArray>::VARIANTS;
                $crate::data::datum::labelled(v, all, |x| <&str>::from(*x))
            }
        }
    };
}

/// A [`Datum`] for an enum whose variants are tags, each arm `Name: "label"`,
/// `Name(Payload): "label"`, or `Name { field: "key", … }: "label"`.
///
/// Labels can also be string constants. Type parameters follow [`record!`](crate::record!).
/// With `typed`, also its closed variant type (unit and tuple arms only).
#[macro_export]
macro_rules! variant {
    (@bind $t:ty, $x:ident) => { $x };
    (@ty) => { $crate::ty::Ty::unit() };
    (@ty $t:ty) => { <$t as $crate::ty::Typed>::ty() };
    (@enc) => { ::std::option::Option::None };
    (@enc $x:ident $t:ty) => {
        ::std::option::Option::Some($crate::data::datum::Datum::encode($x))
    };
    (@enc { $($field:ident: $key:literal),+ }) => {
        ::std::option::Option::Some($crate::data::datum::record_map(::std::vec![$((
            ::std::string::String::from($key),
            $crate::data::datum::Datum::encode($field),
        )),+]))
    };
    (@dec $label:expr, $self_ty:tt::$arm:ident, $p:ident) => {
        $crate::data::datum::bare($label, $p).map(|()| $self_ty::$arm)
    };
    (
        @dec $label:expr, $self_ty:tt::$arm:ident, $p:ident, { $($field:ident: $key:literal),+ }
    ) => {{
        let map = $crate::data::datum::carried($label, $p)?;
        $crate::data::datum::exact_keys(map, &[$($key),+])
            .and_then(|()| {
                ::std::result::Result::Ok($self_ty::$arm {
                    $($field: $crate::data::datum::field(map, $key)?),+
                })
            })
            .map_err(|why| why.payload($label))
    }};
    (@dec $label:expr, $self_ty:tt::$arm:ident, $p:ident, $t:ty) => {
        $crate::data::datum::payload::<$t>($label, $p).map($self_ty::$arm)
    };
    (typed $ty:ty { $($arm:ident $(($payload:ty))?: $label:tt $(::$part:ident)*),* $(,)? }) => {
        $crate::variant!($ty { $($arm $(($payload))?: $label $(::$part)*),* });
        impl $crate::ty::Typed for $ty {
            fn ty() -> $crate::ty::Ty {
                $crate::memoized_ty!($crate::ty::closed_variant(&[$((
                    $label $(::$part)*,
                    $crate::variant!(@ty $($payload)?),
                )),*]))
            }
        }
    };
    (
        <$($param:ident: $first:ident $(+ $rest:ident)*),*>
        $ty:ty {
            $(
                $arm:ident
                $(($payload:ty))?
                $({ $($field:ident: $key:literal),+ $(,)? })?
                : $label:tt $(::$part:ident)*
            ),* $(,)?
        }
    ) => {
        impl<$($param: $first $(+ $rest)*),*> $crate::data::datum::Datum for $ty {
            fn encode(self) -> $crate::data::FOValue {
                match self {
                    $(Self::$arm
                        $(($crate::variant!(@bind $payload, payload)))?
                        $({ $($field),+ })? =>
                    {
                        $crate::data::datum::tag(
                            $label $(::$part)*,
                            $crate::variant!(
                                @enc $(payload $payload)? $({ $($field: $key),+ })?
                            ),
                        )
                    })*
                }
            }

            fn decode(
                v: &$crate::data::FOValue,
            ) -> ::std::result::Result<Self, $crate::fact::DecodeFailure> {
                let tags: &[&str] = &[$($label $(::$part)*),*];
                let (label, payload) = $crate::data::datum::tagged(v, tags)?;
                match label {
                    $($label $(::$part)* => $crate::variant!(
                        @dec label, Self::$arm, payload $(, $payload)? $(, { $($field: $key),+ })?
                    ),)*
                    other => ::std::result::Result::Err($crate::data::datum::unknown_tag(other, tags)),
                }
            }
        }
    };
    ($ty:ty { $($arms:tt)* }) => {
        $crate::variant!(<> $ty { $($arms)* });
    };
}

/// The variant of `all` whose label `v` is, for [`label!`].
///
/// # Errors
/// An unknown tag, an unexpected payload, or a value that is not a tag.
pub fn labelled<T: Copy>(
    v: &FOValue,
    all: &[T],
    label: impl Fn(&T) -> &'static str,
) -> Result<T, DecodeFailure> {
    let tags: Vec<_> = all.iter().map(&label).collect();
    let (tag, payload) = tagged(v, &tags)?;
    let value = all
        .iter()
        .find(|x| label(x) == tag)
        .copied()
        .ok_or_else(|| unknown_tag(tag, &tags))?;
    bare(tag, payload).map(|()| value)
}

impl Datum for () {
    fn encode(self) -> FOValue {
        FOValue::Unit
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        match v {
            FOValue::Unit => Ok(()),
            _ => Err(expected(ValueShape::Unit, v)),
        }
    }
}

impl Datum for u8 {
    fn encode(self) -> FOValue {
        FOValue::Int { value: self.into() }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let n = i64::decode(v)?;
        Self::try_from(n).map_err(|_| integer_range(n, DecodeIntegerTarget::Byte))
    }
}

impl Datum for NonZeroU8 {
    fn encode(self) -> FOValue {
        FOValue::Int {
            value: self.get().into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let n = i64::decode(v)?;
        u8::try_from(n)
            .ok()
            .and_then(Self::new)
            .ok_or_else(|| integer_range(n, DecodeIntegerTarget::FailureStatus))
    }
}

impl Datum for FOValue {
    fn encode(self) -> Self {
        self
    }

    fn decode(v: &Self) -> Result<Self, DecodeFailure> {
        Ok(v.clone())
    }
}

/// Serde through a type's first-order encoding.
pub mod as_datum {
    use super::{Datum, FOValue};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// # Errors
    /// The serializer's error.
    pub fn serialize<T: Datum + Clone, S: Serializer>(v: &T, s: S) -> Result<S::Ok, S::Error> {
        v.clone().encode().serialize(s)
    }

    /// # Errors
    /// Invalid first-order data, or the type's decode error.
    pub fn deserialize<'de, T: Datum, D: Deserializer<'de>>(d: D) -> Result<T, D::Error> {
        T::decode(&FOValue::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

impl Datum for String {
    fn encode(self) -> FOValue {
        FOValue::String { value: self }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        v.as_str()
            .map(str::to_string)
            .ok_or_else(|| expected(ValueShape::String, v))
    }
}

impl Datum for bool {
    fn encode(self) -> FOValue {
        FOValue::Bool { value: self }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        v.as_bool().ok_or_else(|| expected(ValueShape::Bool, v))
    }
}

impl Datum for i32 {
    fn encode(self) -> FOValue {
        FOValue::Int { value: self.into() }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let n = i64::decode(v)?;
        Self::try_from(n).map_err(|_| integer_range(n, DecodeIntegerTarget::I32))
    }
}

impl Datum for u64 {
    fn encode(self) -> FOValue {
        Count::from(self).encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        Count::decode(v).map(Count::to_u64)
    }
}

impl Datum for usize {
    fn encode(self) -> FOValue {
        Count::from(self).encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let count = Count::decode(v)?;
        Self::try_from(count.to_u64())
            .map_err(|_| DecodeFailure::new(DecodeCause::UsizeRange(count)))
    }
}

/// A `u64` or `usize` at a written RAL `Int` boundary. Encoding clamps at
/// `i64::MAX`; decoding requires a nonnegative integer that fits the host type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnsignedInt<T>(pub T);

macro_rules! unsigned_int {
    ($ty:ty, $target:ident) => {
        impl Datum for UnsignedInt<$ty> {
            fn encode(self) -> FOValue {
                i64::try_from(self.0).unwrap_or(i64::MAX).encode()
            }

            fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
                let n = i64::decode(v)?;
                <$ty>::try_from(n)
                    .map(Self)
                    .map_err(|_| integer_range(n, DecodeIntegerTarget::$target))
            }
        }
    };
}

unsigned_int!(u64, U64);
unsigned_int!(usize, Usize);

variant!(<T: Datum> Option<T> { None: "none", Some(T): "some" });
variant!(<T: Datum, E: Datum> Result<T, E> { Ok(T): "ok", Err(E): "err" });

impl<T: Datum> Datum for Box<T> {
    fn encode(self) -> FOValue {
        (*self).encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        T::decode(v).map(Self::new)
    }
}

impl Datum for i64 {
    fn encode(self) -> FOValue {
        FOValue::Int { value: self }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        v.as_int().ok_or_else(|| expected(ValueShape::Int, v))
    }
}

impl Datum for Finite {
    fn encode(self) -> FOValue {
        FOValue::Float { value: self }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        match v {
            FOValue::Float { value } => Ok(*value),
            _ => Err(expected(ValueShape::Float, v)),
        }
    }
}

impl Datum for u16 {
    fn encode(self) -> FOValue {
        FOValue::Int { value: self.into() }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let n = i64::decode(v)?;
        Self::try_from(n).map_err(|_| integer_range(n, DecodeIntegerTarget::U16))
    }
}

impl Datum for u32 {
    fn encode(self) -> FOValue {
        FOValue::Int { value: self.into() }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let n = i64::decode(v)?;
        Self::try_from(n).map_err(|_| integer_range(n, DecodeIntegerTarget::U32))
    }
}

/// A record `{seconds, nanos}`; `nanos` may exceed a second and carries into it.
impl Datum for Duration {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("seconds".into(), Count::from(self.as_secs()).encode()),
            ("nanos".into(), self.subsec_nanos().encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["seconds", "nanos"])?;
        let seconds: Count = field(v, "seconds")?;
        let nanos: u32 = field(v, "nanos")?;
        Self::from_secs(seconds.to_u64())
            .checked_add(Self::from_nanos(nanos.into()))
            .ok_or_else(|| DecodeFailure::new(DecodeCause::DurationOverflow { seconds, nanos }))
    }
}

impl Datum for Arc<str> {
    fn encode(self) -> FOValue {
        FOValue::String {
            value: self.to_string(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        v.as_str()
            .map(Self::from)
            .ok_or_else(|| expected(ValueShape::String, v))
    }
}

/// A string-keyed map, its keys already in order.
impl<T: Datum> Datum for BTreeMap<String, T> {
    fn encode(self) -> FOValue {
        FOValue::Map {
            entries: self.into_iter().map(|(k, v)| (k, v.encode())).collect(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let FOValue::Map { entries } = v else {
            return Err(expected(ValueShape::Map, v));
        };
        use std::collections::btree_map::Entry;
        let mut map = Self::new();
        for (k, x) in entries {
            match map.entry(k.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(T::decode(x).map_err(|why| why.field(k))?);
                }
                Entry::Occupied(_) => {
                    return Err(DecodeFailure::new(DecodeCause::DuplicateField(k.clone())));
                }
            }
        }
        Ok(map)
    }
}

impl<T: Datum + Ord> Datum for BTreeSet<T> {
    fn encode(self) -> FOValue {
        FOValue::List {
            items: self.into_iter().map(Datum::encode).collect(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let items = v.as_list().ok_or_else(|| expected(ValueShape::List, v))?;
        let mut set = Self::new();
        for (index, item) in items.iter().enumerate() {
            let index = Count::from(index);
            let value = T::decode(item).map_err(|why| why.index(index))?;
            if !set.insert(value) {
                return Err(DecodeFailure::new(DecodeCause::DuplicateElement).index(index));
            }
        }
        Ok(set)
    }
}

impl<T: Datum> Datum for Vec<T> {
    fn encode(self) -> FOValue {
        FOValue::List {
            items: self.into_iter().map(Datum::encode).collect(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        v.as_list()
            .ok_or_else(|| expected(ValueShape::List, v))?
            .iter()
            .enumerate()
            .map(|(i, x)| T::decode(x).map_err(|why| why.index(Count::from(i))))
            .collect()
    }
}

/// A two-element list.
impl<A: Datum, B: Datum> Datum for (A, B) {
    fn encode(self) -> FOValue {
        FOValue::List {
            items: vec![self.0.encode(), self.1.encode()].into(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let items = v.as_list().ok_or_else(|| expected(ValueShape::List, v))?;
        match items {
            [a, b] => Ok((
                A::decode(a).map_err(|why| why.index(Count::from_u64(0)))?,
                B::decode(b).map_err(|why| why.index(Count::from_u64(1)))?,
            )),
            _ => Err(DecodeFailure::new(DecodeCause::Length {
                expected: CountRule::Exactly(Count::from_u64(2)),
                got: Count::from(items.len()),
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Items;
    use crate::fact::TextPreview;
    use crate::test_helper::steps;
    use crate::ty::Typed;

    fn map(entries: Vec<(&str, FOValue)>) -> FOValue {
        FOValue::Map {
            entries: entries.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        }
    }

    /// `` `label () ``, its unit payload written out.
    fn explicit(label: &str) -> FOValue {
        FOValue::Variant {
            label: label.into(),
            payload: Some(FOValue::Unit.into()),
        }
    }

    fn missing(label: &str) -> DecodeFailure {
        DecodeFailure::new(DecodeCause::MissingPayload(label.into()))
    }

    fn mismatch(shape: ValueShape, found: &FOValue) -> DecodeCause {
        *expected(shape, found).cause
    }

    #[test]
    fn a_unit_payload_and_an_absent_one_are_the_same() {
        assert_eq!(tag("ok", Some(FOValue::Unit)), tag("ok", None));
        assert_ne!(tag("ok", None), explicit("ok"));
        assert_eq!(untag(&explicit("ok")), Some(("ok", None)));
        let one = tag("ok", Some(1_i64.encode()));
        assert_eq!(untag(&one), Some(("ok", Some(&1_i64.encode()))));

        for some in [tag("some", None), explicit("some")] {
            assert_eq!(Option::<()>::decode(&some), Ok(Some(())));
            assert_eq!(Option::<FOValue>::decode(&some), Ok(Some(FOValue::Unit)));
            assert_eq!(Option::<i64>::decode(&some), Err(missing("some")));
        }
        assert_eq!(Option::<()>::decode(&None::<()>.encode()), Ok(None));
        assert_eq!(Result::<(), i64>::decode(&tag("ok", None)), Ok(Ok(())));
        assert_eq!(
            Result::<(), i64>::decode(&tag("err", None)),
            Err(missing("err"))
        );
    }

    #[test]
    fn an_integer_is_refused_beyond_its_type() {
        fn check<T: Datum>(good: &[i64], bad: &[i64], target: DecodeIntegerTarget) {
            for n in good {
                assert!(T::decode(&n.encode()).is_ok_and(|x| x.encode() == n.encode()));
            }
            for &n in bad {
                assert_eq!(T::decode(&n.encode()).err(), Some(integer_range(n, target)));
            }
        }
        use DecodeIntegerTarget as Target;
        check::<u8>(&[0, 255], &[-1, 256], Target::Byte);
        check::<NonZeroU8>(&[1, 255], &[0, 256], Target::FailureStatus);
        check::<i32>(&[i32::MIN.into()], &[i64::MAX], Target::I32);
        check::<u32>(&[u32::MAX.into()], &[-1], Target::U32);
        check::<UnsignedInt<u64>>(&[1, i64::MAX], &[-1], Target::U64);
        check::<UnsignedInt<usize>>(&[1], &[-1], Target::Usize);
        assert!(u8::decode(&FOValue::Unit).is_err());
    }

    #[test]
    fn wide_unsigned_datum_matches_count_at_full_width() {
        for n in [0, u64::from(u32::MAX), 1_u64 << 63, u64::MAX] {
            let wire = Count::from(n).encode();
            assert_eq!(n.encode(), wire);
            assert_eq!(u64::decode(&wire), Ok(n));
            let host = usize::try_from(n)
                .map_err(|_| DecodeFailure::new(DecodeCause::UsizeRange(Count::from(n))));
            assert_eq!(usize::decode(&wire), host);
        }
        assert!(u64::decode(&1_i64.encode()).is_err());
        assert_eq!(UnsignedInt(u64::MAX).encode(), i64::MAX.encode());
    }

    #[test]
    fn a_duration_carries_its_nanos_and_is_refused_past_its_range() {
        let duration = |seconds: u64, nanos: u32| {
            map(vec![
                ("seconds", seconds.encode()),
                ("nanos", nanos.encode()),
            ])
        };
        let carried = Duration::decode(&duration(1, 1_500_000_000));
        assert_eq!(carried, Ok(Duration::new(2, 500_000_000)));
        let overflow = DecodeCause::DurationOverflow {
            seconds: u64::MAX.into(),
            nanos: 1_000_000_000,
        };
        assert_eq!(
            Duration::decode(&duration(u64::MAX, 1_000_000_000)),
            Err(DecodeFailure::new(overflow))
        );
    }

    #[test]
    fn records_lists_and_payloads_keep_outermost_first_paths() {
        #[derive(Debug, PartialEq, Eq)]
        struct Envelope {
            values: Vec<Option<(i64, bool)>>,
        }
        record!(Envelope { values: "values" });
        let bad = "bad".to_owned().encode();
        let pair = FOValue::List {
            items: vec![1_i64.encode(), bad.clone()].into(),
        };
        let value = map(vec![("values", vec![tag("some", Some(pair))].encode())]);
        assert_eq!(
            Envelope::decode(&value),
            Err(DecodeFailure {
                path: steps("values.0.`some.1"),
                cause: Box::new(mismatch(ValueShape::Bool, &bad)),
            })
        );
        let empty = FOValue::List {
            items: Items::default(),
        };
        assert_eq!(
            <(i64, bool)>::decode(&empty),
            Err(DecodeFailure::new(DecodeCause::Length {
                expected: CountRule::Exactly(2u64.into()),
                got: 0u64.into(),
            }))
        );
    }

    #[test]
    fn records_can_mix_required_and_omitted_fields() {
        #[derive(Debug, Clone, PartialEq, Eq)]
        struct Record<T> {
            value: T,
            omitted: Option<T>,
            tagged: Option<T>,
        }
        record!(<T: Datum> Record<T> { value: "value", omitted?: "omitted", tagged: "tagged" });
        let record = |omitted, tagged| Record {
            value: true,
            omitted,
            tagged,
        };
        let wire = record(None, None).encode();
        assert_eq!(
            wire,
            map(vec![
                ("tagged", tag("none", None)),
                ("value", true.encode())
            ])
        );
        for record in [record(None, None), record(Some(false), Some(true))] {
            assert_eq!(Record::decode(&record.clone().encode()), Ok(record));
        }
    }

    #[test]
    fn labels_distinguish_shape_unknown_tag_and_excess_payload() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr, strum::VariantArray)]
        #[strum(serialize_all = "kebab-case")]
        enum Label {
            WellKnown,
        }
        label!(typed Label);
        let _ = Label::ty();
        let offered = || vec!["well-known".into()];
        for (value, cause) in [
            (
                true.encode(),
                DecodeCause::Shape {
                    expected: Expected::Tags(offered()),
                    found: Found::Bool(true),
                },
            ),
            (
                tag("other", None),
                DecodeCause::UnknownTag {
                    tag: "other".into(),
                    offered: offered(),
                },
            ),
            (
                tag("well-known", Some(true.encode())),
                DecodeCause::UnexpectedPayload {
                    tag: "well-known".into(),
                    found: Found::Bool(true),
                },
            ),
        ] {
            assert_eq!(Label::decode(&value), Err(DecodeFailure::new(cause)));
        }
        for known in [Label::WellKnown.encode(), explicit("well-known")] {
            assert_eq!(Label::decode(&known), Ok(Label::WellKnown));
        }
    }

    #[test]
    fn a_struct_arm_reads_and_refuses_as_a_record_in_a_tuple_arm_does() {
        #[derive(Debug, Clone, PartialEq, Eq)]
        struct Fields {
            z: i64,
            a: String,
        }
        record!(Fields { z: "z", a: "a" });
        #[derive(Debug, PartialEq, Eq)]
        enum ViaTuple {
            Arm(Fields),
            Unit,
        }
        variant!(ViaTuple { Arm(Fields): "arm", Unit: "unit" });
        #[derive(Debug, PartialEq, Eq)]
        enum ViaStruct {
            Arm { z: i64, a: String },
            Unit,
        }
        variant!(ViaStruct { Arm { z: "z", a: "a" }: "arm", Unit: "unit" });

        let ok = || "ok".to_owned();
        let arm = |entries| tag("arm", Some(map(entries)));
        let wire = arm(vec![("a", ok().encode()), ("z", 1_i64.encode())]);
        assert_eq!(ViaTuple::Arm(Fields { z: 1, a: ok() }).encode(), wire);
        assert_eq!(ViaStruct::Arm { z: 1, a: ok() }.encode(), wire);
        assert_eq!(
            ViaTuple::decode(&wire),
            Ok(ViaTuple::Arm(Fields { z: 1, a: ok() }))
        );
        assert_eq!(
            ViaStruct::decode(&wire),
            Ok(ViaStruct::Arm { z: 1, a: ok() })
        );

        let z = |n: i64| ("z", n.encode());
        let a = || ("a", ok().encode());
        let in_arm = |cause| DecodeFailure::new(cause).payload("arm");
        let offered = || vec!["z".into(), "a".into()];
        let tags = || vec!["arm".into(), "unit".into()];
        for (wire, refusal) in [
            (
                arm(vec![z(1)]),
                in_arm(DecodeCause::MissingField("a".into())),
            ),
            (
                arm(vec![z(1), z(2), a()]),
                in_arm(DecodeCause::DuplicateField("z".into())),
            ),
            (
                arm(vec![z(1), a(), ("extra", true.encode())]),
                in_arm(DecodeCause::UnknownField {
                    field: "extra".into(),
                    offered: offered(),
                }),
            ),
            (
                arm(vec![("z", "bad".to_owned().encode()), a()]),
                DecodeFailure::new(DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::Int),
                    found: Found::Text(TextPreview::new("bad")),
                })
                .field("z")
                .payload("arm"),
            ),
            (
                tag("arm", Some(42_i64.encode())),
                in_arm(DecodeCause::Shape {
                    expected: Expected::Record(offered()),
                    found: Found::Int(42),
                }),
            ),
            (tag("arm", None), missing("arm")),
            (explicit("arm"), missing("arm")),
            (
                tag("other", None),
                DecodeFailure::new(DecodeCause::UnknownTag {
                    tag: "other".into(),
                    offered: tags(),
                }),
            ),
            (
                true.encode(),
                DecodeFailure::new(DecodeCause::Shape {
                    expected: Expected::Tags(tags()),
                    found: Found::Bool(true),
                }),
            ),
        ] {
            assert_eq!(ViaTuple::decode(&wire), Err(refusal.clone()));
            assert_eq!(ViaStruct::decode(&wire), Err(refusal));
        }
    }

    #[test]
    fn maps_and_sets_refuse_a_repeat() {
        let repeated = map(vec![("key", 1_i64.encode()), ("key", 2_i64.encode())]);
        assert_eq!(
            BTreeMap::<String, i64>::decode(&repeated),
            Err(DecodeFailure::new(DecodeCause::DuplicateField(
                "key".into()
            )))
        );
        let one = 1_i64.encode();
        assert_eq!(
            BTreeMap::<String, bool>::decode(&map(vec![("key", one.clone())])),
            Err(expected(ValueShape::Bool, &one).field("key"))
        );
        // Two spellings of one element repeat it.
        let set = vec![tag("some", None), tag("none", None), explicit("some")];
        assert_eq!(
            BTreeSet::<Option<()>>::decode(&set.encode()),
            Err(DecodeFailure::new(DecodeCause::DuplicateElement).index(2u64.into())),
        );
    }
}
