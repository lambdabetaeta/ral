//! A window and the run exchange a stream of lines. Log lines pass through
//! unchanged and begin `{"sum":`; other lines are JSON objects tagged by a
//! kind other than `sum`.

use crate::agent_directory::{ContextRead, ContextRewrite};
use crate::card::Card;
use crate::provider::Named;
use crate::record::{AgentId, AgentState, Cursor, FolderChange, JobId, Resumed, Token};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};

/// Version of the log format and the window protocol.
pub(crate) const SHAPE: u32 = 12;

/// How every line of the log begins.
pub(super) const LOG_LINE: &[u8] = b"{\"sum\":";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ToRun {
    Hello {
        shape: u32,
        window: Token,
    },
    #[serde(rename = "act")]
    NumberedAction(NumberedAction),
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
pub(crate) struct NumberedAction {
    pub(crate) number: u64,
    pub(crate) agent: AgentId,
    #[serde(rename = "deed")]
    pub(crate) action: SentAction,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SentAction {
    Post(String),
    #[serde(rename = "read")]
    ContextRead(ContextRead),
    #[serde(rename = "rewrite")]
    ContextRewrite(ContextRewrite),
    Model(Named),
    Folder(FolderChange),
    Recall,
    Stop(JobId),
}

impl fmt::Display for SentAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Post(text) => write!(f, "the prompt: {text}"),
            Self::ContextRead(read) => read.fmt(f),
            Self::ContextRewrite(rewrite) => rewrite.fmt(f),
            Self::Model(named) => write!(f, "/model {}", named.model),
            Self::Folder(change) => change.fmt(f),
            Self::Recall => f.write_str("taking queued prompts back"),
            Self::Stop(_) => f.write_str("a Stop, which takes queued prompts back"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ToWindow {
    Greeting(Greeting),
    #[serde(rename = "present")]
    LiveUpdate(LiveUpdate),
    /// The log is certified through this line.
    Certified(u64),
    Declined {
        #[serde(rename = "act")]
        action: u64,
        why: String,
    },
    Trouble(String),
    /// The last message from the run.
    #[serde(rename = "over")]
    Ended {},
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Greeting {
    pub(crate) shape: u32,
    /// The run's clock.
    pub(crate) now: u64,
    #[serde(rename = "about")]
    pub(crate) run_info: RunInfo,
    /// Its first session at work, or else the first that is open.
    pub(crate) session: Option<Session>,
    pub(crate) written: Cursor,
}

/// Facts fixed for the whole run.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunInfo {
    /// The folder that it was begun in.
    pub(crate) folder: String,
    /// The exarchate's own folder, which holds its log.
    pub(crate) run: String,
    pub(crate) card: Card,
    pub(crate) resumed: BTreeMap<AgentId, Resumed>,
    /// Why no other window can attach.
    pub(crate) alone: Option<String>,
}

#[cfg(test)]
impl RunInfo {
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

/// The part of either end's opening message that every shape has.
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

/// One agent's current state that the log does not record.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiveUpdate {
    pub(crate) agent: AgentId,
    pub(crate) answer: TextUpdate,
    pub(crate) thought: TextUpdate,
    pub(crate) vitals: Vitals,
}

/// The unfinished text: keep so many bytes of it, then add these.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TextUpdate {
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
pub(super) fn send(out: &mut impl Write, word: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(word)?;
    line.push(b'\n');
    out.write_all(&line)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
