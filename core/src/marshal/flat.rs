//! The marshalled form: flat-DAG rows in topological order, each naming only
//! earlier rows. A flat value carries its tag spine and scalar separately.

use super::Unadmitted;
use crate::data::json::RawDatum;
use crate::data::{Finite, Str};
use crate::ir::Comp;
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{DynamicEnv, FrameKind, Terms};
use crate::source::SourceDb;
use crate::ty::Scheme;
use serde::{Deserialize, Serialize};

pub(super) type RowId = u32;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Flat {
    pub rows: Vec<Row>,
    pub env: Option<RowId>,
    pub context: RawDatum<DynamicEnv<()>>,
    pub handlers: Vec<Frame>,
    pub sources: SourceDb,
    pub terms: Terms,
    pub grant: RawDatum<SpawnGrant>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Row {
    /// An environment: each name once.
    Env(Vec<(String, Binding)>),
    List(Vec<FlatValue>),
    /// Key-ordered map entries: ascending and distinct.
    Map(Vec<(String, FlatValue)>),
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Binding {
    pub value: FlatValue,
    pub scheme: Option<Unadmitted<Scheme>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Frame {
    pub entries: Vec<(String, FlatValue)>,
    pub catch_all: Option<FlatValue>,
    pub kind: FrameKind,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct FlatValue {
    pub tags: Vec<String>,
    #[serde(rename = "foot")]
    pub scalar: FlatScalar,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum FlatScalar {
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
