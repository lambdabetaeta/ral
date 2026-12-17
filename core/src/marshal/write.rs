//! One borrowed DAG walk over heap nodes, with row identities assigned after
//! their dependencies.

use super::wire::{self, Foot, Frame, Row, RowId, Wire, WireValue};
use crate::fact::JsonEncodeFailure;
use crate::ir::RuntimeData;
use crate::shell::grant::{RawSpawnGrant, SpawnGrant};
use crate::shell::runtime::{Env, Image, ListRef, MapRef, RawContext, Value, View};
use std::collections::HashMap;
use std::num::NonZeroUsize;

pub(super) fn wire(
    image: Image,
    grant: &SpawnGrant,
) -> Result<Wire<RuntimeData>, JsonEncodeFailure> {
    let Image {
        env,
        context,
        sources,
        terms,
        fixings,
    } = image;
    let mut writer = Writer::default();
    writer.visit(Node::Env(&env));
    for frame in &context.handlers {
        for value in frame
            .entries
            .iter()
            .map(|entry| &entry.thunk)
            .chain(frame.catch_all.as_ref())
        {
            if let Some(node) = node_of(value) {
                writer.visit(node);
            }
        }
    }
    let raw_context = RawContext::from_value_with(&context, |frames| {
        Ok(frames
            .iter()
            .map(|frame| Frame {
                entries: frame
                    .entries
                    .iter()
                    .map(|entry| (entry.name.to_string(), writer.value(&entry.thunk)))
                    .collect(),
                catch_all: frame.catch_all.as_ref().map(|value| writer.value(value)),
                kind: frame.kind,
            })
            .collect())
    })
    .map_err(|error| error.field("context"))?;
    Ok(Wire {
        env: writer.env_id(&env),
        rows: writer.rows,
        context: raw_context,
        sources,
        terms,
        fixings,
        grant: RawSpawnGrant::from_value(grant),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum NodeKey {
    Env(NonZeroUsize),
    /// `0` keys the empty list (`None`); every non-empty list uses its `Arc` address.
    List(usize),
    /// `0` keys the empty map (`None`); every non-empty map uses its `Arc` address.
    Map(usize),
    /// Non-empty partial builtin `supplied` slice, keyed by its shared `Arc<[Value]>` address.
    Supplied(usize),
}

#[derive(Clone, Copy)]
enum Node<'a> {
    Env(&'a Env),
    List(ListRef<'a>),
    Map(MapRef<'a>),
    Supplied(&'a [Value]),
}

impl Node<'_> {
    fn key(self) -> Option<NodeKey> {
        match self {
            Self::Env(env) => env.addr().map(NodeKey::Env),
            Self::List(list) => Some(NodeKey::List(list.alloc_addr())),
            Self::Map(map) => Some(NodeKey::Map(map.alloc_addr())),
            Self::Supplied(supplied) => {
                (!supplied.is_empty()).then(|| NodeKey::Supplied(supplied.as_ptr().addr()))
            }
        }
    }
}

fn node_of(value: &Value) -> Option<Node<'_>> {
    match value.foot().view() {
        View::List(list) => Some(Node::List(list)),
        View::Map(map) => Some(Node::Map(map)),
        View::Thunk { env, .. } => env.addr().map(|_| Node::Env(env)),
        View::Builtin { supplied, .. } if !supplied.is_empty() => Some(Node::Supplied(supplied)),
        View::Unit
        | View::Bool(_)
        | View::Int(_)
        | View::Float(_)
        | View::String(_)
        | View::Bytes(_)
        | View::Builtin { .. }
        | View::Handle(_) => None,
        View::Variant { .. } => unreachable!("Value::foot stripped the tag spine"),
    }
}

enum Visit<'a> {
    Open(Node<'a>),
    Close(Node<'a>, NodeKey),
}

#[derive(Default)]
struct Writer {
    ids: HashMap<NodeKey, RowId>,
    rows: Vec<Row<RuntimeData>>,
}

impl Writer {
    fn visit(&mut self, root: Node<'_>) {
        let mut stack = vec![Visit::Open(root)];
        while let Some(visit) = stack.pop() {
            match visit {
                Visit::Open(node) => {
                    let Some(key) = node.key() else { continue };
                    if self.ids.contains_key(&key) {
                        continue;
                    }
                    stack.push(Visit::Close(node, key));
                    match node {
                        Node::Env(env) => {
                            stack.extend(
                                env.iter()
                                    .filter_map(|(_, binding)| node_of(&binding.value))
                                    .map(Visit::Open),
                            );
                        }
                        Node::List(list) => {
                            stack.extend(list.iter().filter_map(node_of).map(Visit::Open));
                        }
                        Node::Map(map) => {
                            stack.extend(
                                map.iter()
                                    .filter_map(|(_, value)| node_of(value))
                                    .map(Visit::Open),
                            );
                        }
                        Node::Supplied(supplied) => {
                            stack.extend(supplied.iter().filter_map(node_of).map(Visit::Open));
                        }
                    }
                }
                // Runtime values form a DAG: all edges have closed.
                Visit::Close(node, key) => {
                    let row = self.row(node);
                    let id = RowId::try_from(self.rows.len())
                        .expect("a marshalled image has fewer than 2^32 rows");
                    self.rows.push(row);
                    self.ids.insert(key, id);
                }
            }
        }
    }

    /// The row of `env`; `None` for ∅.
    fn env_id(&self, env: &Env) -> Option<RowId> {
        env.addr().map(|addr| self.ids[&NodeKey::Env(addr)])
    }

    fn row(&self, node: Node<'_>) -> Row<RuntimeData> {
        match node {
            Node::Env(env) => Row::Env(
                env.iter()
                    .map(|(name, binding)| {
                        (
                            name.to_string(),
                            wire::Binding {
                                value: self.value(&binding.value),
                                scheme: binding.scheme.clone(),
                            },
                        )
                    })
                    .collect(),
            ),
            Node::List(list) => Row::List(list.iter().map(|item| self.value(item)).collect()),
            Node::Map(map) => Row::Map(
                map.iter()
                    .map(|(key, value)| (key.to_owned(), self.value(value)))
                    .collect(),
            ),
            Node::Supplied(supplied) => {
                Row::List(supplied.iter().map(|item| self.value(item)).collect())
            }
        }
    }

    fn value(&self, value: &Value) -> WireValue<RuntimeData> {
        let (labels, foot) = value.peel_variants();
        let tags = labels.into_iter().map(ToString::to_string).collect();
        let foot = match foot.view() {
            View::Unit => Foot::Unit,
            View::Bool(b) => Foot::Bool(b),
            View::Int(n) => Foot::Int(n),
            View::Float(f) => Foot::Float(f),
            View::String(s) => Foot::String(s.clone()),
            View::Bytes(b) => Foot::Bytes(b.to_base64()),
            View::List(list) => Foot::List(self.ids[&NodeKey::List(list.alloc_addr())]),
            View::Map(map) => Foot::Map(self.ids[&NodeKey::Map(map.alloc_addr())]),
            View::Thunk { comp, env } => Foot::Thunk {
                comp: (**comp).clone(),
                env: self.env_id(env),
            },
            View::Builtin { entry, supplied } => Foot::Builtin {
                name: entry.decl.name.to_string(),
                supplied: (!supplied.is_empty())
                    .then(|| self.ids[&NodeKey::Supplied(supplied.as_ptr().addr())]),
            },
            View::Handle(handle) => Foot::Handle(handle.title().into()),
            View::Variant { .. } => unreachable!("peel_variants stripped the tag spine"),
        };
        WireValue { tags, foot }
    }
}
