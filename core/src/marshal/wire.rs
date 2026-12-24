//! The marshalled form: flat-DAG rows in topological order, each naming only
//! earlier rows; a wire value carries a flat tag spine and a non-recursive foot.

use super::Unadmitted;
use crate::data::json::RawDatum;
use crate::data::{Finite, Str};
use crate::ir::Comp;
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{DynamicEnv, FrameKind, Terms};
use crate::source::SourceDb;
use crate::ty::{Fixings, Scheme};
use serde::{Deserialize, Serialize};

pub(super) type RowId = u32;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Wire {
    pub rows: Vec<Row>,
    pub env: Option<RowId>,
    pub context: RawDatum<DynamicEnv<()>>,
    pub handlers: Vec<Frame>,
    pub sources: SourceDb,
    pub terms: Terms,
    pub fixings: Fixings,
    pub grant: RawDatum<SpawnGrant>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Row {
    /// An environment: each name once.
    Env(Vec<(String, Binding)>),
    List(Vec<WireValue>),
    /// Key-ordered map entries: ascending and distinct.
    Map(Vec<(String, WireValue)>),
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Binding {
    pub value: WireValue,
    pub scheme: Option<Unadmitted<Scheme>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Frame {
    pub entries: Vec<(String, WireValue)>,
    pub catch_all: Option<WireValue>,
    pub kind: FrameKind,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WireValue {
    pub tags: Vec<String>,
    pub foot: Foot,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Foot {
    Unit,
    Bool(bool),
    Int(i64),
    Float(Finite),
    String(Str),
    Bytes(String),
    List(RowId),
    Map(RowId),
    Thunk {
        comp: Unadmitted<Comp>,
        env: Option<RowId>,
    },
    /// A builtin's name, resolved against the child's Σ.
    Builtin(String),
    /// A handle's title; it arrives withheld.
    Handle(String),
}
