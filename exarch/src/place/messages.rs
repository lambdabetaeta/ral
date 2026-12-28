//! The first line that a far exarch says: its engine protocol's version, then a datum.

use crate::failure::{PlaceFailure, one_line};
use crate::record::MachineBoot;
use ral_core::data::datum::Datum;
use ral_core::data::json::from_datum_slice;
#[cfg(target_os = "linux")]
use ral_core::data::json::to_datum_vec;
use ral_core::protocol::PROTOCOL_VERSION;

/// What `exarch place run` says before the engine's first frame.
#[derive(Debug, Datum)]
pub(super) struct Greeting {
    pub(super) here: MachineBoot,
    pub(super) scratch: String,
}

/// What `exarch place end` says, of each engine in the order of the asking.
#[derive(Debug, Datum)]
pub(super) struct Verdict {
    pub(super) here: MachineBoot,
    pub(super) engines: Vec<LockState>,
}

/// What the file of an engine's id shows.
#[derive(Debug, PartialEq, Eq, Datum)]
pub(super) enum LockState {
    /// Its keeper still holds the lock.
    Kept,
    /// The lock is free, and this is written there: the secret, if its keeper swept.
    Free(String),
    /// There is no such file.
    Nothing,
}

/// The one line that a far exarch says before anything else.
const SPEAKER: &str = "exarch";

#[cfg(target_os = "linux")]
pub(super) fn encode_line(said: impl Datum) -> Vec<u8> {
    let mut line = format!("{SPEAKER} {PROTOCOL_VERSION} ").into_bytes();
    line.extend(to_datum_vec(said));
    line.push(b'\n');
    line
}

/// What the first line says. The version comes first and alone, so that any other version's line
/// is refused by its version.
pub(super) fn decode_line<T: Datum>(line: &str) -> Result<T, PlaceFailure> {
    let garbled = || PlaceFailure::Garbled(one_line(line));
    let (version, said) = line
        .strip_prefix(SPEAKER)
        .and_then(|rest| rest.strip_prefix(' '))
        .and_then(|rest| rest.split_once(' '))
        .ok_or_else(garbled)?;
    match version.parse() {
        Ok(PROTOCOL_VERSION) => from_datum_slice(said.as_bytes()).map_err(|_| garbled()),
        Ok(there) => Err(PlaceFailure::Version {
            here: PROTOCOL_VERSION,
            there,
        }),
        Err(_) => Err(garbled()),
    }
}
