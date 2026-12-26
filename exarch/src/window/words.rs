//! What crosses between a window and the run: a stream of lines. A line of the
//! log goes byte for byte and begins `{"sum":`; every other word is one JSON
//! object on a line, tagged by its kind, which is never `sum`.

use crate::card::Card;
use crate::port::{Read, Rewrite};
use crate::provider::Named;
use crate::record::{AgentId, AgentState, Cursor, FolderChange, JobId, Resumed, Token};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};

/// Of the log's lines and of these words.
pub(crate) const SHAPE: u32 = 10;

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
    /// Read the accounts anew, and use `gone` no more from now on.
    Accounts {
        gone: Option<String>,
    },
    /// End the run.
    Quit {},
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
    Folder(FolderChange),
    Recall,
    Stop(JobId),
}

impl fmt::Display for Asking {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Post(text) => write!(f, "the prompt: {text}"),
            Self::Read(read) => read.fmt(f),
            Self::Rewrite(rewrite) => rewrite.fmt(f),
            Self::Model(named) => write!(f, "/model {}", named.model),
            Self::Folder(change) => change.fmt(f),
            Self::Recall => f.write_str("taking queued prompts back"),
            Self::Stop(_) => f.write_str("a Stop, which takes queued prompts back"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Down {
    Greeting(Greeting),
    Present(Present),
    /// The log is certified through this line.
    Certified(u64),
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
    /// The run's clock.
    pub(crate) now: u64,
    pub(crate) about: About,
    /// Its first session at work, or else the first that is open.
    pub(crate) session: Option<Session>,
    pub(crate) written: Cursor,
}

/// What stays so of a run while it lives.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct About {
    /// The folder that it was begun in.
    pub(crate) folder: String,
    /// The exarchate's own folder, which holds its log.
    pub(crate) run: String,
    pub(crate) card: Card,
    pub(crate) resumed: BTreeMap<AgentId, Resumed>,
    /// Why no window but its founder's can come to it.
    pub(crate) alone: Option<String>,
}

#[cfg(test)]
impl About {
    pub(crate) fn for_test(resumed: BTreeMap<AgentId, Resumed>) -> Self {
        Self {
            folder: "/w/a-folder".into(),
            run: "/s/a-run".into(),
            card: Card(Vec::new()),
            resumed,
            alone: None,
        }
    }
}

/// `since` is a stamp by the run's clock.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Session {
    pub(crate) model: String,
    pub(crate) state: AgentState,
    pub(crate) since: u64,
}

/// What opens a stream at either end, as far as every shape has it.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Opening {
    Hello { shape: u32 },
    Greeting { shape: u32 },
}

/// The shape of whoever opened a stream with `line`.
pub(super) fn shape_of(line: &[u8]) -> Option<u32> {
    match serde_json::from_slice(line).ok()? {
        Opening::Hello { shape } | Opening::Greeting { shape } => Some(shape),
    }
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

/// The unfinished text: keep so many bytes of it, then add these.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grown {
    pub(crate) keep: usize,
    pub(crate) add: String,
}

/// `since` and `silent` are stamps by the run's clock.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vitals {
    pub state: AgentState,
    pub since: u64,
    pub streamed: u64,
    pub silent: Option<u64>,
    /// Why it could not record.
    pub fault: Option<String>,
    /// Its life has ended, with what went wrong in that.
    pub gone: Option<Vec<String>>,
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
