//! A window and the run exchange a stream of lines. Log lines pass through
//! unchanged and begin `{"sum":`; other lines are JSON objects tagged by a
//! kind other than `sum`.

use super::accounts::{AccountAnswer, AccountQuestion};
use crate::agent_directory::{ContextRead, ContextRewrite, LiveUpdate};
use crate::card::Card;
use crate::provider::PickByName;
use crate::record::{AgentId, AgentState, Cursor, FolderChange, JobId, Resumed, Token};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read, Write};

/// Version of the log format and the window protocol.
pub(crate) const SHAPE: u32 = 24;

/// How every line of the log begins.
pub(super) const LOG_LINE: &[u8] = b"{\"sum\":";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ToRun {
    Hello {
        shape: u32,
        window: Token,
        past: Option<Past>,
    },
    NumberedAction(NumberedAction),
    /// Certify the log up to this line.
    Sync(u64),
    /// Read the accounts anew, and use `gone` no more from now on.
    Accounts {
        gone: Option<String>,
    },
    Ask {
        number: u64,
        question: AccountQuestion,
    },
    /// End the run.
    Quit {},
}

/// What a window already has of the log.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Past {
    /// In a file, from an earlier window: to be sent only what follows, if it is the log's.
    Prefix { bytes: u64, sum: [u8; 32] },
    /// Read by this window, which this life of the run greeted before.
    Rejoin(Rejoin),
}

/// The length and hash of all that `from` has.
pub(super) fn measured(from: impl Read) -> io::Result<(u64, [u8; 32])> {
    let mut hasher = blake3::Hasher::new();
    let _ = hasher.update_reader(from)?;
    Ok((hasher.count(), hasher.finalize().into()))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rejoin {
    /// The number of its last action: up to that, what has not been taken is void.
    pub(crate) sent: u64,
    /// How many bytes of the log it has read.
    pub(crate) read_to: u64,
    /// How many troubles it was told, or came too late for.
    pub(crate) troubles: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NumberedAction {
    pub(crate) number: u64,
    pub(crate) agent: AgentId,
    pub(crate) action: SentAction,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SentAction {
    Post(String),
    ContextRead(ContextRead),
    ContextRewrite(ContextRewrite),
    Model(PickByName),
    Folder(FolderChange),
    Recall,
    Stop(Option<JobId>),
    /// To the change of a config file that the agent asked for in `line`.
    Answer {
        line: u64,
        yes: bool,
    },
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
            Self::Answer { yes: true, .. } => f.write_str("your yes to a change of the config"),
            Self::Answer { yes: false, .. } => f.write_str("your no to a change of the config"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ToWindow {
    Greeting(Greeting),
    /// Instead of a greeting: why this window cannot have the run.
    Refused(String),
    LiveUpdate(LiveUpdate),
    /// The log is certified through this line.
    Certified(u64),
    Declined {
        action: u64,
        why: String,
    },
    /// To this window's [`ToRun::Ask`] of that number, in one or more parts.
    Answer {
        number: u64,
        answer: AccountAnswer,
    },
    Trouble(String),
    /// The link lives, though there is nothing to tell.
    Beat {},
    /// The last message from the run.
    Ended {},
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Greeting {
    pub(crate) shape: u32,
    /// The run's clock.
    pub(crate) now: u64,
    pub(crate) run_info: RunInfo,
    /// Its first session at work, or else the first that is open.
    pub(crate) session: Option<Session>,
    pub(crate) written: Cursor,
    /// The log is certified through this line.
    pub(crate) certified: u64,
    /// Who is open at `written`, but for those whose root was cut, which no line says.
    pub(crate) open: BTreeSet<AgentId>,
    /// How many troubles were before this window's time.
    pub(crate) troubles: usize,
    /// The window's [`Past::Prefix`] is the log's: what follows it is sent.
    pub(crate) agreed: bool,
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

/// Write `word` on a line of its own.
pub(super) fn send(out: &mut impl Write, word: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(word)?;
    line.push(b'\n');
    out.write_all(&line)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
