//! What of a card's ral form no declaration says.

use ral_core::data::FOValue;
use ral_core::data::datum::{self, Datum, untag};
use ral_core::fact::{ActualValue, DecodeCause, DecodeFailure, Expected, Projection, ValueShape};

use super::{Card, Diff, FileDiff, Mark, Measure, RawBytes, Readout, Span};
use crate::failure::{CardFailure, DecodeRefusal};

/// What the host's own builtins surface; nothing logs it.
#[derive(Datum)]
pub(crate) enum HostSurface {
    Edit(FileDiff),
    Skill(String),
}

impl Card {
    /// The card `v` claims by its tag to be, `None` when it claims none: a
    /// `` `card `` of marks, or one mark alone.
    pub(crate) fn read(v: &FOValue) -> Option<Result<Self, DecodeFailure>> {
        let one = |mark| Self(vec![mark]);
        let read = match untag(v)? {
            ("card", Some(mark @ FOValue::Variant { .. })) => {
                datum::payload("card", Some(mark)).map(one)
            }
            ("card", marks) => datum::payload("card", marks).map(Self),
            _ => match Mark::decode(v) {
                Err(why)
                    if why.path.is_empty()
                        && matches!(*why.cause, DecodeCause::UnknownTag { .. }) =>
                {
                    return None;
                }
                read => read.map(one),
            },
        };
        Some(read.map_err(advised))
    }
}

impl Datum for Card {
    fn encode(self) -> FOValue {
        datum::tag("card", Some(self.0.encode()))
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let card = Self::read(v)
            .unwrap_or_else(|| Err(refused(CardFailure::NotCard(ActualValue::of(v)))))?;
        if card.0.is_empty() {
            return Err(refused(CardFailure::Empty));
        }
        Ok(card)
    }
}

/// What is wrong with `v`, where its tag claims a card, an edit or a skill.
pub(crate) fn fault(v: &FOValue) -> Option<DecodeFailure> {
    match untag(v)?.0 {
        "edit" | "skill" => HostSurface::decode(v).err().map(advised),
        _ => Card::read(v)?.err(),
    }
}

/// The card of a value no surface class knows: its printing.
pub(crate) fn printed_card(v: &FOValue) -> Card {
    let printed = ral_core::Value::from(v.clone()).to_string();
    Card(vec![Mark::Text {
        spans: vec![Span::plain(printed)],
    }])
}

fn refused(why: CardFailure) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Card(why)))
}

/// Text where a number belongs has advice of its own.
fn advised(why: DecodeFailure) -> DecodeFailure {
    match (why.cause.as_ref(), why.path.last()) {
        (
            DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::Int),
                found: ActualValue::Text(_),
            },
            Some(Projection::Field(field)),
        ) => refused(CardFailure::TextForNumber(field.clone())),
        _ => why,
    }
}

/// `[label:, value:, …]`: the readout's fields stand beside the label.
impl Datum for Measure {
    fn encode(self) -> FOValue {
        let Readout { value, max, unit } = self.readout;
        let fields = [
            Some(("label".into(), self.label.encode())),
            Some(("value".into(), value.encode())),
            max.map(|max| ("max".into(), max.encode())),
            unit.map(|unit| ("unit".into(), unit.encode())),
        ];
        datum::record_map(fields.into_iter().flatten().collect())
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        datum::exact_keys(v, &["label", "value", "max", "unit"])?;
        let readout = Readout {
            value: datum::field(v, "value")?,
            max: datum::optional_field(v, "max")?,
            unit: datum::optional_field(v, "unit")?,
        };
        let label = datum::field(v, "label")?;
        Ok(Self { label, readout })
    }
}

/// `[path:, hunks:, …]`: the diff's fields stand beside the path. A count left
/// out is that of the rows kept.
impl Datum for FileDiff {
    fn encode(self) -> FOValue {
        datum::record_map(vec![
            ("path".into(), self.path.encode()),
            ("hunks".into(), self.diff.hunks.encode()),
            ("added".into(), self.diff.added.encode()),
            ("removed".into(), self.diff.removed.encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        datum::exact_keys(v, &["path", "hunks", "added", "removed"])?;
        let count = |name| datum::optional_field(v, name).map(Option::unwrap_or_default);
        let diff = Diff::carrying(
            datum::field(v, "hunks")?,
            count("added")?,
            count("removed")?,
        );
        let path = datum::field(v, "path")?;
        Ok(Self { path, diff })
    }
}

impl Datum for RawBytes {
    fn encode(self) -> FOValue {
        FOValue::Bytes { value: self.0 }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        match v {
            FOValue::Bytes { value } => Ok(value.clone()),
            FOValue::String { value } => Ok(value.clone().into_bytes()),
            _ => Vec::<u8>::decode(v),
        }
        .map(Self)
    }
}

#[cfg(test)]
mod tests;
