//! What crosses between a window and the run: a stream of lines. A line of the
//! log goes byte for byte and begins `{"sum":`; every other word is one JSON
//! object on a line, tagged by its kind, which is never `sum`.

use crate::card::Card;
use crate::port::{Read, Rewrite};
use crate::provider::Named;
use crate::record::{AgentId, AgentState, Cursor, JobId, Resumed, Token};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Write};

/// Of the log's lines and of these words.
pub(crate) const SHAPE: u32 = 1;

/// How every line of the log begins.
pub(super) const LOG_LINE: &[u8] = b"{\"sum\":";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Up {
    Hello {
        shape: u32,
        window: Token,
    },
    Act(Act),
    /// Certify the log up to this line.
    Sync(u64),
    Quit {
        life: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Act {
    pub(crate) number: u64,
    pub(crate) agent: AgentId,
    pub(crate) deed: Asking,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Asking {
    Post(String),
    Read(Read),
    Rewrite(Rewrite),
    Model(Named),
    Recall { life: u64 },
    Stop { life: u64, job: JobId },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Down {
    Greeting(Greeting),
    Present(Present),
    Certified(Cursor),
    Declined {
        act: u64,
        why: String,
    },
    Trouble(String),
    /// The run is over; the last word.
    Over {},
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Greeting {
    pub(crate) shape: u32,
    pub(crate) life: u64,
    /// The run's clock.
    pub(crate) now: u64,
    pub(crate) card: Card,
    pub(crate) resumed: BTreeMap<AgentId, Resumed>,
    pub(crate) written: Cursor,
}

/// What no line says of one agent, as it is now.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Present {
    pub(crate) agent: AgentId,
    pub(crate) answer: Grown,
    pub(crate) thought: Grown,
    pub(crate) vitals: Vitals,
}

/// The unfinished line: keep so many bytes of it, then add these.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grown {
    pub(crate) keep: usize,
    pub(crate) add: String,
}

/// `since` and `silent` are stamps by the run's clock.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Vitals {
    pub(crate) state: AgentState,
    pub(crate) since: u64,
    pub(crate) streamed: u64,
    pub(crate) silent: Option<u64>,
    /// Why it could not record.
    pub(crate) fault: Option<String>,
    pub(crate) gone: bool,
}

/// Write `word` on a line of its own.
pub(super) fn say(out: &mut impl Write, word: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(word)?;
    line.push(b'\n');
    out.write_all(&line)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
