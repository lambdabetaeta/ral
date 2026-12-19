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
    use crate::ty::Typed;

    #[test]
    fn a_unit_payload_is_absent_in_tag_and_untag() {
        let raw = |payload: Option<FOValue>| FOValue::Variant {
            label: "ok".into(),
            payload: payload.map(Payload::from),
        };
        assert_eq!(tag("ok", Some(FOValue::Unit)), raw(None));
        assert_eq!(tag("ok", Some(1_i64.encode())), raw(Some(1_i64.encode())));
        for absent in [None, Some(FOValue::Unit)] {
            assert_eq!(untag(&raw(absent)), Some(("ok", None)));
        }
        let one = raw(Some(1_i64.encode()));
        assert_eq!(untag(&one), Some(("ok", Some(&1_i64.encode()))));
    }

    #[test]
    fn an_absent_payload_decodes_when_the_decoder_accepts_unit() {
        #[derive(Debug, PartialEq, Eq)]
        enum Carrier {
            Carried(()),
            Number(i64),
        }
        variant!(Carrier {
            Carried(()): "carried",
            Number(i64): "number",
        });
        for payload in [None, Some(FOValue::Unit)] {
            assert_eq!(
                Carrier::decode(&FOValue::Variant {
                    label: "carried".into(),
                    payload: payload.clone().map(Payload::from)
                }),
                Ok(Carrier::Carried(()))
            );
            assert_eq!(
                Option::<()>::decode(&FOValue::Variant {
                    label: "some".into(),
                    payload: payload.map(Payload::from)
                }),
                Ok(Some(()))
            );
        }
        for (why, label) in [
            (Carrier::decode(&tag("number", None)).unwrap_err(), "number"),
            (
                Option::<i64>::decode(&tag("some", None)).unwrap_err(),
                "some",
            ),
            (
                Result::<(), i64>::decode(&tag("err", None)).unwrap_err(),
                "err",
            ),
        ] {
            assert_eq!(
                why,
                DecodeFailure::new(DecodeCause::MissingPayload(label.into()))
            );
        }
        assert_eq!(
            Option::<FOValue>::decode(&tag("some", None)),
            Ok(Some(FOValue::Unit))
        );
        assert_eq!(Result::<(), i64>::decode(&tag("ok", None)), Ok(Ok(())));
        assert_eq!(
            Result::<i64, FOValue>::decode(&tag("err", None)),
            Ok(Err(FOValue::Unit))
        );
    }

    #[test]
    fn an_optional_unit_round_trips() {
        for value in [None, Some(())] {
            assert_eq!(Option::<()>::decode(&value.encode()), Ok(value));
        }
        assert_eq!(Option::<i64>::decode(&Some(1_i64).encode()), Ok(Some(1)));
    }

    #[test]
    fn a_byte_decodes_only_a_byte() {
        assert_eq!(u8::decode(&255_i64.encode()), Ok(255));
        assert_eq!(u8::decode(&0_i64.encode()), Ok(0));
        for n in [-1_i64, 256] {
            assert_eq!(
                u8::decode(&n.encode()),
                Err(integer_range(n, DecodeIntegerTarget::Byte))
            );
        }
        assert!(u8::decode(&FOValue::Unit).is_err());
    }

    #[test]
    fn records_lists_and_payloads_keep_outermost_first_paths() {
        #[derive(Debug, PartialEq, Eq)]
        struct Envelope {
            values: Vec<Option<(i64, bool)>>,
        }
        record!(Envelope { values: "values" });
        let value = FOValue::Map {
            entries: vec![(
                "values".into(),
                FOValue::List {
                    items: vec![tag(
                        "some",
                        Some(FOValue::List {
                            items: vec![1_i64.encode(), "bad".to_string().encode()].into(),
                        }),
                    )]
                    .into(),
                },
            )]
            .into(),
        };
        let failure = Envelope::decode(&value).unwrap_err();
        assert_eq!(
            failure.path,
            vec![
                crate::fact::Projection::Field("values".into()),
                crate::fact::Projection::Index(Count::from_u64(0)),
                crate::fact::Projection::Payload("some".into()),
                crate::fact::Projection::Index(Count::from_u64(1)),
            ]
        );
        assert_eq!(
            *failure.cause,
            DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::Bool),
                found: Found::Text(crate::fact::TextPreview::new("bad")),
            }
        );
    }

    #[test]
    fn missing_duplicate_and_unknown_fields_stay_at_the_record() {
        #[derive(Debug)]
        struct Record {
            value: bool,
        }
        record!(Record { value: "value" });
        let cases = [
            (vec![], DecodeCause::MissingField("value".into())),
            (
                vec![
                    ("value".into(), true.encode()),
                    ("value".into(), false.encode()),
                ],
                DecodeCause::DuplicateField("value".into()),
            ),
            (
                vec![("other".into(), true.encode())],
                DecodeCause::UnknownField {
                    field: "other".into(),
                    offered: vec!["value".into()],
                },
            ),
        ];
        for (entries, cause) in cases {
            assert_eq!(
                Record::decode(&FOValue::Map {
                    entries: entries.into()
                })
                .unwrap_err(),
                DecodeFailure::new(cause)
            );
        }
        let duplicate = FOValue::Map {
            entries: vec![
                ("value".into(), true.encode()),
                ("value".into(), false.encode()),
            ]
            .into(),
        };
        assert_eq!(
            field::<bool>(&duplicate, "value"),
            Err(DecodeFailure::new(DecodeCause::DuplicateField(
                "value".into()
            )))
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
        let record = Record {
            value: true,
            omitted: None,
            tagged: None,
        };
        let wire = record.clone().encode();
        assert_eq!(
            wire,
            record_map(vec![
                ("value".into(), true.encode()),
                ("tagged".into(), tag("none", None))
            ])
        );
        assert_eq!(Record::decode(&wire), Ok(record));
        let record = Record {
            value: true,
            omitted: Some(false),
            tagged: Some(true),
        };
        assert_eq!(Record::decode(&record.clone().encode()), Ok(record));
    }

    #[test]
    fn labels_distinguish_shape_unknown_tag_and_excess_payload() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr, strum::VariantArray)]
        #[strum(serialize_all = "kebab-case")]
        enum Label {
            Known,
        }
        label!(typed Label);
        assert!(matches!(
            *Label::decode(&true.encode()).unwrap_err().cause,
            DecodeCause::Shape { .. }
        ));
        assert_eq!(
            Label::decode(&tag("other", None)),
            Err(DecodeFailure::new(DecodeCause::UnknownTag {
                tag: "other".into(),
                offered: vec!["known".into()],
            }))
        );
        assert_eq!(
            Label::decode(&tag("known", Some(true.encode()))),
            Err(DecodeFailure::new(DecodeCause::UnexpectedPayload {
                tag: "known".into(),
                found: Found::Bool(true),
            }))
        );
        assert_eq!(
            Label::decode(&FOValue::Variant {
                label: "known".into(),
                payload: Some(FOValue::Unit.into())
            }),
            Ok(Label::Known)
        );
        let _ = Label::ty();
    }

    #[test]
    fn tuple_cardinality_and_integer_ranges_retain_the_operands() {
        assert_eq!(
            <(i64, bool)>::decode(&FOValue::List {
                items: Items::default()
            }),
            Err(DecodeFailure::new(DecodeCause::Length {
                expected: CountRule::Exactly(Count::from_u64(2)),
                got: Count::from_u64(0),
            }))
        );
        assert_eq!(
            i32::decode(&i64::MAX.encode()),
            Err(integer_range(i64::MAX, DecodeIntegerTarget::I32))
        );
        assert_eq!(
            u32::decode(&(-1_i64).encode()),
            Err(integer_range(-1, DecodeIntegerTarget::U32))
        );
        assert_eq!(
            UnsignedInt::<u64>::decode(&(-1_i64).encode()).map(|n| n.0),
            Err(integer_range(-1, DecodeIntegerTarget::U64))
        );
        assert_eq!(
            UnsignedInt::<usize>::decode(&(-1_i64).encode()).map(|n| n.0),
            Err(integer_range(-1, DecodeIntegerTarget::Usize))
        );
        assert_eq!(
            NonZeroU8::decode(&0_i64.encode()),
            Err(integer_range(0, DecodeIntegerTarget::FailureStatus))
        );
        assert!(matches!(
            *u32::decode(&true.encode()).unwrap_err().cause,
            DecodeCause::Shape { .. }
        ));
    }

    #[test]
    fn wide_unsigned_datum_matches_count_at_full_width() {
        for n in [0, u64::from(u32::MAX), 1_u64 << 63, u64::MAX] {
            let wire = Count::from(n).encode();
            assert_eq!(n.encode(), wire);
            assert_eq!(u64::decode(&wire), Ok(n));
            assert_eq!(
                usize::decode(&wire),
                usize::try_from(n)
                    .map_err(|_| { DecodeFailure::new(DecodeCause::UsizeRange(Count::from(n))) })
            );
        }
        assert_eq!(usize::decode(&usize::MAX.encode()), Ok(usize::MAX));
        assert_eq!(u32::MAX.encode(), i64::from(u32::MAX).encode());
        assert!(u64::decode(&1_i64.encode()).is_err());
        assert_eq!(
            UnsignedInt::<u64>::decode(&1_i64.encode()).map(|n| n.0),
            Ok(1)
        );
    }

    #[test]
    fn string_keyed_maps_reject_duplicate_keys_and_project_bad_values() {
        let value = FOValue::Map {
            entries: vec![
                ("key".into(), 1_i64.encode()),
                ("key".into(), 2_i64.encode()),
            ]
            .into(),
        };
        assert_eq!(
            BTreeMap::<String, i64>::decode(&value),
            Err(DecodeFailure::new(DecodeCause::DuplicateField(
                "key".into()
            )))
        );
        let failure =
            BTreeMap::<String, bool>::decode(&record_map(vec![("key".into(), 1_i64.encode())]))
                .unwrap_err();
        assert_eq!(
            failure.path,
            vec![crate::fact::Projection::Field("key".into())]
        );
    }

    #[test]
    fn sets_reject_duplicate_decoded_elements_at_the_repeat_index() {
        let explicit_unit = FOValue::Variant {
            label: "some".into(),
            payload: Some(Payload::from(FOValue::Unit)),
        };
        assert_eq!(
            BTreeSet::<Option<()>>::decode(
                &vec![tag("some", None), tag("none", None), explicit_unit].encode()
            ),
            Err(DecodeFailure::new(DecodeCause::DuplicateElement).index(Count::from_u64(2))),
        );
    }

    #[test]
    fn variant_struct_arms_mix_with_unit_and_tuple_arms_and_match_record_wire_format() {
        #[derive(Debug, PartialEq, Eq)]
        struct Pair {
            z: i64,
            a: String,
        }
        record!(Pair { z: "z", a: "a" });

        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Mixed {
            Struct { z: i64, a: String },
            Unit,
            Tuple(i64),
            Single { payload: bool },
        }
        variant!(Mixed {
            Struct {
                z: "z",
                a: "a",
            }: "struct",
            Unit: "unit",
            Tuple(i64): "tuple",
            Single { payload: "payload" }: "single",
        });

        #[derive(Debug, PartialEq, Eq)]
        enum Reversed {
            Struct { a: String, z: i64 },
        }
        variant!(Reversed {
            Struct { a: "a", z: "z" }: "struct"
        });

        let samples = [
            Mixed::Struct {
                z: 7,
                a: "hi".into(),
            },
            Mixed::Unit,
            Mixed::Tuple(42),
            Mixed::Single { payload: true },
        ];
        for sample in samples {
            assert_eq!(Mixed::decode(&sample.clone().encode()), Ok(sample));
        }

        let pair = Pair {
            z: 7,
            a: "hi".into(),
        };
        let encoded = Mixed::Struct {
            z: 7,
            a: "hi".into(),
        }
        .encode();
        assert_eq!(encoded, tag("struct", Some(pair.encode())));
        assert_eq!(
            encoded,
            Reversed::Struct {
                a: "hi".into(),
                z: 7,
            }
            .encode()
        );
        assert_eq!(
            encoded,
            FOValue::Variant {
                label: "struct".into(),
                payload: Some(Payload::from(FOValue::Map {
                    entries: vec![
                        ("a".into(), String::from("hi").encode()),
                        ("z".into(), 7_i64.encode()),
                    ]
                    .into(),
                })),
            }
        );

        let offered = vec![
            "struct".into(),
            "unit".into(),
            "tuple".into(),
            "single".into(),
        ];
        assert_eq!(
            Mixed::decode(&tag("other", None)),
            Err(DecodeFailure::new(DecodeCause::UnknownTag {
                tag: "other".into(),
                offered: offered.clone(),
            }))
        );
        assert_eq!(
            Mixed::decode(&true.encode()),
            Err(DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Tags(offered),
                found: Found::Bool(true),
            }))
        );
    }

    #[test]
    fn variant_struct_arm_decode_refusals_match_record_wrapped_in_tuple_arm() {
        #[derive(Debug, PartialEq, Eq)]
        struct Fields {
            z: i64,
            a: String,
        }
        record!(Fields { z: "z", a: "a" });

        #[derive(Debug, PartialEq, Eq)]
        enum ViaTuple {
            Arm(Fields),
        }
        variant!(ViaTuple { Arm(Fields): "arm" });

        #[derive(Debug, PartialEq, Eq)]
        enum ViaStruct {
            Arm { z: i64, a: String },
        }
        variant!(ViaStruct {
            Arm { z: "z", a: "a" }: "arm",
        });

        let ok_wire = ViaStruct::Arm {
            z: 1,
            a: "ok".into(),
        }
        .encode();
        assert_eq!(
            ViaTuple::decode(&ok_wire),
            Ok(ViaTuple::Arm(Fields {
                z: 1,
                a: "ok".into(),
            }))
        );
        assert_eq!(
            ViaStruct::decode(&ok_wire),
            Ok(ViaStruct::Arm {
                z: 1,
                a: "ok".into(),
            })
        );

        let map_tag = |entries: Vec<(String, FOValue)>| {
            tag(
                "arm",
                Some(FOValue::Map {
                    entries: entries.into(),
                }),
            )
        };
        let offered = vec!["z".into(), "a".into()];
        let cases = [
            (
                map_tag(vec![("z".into(), 1_i64.encode())]),
                DecodeFailure::new(DecodeCause::MissingField("a".into())).payload("arm"),
            ),
            (
                map_tag(vec![
                    ("z".into(), 1_i64.encode()),
                    ("z".into(), 2_i64.encode()),
                    ("a".into(), String::from("ok").encode()),
                ]),
                DecodeFailure::new(DecodeCause::DuplicateField("z".into())).payload("arm"),
            ),
            (
                map_tag(vec![
                    ("z".into(), 1_i64.encode()),
                    ("a".into(), String::from("ok").encode()),
                    ("extra".into(), true.encode()),
                ]),
                DecodeFailure::new(DecodeCause::UnknownField {
                    field: "extra".into(),
                    offered: offered.clone(),
                })
                .payload("arm"),
            ),
            (
                tag("arm", None),
                DecodeFailure::new(DecodeCause::MissingPayload("arm".into())),
            ),
            (
                FOValue::Variant {
                    label: "arm".into(),
                    payload: Some(Payload::from(FOValue::Unit)),
                },
                DecodeFailure::new(DecodeCause::MissingPayload("arm".into())),
            ),
            (
                tag("arm", Some(42_i64.encode())),
                DecodeFailure::new(DecodeCause::Shape {
                    expected: Expected::Record(offered),
                    found: Found::Int(42),
                })
                .payload("arm"),
            ),
            (
                map_tag(vec![
                    ("z".into(), String::from("bad").encode()),
                    ("a".into(), String::from("ok").encode()),
                ]),
                DecodeFailure::new(DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::Int),
                    found: Found::Text(crate::fact::TextPreview::new("bad")),
                })
                .field("z")
                .payload("arm"),
            ),
        ];

        for (raw, expected) in cases {
            let from_struct = ViaStruct::decode(&raw).unwrap_err();
            let from_tuple = ViaTuple::decode(&raw).unwrap_err();
            assert_eq!(from_struct, expected);
            assert_eq!(from_struct, from_tuple);
        }
    }
}
