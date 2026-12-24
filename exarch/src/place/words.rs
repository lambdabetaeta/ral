//! The first line that a far exarch says: its engine protocol's version, then a datum.

use crate::failure::{PlaceFailure, one_line};
use ral_core::data::datum::Datum;
use ral_core::data::json::from_datum_slice;
#[cfg(target_os = "linux")]
use ral_core::data::json::to_datum_vec;
use ral_core::protocol::PROTOCOL_VERSION;
use ral_core::{record, variant};

/// Which machine answers, and which life of it: a boot of its kernel, and in a container a
/// start of process 1, where that can be seen. No process outlives a life.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Here {
    pub(super) machine: String,
    pub(super) boot: String,
    pub(super) init: Option<String>,
}
record!(Here {
    machine: "machine",
    boot: "boot",
    init?: "init",
});

impl Here {
    /// Whether this is the machine of `then` in another life, for certain.
    pub(super) fn is_reborn(&self, then: &Self) -> bool {
        let init = |here: &Self| here.init.clone();
        self.machine == then.machine
            && (self.boot != then.boot
                || init(self)
                    .zip(init(then))
                    .is_some_and(|(now, then)| now != then))
    }
}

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

/// What `exarch place end` says.
#[derive(Debug)]
pub(super) struct Verdict {
    pub(super) here: Here,
    pub(super) engine: Left,
}
record!(Verdict {
    here: "here",
    engine: "engine"
});

/// What the file of an engine's id shows.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Left {
    /// Its keeper still holds the lock.
    Kept,
    /// The lock is free, and this is written there: the secret, if its keeper swept.
    Free(String),
    /// There is no such file.
    Nothing,
}
variant!(Left { Kept: "kept", Free(String): "free", Nothing: "nothing" });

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
