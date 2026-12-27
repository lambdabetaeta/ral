//! The envelope borrows commit syntax; sealing never reconstructs input bytes.

use super::{Checksum, DecodeFailure, Line, Range, Unsealed};
use ral_core::data::json::{
    JsonDocument, JsonFormat, JsonRef, decode_structural, serialize_structural,
};
use ral_core::fact::{DecodeCause, JsonShape};
use serde::{Deserialize, Serialize};

/// The timestamp and payload covered by a line's checksum.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Body<L> {
    pub(super) at_unix_ms: u64,
    pub(super) line: L,
}

#[derive(Debug)]
pub(super) struct SealedLine<'a> {
    document: JsonDocument<'a>,
    pub(super) sum: Checksum,
    commit: Range<usize>,
}

impl SealedLine<'_> {
    pub(super) fn body(&self) -> JsonRef<'_, '_> {
        self.document
            .root()
            .members()
            .expect("checked envelope")
            .map(|(_, value)| value)
            .find(|value| value.byte_range() == self.commit)
            .expect("checked commit range")
    }
}

/// Syntax and the complete envelope precede seal spelling and body validation.
pub(super) fn unseal(line: &[u8]) -> Result<SealedLine<'_>, Unsealed> {
    let document = JsonDocument::parse(line).map_err(Unsealed::Syntax)?;
    let (sealed, commit) = envelope(document.root()).map_err(Unsealed::Shape)?;
    let actual = Checksum::of(commit.source());
    if sealed != actual.to_string() {
        return Err(Unsealed::Sum { sealed, actual });
    }
    let commit = commit.byte_range();
    Ok(SealedLine {
        document,
        sum: actual,
        commit,
    })
}

fn envelope<'d, 'a>(value: JsonRef<'d, 'a>) -> Result<(String, JsonRef<'d, 'a>), DecodeFailure> {
    let members = value.members().ok_or_else(|| {
        DecodeFailure::new(DecodeCause::JsonShape {
            expected: vec![JsonShape::Object],
            found: value.shape(),
        })
    })?;
    let duplicate = |key: &str| DecodeFailure::new(DecodeCause::DuplicateField(key.into()));
    let missing = |key: &str| DecodeFailure::new(DecodeCause::MissingField(key.into()));
    let mut sum = None;
    let mut commit = None;
    for (key, value) in members {
        match key {
            "sum" => {
                if sum.is_some() {
                    return Err(duplicate(key));
                }
                sum = Some(decode_structural::<String>(value).map_err(|e| e.field(key))?);
            }
            "commit" => {
                if commit.is_some() {
                    return Err(duplicate(key));
                }
                commit = Some(value);
            }
            _ => {
                return Err(DecodeFailure::new(DecodeCause::UnknownField {
                    field: key.into(),
                    offered: vec!["sum".into(), "commit".into()],
                }));
            }
        }
    }
    Ok((
        sum.ok_or_else(|| missing("sum"))?,
        commit.ok_or_else(|| missing("commit"))?,
    ))
}

/// A sealed line, as tests write one.
#[cfg(test)]
pub(super) fn seal(at_unix_ms: u64, line: &Line) -> (Checksum, Vec<u8>) {
    enclose(&encode(at_unix_ms, line))
}

/// A line's body, whose one encoding is both hashed and written.
pub(super) fn encode(at_unix_ms: u64, line: &Line) -> Vec<u8> {
    serialize_structural(&Body { at_unix_ms, line }, JsonFormat::Compact)
}

/// The line holding an already-encoded body.
pub(super) fn enclose(commit: &[u8]) -> (Checksum, Vec<u8>) {
    let sum = Checksum::of(commit);
    let mut line = format!(r#"{{"sum":"{sum}","commit":"#).into_bytes();
    line.extend_from_slice(commit);
    line.push(b'}');
    (sum, line)
}

#[cfg(test)]
pub(super) fn sealed_fixture(commit: &[u8]) -> Vec<u8> {
    enclose(commit).1
}

#[cfg(test)]
pub(super) mod tests;
