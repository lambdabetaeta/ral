//! The marshalled form: flat-DAG rows in topological order, each naming only
//! earlier rows; a wire value carries a flat tag spine and a non-recursive foot.

use crate::data::json::RawDatum;
use crate::data::{Finite, Str};
use crate::ir::{Comp, IrData, Val};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{DynamicEnv, FrameKind, Terms};
use crate::source::{SourceDb, Spanned};
use crate::syntax::Name;
use crate::ty::{Fixings, RawGraph, RawSite};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RawData {}

impl IrData for RawData {
    /// Checked by `Scheme::new` once decoded.
    type Scheme = RawGraph;
    /// Checked by `Site::new` once decoded.
    type Site = RawSite;
    /// Pairs as written: any order, any repeat, until admission.
    type Fields = Vec<(Name, Spanned<Val<Self>>)>;
}

pub(super) type RowId = u32;

#[derive(Debug, Serialize, Deserialize)]
#[serde(bound = "")]
pub(super) struct Wire<D: IrData = RawData> {
    pub rows: Vec<Row<D>>,
    pub env: Option<RowId>,
    pub context: RawDatum<DynamicEnv<()>>,
    pub handlers: Vec<Frame<D>>,
    pub sources: SourceDb,
    pub terms: Terms,
    pub fixings: Fixings,
    pub grant: RawDatum<SpawnGrant>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(bound = "")]
pub(super) enum Row<D: IrData = RawData> {
    /// An environment: each name once.
    Env(Vec<(String, Binding<D>)>),
    List(Vec<WireValue<D>>),
    /// Key-ordered map entries: ascending and distinct.
    Map(Vec<(String, WireValue<D>)>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(bound = "")]
pub(super) struct Binding<D: IrData = RawData> {
    pub value: WireValue<D>,
    pub scheme: Option<D::Scheme>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(bound = "")]
pub(super) struct Frame<D: IrData = RawData> {
    pub entries: Vec<(String, WireValue<D>)>,
    pub catch_all: Option<WireValue<D>>,
    pub kind: FrameKind,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(bound = "")]
pub(super) struct WireValue<D: IrData = RawData> {
    pub tags: Vec<String>,
    pub foot: Foot<D>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(bound = "")]
pub(super) enum Foot<D: IrData = RawData> {
    Unit,
    Bool(bool),
    Int(i64),
    Float(Finite),
    String(Str),
    Bytes(String),
    List(RowId),
    Map(RowId),
    Thunk {
        comp: Comp<D>,
        env: Option<RowId>,
    },
    /// A builtin's name, resolved against the child's Σ.
    Builtin(String),
    /// A handle's title; it arrives withheld.
    Handle(String),
}
