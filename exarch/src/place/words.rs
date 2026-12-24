//! The first line that a far exarch says: its engine protocol's version, then a datum.

use crate::failure::{PlaceFailure, one_line};
use crate::record::Here;
use ral_core::data::datum::Datum;
use ral_core::data::json::from_datum_slice;
#[cfg(target_os = "linux")]
use ral_core::data::json::to_datum_vec;
use ral_core::protocol::PROTOCOL_VERSION;
use ral_core::{record, variant};

/// What `exarch place run` says before the engine's first frame.
#[derive(Debug)]
pub(super) struct Greeting {
    pub(super) here: Here,
    pub(super) scratch: String,
}
record!(Greeting {
    here: "here",
    scratch: "scratch"
});

/// What `exarch place end` says, of each engine in the order of the asking.
#[derive(Debug)]
pub(super) struct Verdict {
    pub(super) here: Here,
    pub(super) engines: Vec<Mark>,
}
record!(Verdict {
    here: "here",
    engines: "engines"
});

/// What the file of an engine's id shows.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Mark {
    /// Its keeper still holds the lock.
    Kept,
    /// The lock is free, and this is written there: the secret, if its keeper swept.
    Free(String),
    /// There is no such file.
    Nothing,
}
variant!(Mark { Kept: "kept", Free(String): "free", Nothing: "nothing" });

/// The one line that a far exarch says before anything else.
const SPEAKER: &str = "exarch";

#[cfg(target_os = "linux")]
pub(super) fn spoken(said: impl Datum) -> Vec<u8> {
    let mut line = format!("{SPEAKER} {PROTOCOL_VERSION} ").into_bytes();
    line.extend(to_datum_vec(said));
    line.push(b'\n');
    line
}

/// What the first line says. The version comes first and alone, so that any other version's line
/// is refused by its version.
pub(super) fn heard<T: Datum>(line: &str) -> Result<T, PlaceFailure> {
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
