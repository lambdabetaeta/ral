//! The board: what the agents of an exarchate have said, in a `SQLite` file beside its log.

use crate::app::BOARD;
use crate::failure::BoardFailure;
use crate::record::posting::Posting;
use crate::record::{AgentId, PostId, PostingId};
use ral_core::data::datum::Datum;
use ral_core::data::json::{JsonFormat, from_slice, serialize_structural};
use ral_core::own::{OwnDir, OwnError};
use ral_core::sync::LockExt;
use ral_core::ty::Typed;
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, Params, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// The most bytes that a post's text and value may have together.
const LARGEST: usize = 1 << 20;

/// The most posts of one answer.
pub const PAGE: usize = 20;

const SETUP: &str = "
PRAGMA journal_mode = DELETE;
PRAGMA synchronous = EXTRA;
PRAGMA fullfsync = ON;
-- The lock is taken here and kept, lest a process that only reads the file hold up every post.
PRAGMA locking_mode = EXCLUSIVE;
BEGIN EXCLUSIVE;
-- `said` is the posting as JSON, but for its ID.
CREATE TABLE IF NOT EXISTS post (id INTEGER PRIMARY KEY, said TEXT NOT NULL) STRICT;
COMMIT;";

const INSERT: &str = "INSERT INTO post
VALUES (max(?1, (SELECT coalesce(max(id), 0) + 1 FROM post)), ?2) RETURNING id";

/// Whether a post is shown to agent `?1`.
const VISIBLE: &str = "(said->>'audience' = 'public' OR said->>'author' = ?1
    OR ?1 IN (SELECT value FROM json_each(said, '$.mentions')))";

/// The posts of an exarchate. Whoever holds its lock may take the exarchate's, never the other way.
pub(crate) struct Board {
    dir: OwnDir,
    /// Opened at the first use, or why the board is shut.
    db: Mutex<Result<Option<Connection>, String>>,
}

/// What a person reads at one time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Posts {
    All,
    /// A theme, without `#`, in lower case.
    Tag(String),
    By(AgentId),
    /// What this post answers, the post, and what answers it.
    Thread(PostingId),
}

/// At most [`PAGE`] posts: those before one, or the newest, from the newest down; or those after
/// one, from the oldest up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Page {
    Before(Option<PostingId>),
    After(PostingId),
}

/// The posts that an agent browses.
#[derive(Datum, Typed)]
pub(crate) enum Of {
    All,
    /// Those that tag the reader.
    Mentions,
    Tag(String),
}

/// Which posts an agent asks for.
pub(crate) enum Topic {
    Of(Of),
    Id(PostingId),
    /// The reader's own posts that answer the request at this line.
    Answers(PostId),
}

fn number(n: u64) -> Value {
    Value::Integer(n.cast_signed())
}

impl From<rusqlite::Error> for BoardFailure {
    fn from(why: rusqlite::Error) -> Self {
        Self::Unusable(why.to_string())
    }
}

impl From<OwnError> for BoardFailure {
    fn from(why: OwnError) -> Self {
        Self::Unusable(why.to_string())
    }
}

impl Board {
    pub(crate) const fn new(dir: OwnDir) -> Self {
        let db = Mutex::new(Ok(None));
        Self { dir, db }
    }

    /// Make `new` durable, under its ID or the next that is free; then `tell` of it, before any
    /// other post is made.
    pub(crate) fn post<T>(
        &self,
        mut new: Posting,
        tell: impl FnOnce(Posting) -> T,
    ) -> Result<T, BoardFailure> {
        let json = |value| serialize_structural(value, JsonFormat::Compact).len();
        if new.text.len() + new.value.as_ref().map_or(0, json) > LARGEST {
            return Err(BoardFailure::TooLong);
        }
        let least = std::mem::take(&mut new.id).0.cast_signed();
        let said = String::from_utf8(serialize_structural(&new, JsonFormat::Compact))
            .expect("JSON is UTF-8");
        let mut db = self.db.lock_ignore_poison();
        if matches!(*db, Ok(None)) {
            drop(self.dir.append(BOARD)?);
        }
        let transaction = (self.connection(&mut db)?)
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id: i64 = transaction.query_row(INSERT, params![least, said], |row| row.get(0))?;
        if let Err(why) = transaction.commit() {
            // It may stand, whatever the fault.
            let why = format!(
                "a post could not be committed ({why}); it may stand all the same, and a resume \
                 tells of it if it does"
            );
            *db = Err(why.clone());
            return Err(BoardFailure::Unusable(why));
        }
        let id = PostingId(id.cast_unsigned());
        let told = tell(Posting { id, ..new });
        drop(db);
        Ok(told)
    }

    /// The person's question: of all posts, those `of` that `page` asks for.
    pub(crate) fn read(&self, of: &Posts, page: &Page) -> Result<Vec<Posting>, BoardFailure> {
        let (clause, key) = match of {
            Posts::All => ("?1 IS NULL", Value::Null),
            Posts::Tag(theme) => (
                "?1 IN (SELECT value FROM json_each(said, '$.themes'))",
                Value::Text(theme.clone()),
            ),
            Posts::By(author) => ("said->>'author' = ?1", number(author.get())),
            Posts::Thread(PostingId(id)) => (
                "(id = ?1 OR said->>'$.answers[1]' = ?1
                    OR id = (SELECT said->>'$.answers[1]' FROM post WHERE id = ?1))",
                number(*id),
            ),
        };
        let signed = |id: PostingId| id.0.cast_signed();
        let (side, from) = match *page {
            Page::Before(id) => ("id < ?2 ORDER BY id DESC", id.map_or(i64::MAX, signed)),
            Page::After(id) => ("id > ?2 ORDER BY id", signed(id)),
        };
        let rows = format!("{clause} AND {side} LIMIT {PAGE}");
        self.select(&rows, params![key, from])
    }

    /// An agent's question: of what `reader` may see, [`PAGE`] of `topic` before `before`, the
    /// newest first.
    pub(crate) fn find(
        &self,
        reader: AgentId,
        topic: &Topic,
        before: Option<PostingId>,
    ) -> Result<Vec<Posting>, BoardFailure> {
        let (clause, key) = match topic {
            Topic::Of(Of::All) => ("?2 IS NULL", Value::Null),
            Topic::Id(PostingId(id)) => ("id = ?2", number(*id)),
            Topic::Of(Of::Mentions) => (
                "?1 IN (SELECT value FROM json_each(said, '$.mentions'))",
                Value::Null,
            ),
            Topic::Of(Of::Tag(theme)) => (
                "?2 IN (SELECT value FROM json_each(said, '$.themes'))",
                Value::Text(theme.trim_start_matches('#').to_lowercase()),
            ),
            Topic::Answers(line) => (
                "said->>'$.answers[0]' = ?2 AND said->>'author' = ?1",
                number(line.get()),
            ),
        };
        let reader = reader.get().cast_signed();
        let before = before.map_or(i64::MAX, |id| id.0.cast_signed());
        let rows = format!("{VISIBLE} AND {clause} AND id < ?3 ORDER BY id DESC LIMIT {PAGE}");
        self.select(&rows, params![reader, key, before])
    }

    /// The posts after `told`, oldest first.
    pub(crate) fn since(&self, told: PostingId) -> Result<Vec<Posting>, BoardFailure> {
        self.select("id > ?1 ORDER BY id", [told.0.cast_signed()])
    }

    /// The posts that `rows` chooses; none, and nothing made, where there is no file.
    fn select(&self, rows: &str, params: impl Params) -> Result<Vec<Posting>, BoardFailure> {
        let mut db = self.db.lock_ignore_poison();
        if matches!(*db, Ok(None)) && self.dir.try_stat(BOARD)?.is_none() {
            return Ok(Vec::new());
        }
        let found: Vec<(i64, String)> = (self.connection(&mut db)?)
            .prepare(&format!("SELECT id, said FROM post WHERE {rows}"))?
            .query_map(params, |row| row.try_into())?
            .collect::<Result<_, _>>()?;
        drop(db);
        (found.into_iter())
            .map(|(id, said)| {
                let id = PostingId(id.cast_unsigned());
                from_slice(said.as_bytes())
                    .map(|posting| Posting { id, ..posting })
                    .map_err(|why| BoardFailure::Unusable(format!("post {id} is damaged: {why}")))
            })
            .collect()
    }

    /// The connection, opened if it is not; the file must be there.
    fn connection<'a>(
        &self,
        db: &'a mut Result<Option<Connection>, String>,
    ) -> Result<&'a mut Connection, BoardFailure> {
        let open = (db.as_mut()).map_err(|why| BoardFailure::Unusable(why.clone()))?;
        if open.is_none() {
            let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW;
            let path = self.dir.position().as_path().join(BOARD);
            let made = Connection::open_with_flags(path, flags)?;
            made.execute_batch(SETUP)?;
            *open = Some(made);
        }
        Ok(open.as_mut().expect("opened above"))
    }
}

#[cfg(test)]
impl Board {
    pub(crate) fn shut(&self) {
        *self.db.lock_ignore_poison() = Err("shut by a test".into());
    }
}

#[cfg(test)]
mod tests;
