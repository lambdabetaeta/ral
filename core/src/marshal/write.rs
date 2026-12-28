//! Assign row IDs after their dependencies in the runtime DAG.

use super::flat::{self, Flat, FlatScalar, FlatValue, Row, RowId};
use crate::data::json::RawDatum;
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{Env, HandlerFrame, ListRef, MapRef, SessionImage, Value, View};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

pub(super) fn flatten(image: SessionImage, grant: &SpawnGrant) -> Flat {
    let SessionImage {
        env,
        dynamic_env,
        sources,
        terms,
    } = image;
    let mut writer = Writer::default();
    writer.visit(Node::Env(&env));
    for frame in &dynamic_env.handlers {
        let arms = frame.arms().iter().map(|(_, thunk)| thunk);
        for value in arms.chain(frame.catch_all()) {
            if let Some(node) = node_of(value) {
                writer.visit(node);
            }
        }
    }
    let handlers = dynamic_env
        .handlers
        .iter()
        .map(|frame| {
            let arm = |(name, thunk): &(String, Value)| (name.clone(), writer.value(thunk));
            match frame {
                HandlerFrame::Within { arms, catch_all } => HandlerFrame::Within {
                    arms: arms.iter().map(arm).collect(),
                    catch_all: catch_all.as_ref().map(|thunk| writer.value(thunk)),
                },
                HandlerFrame::Persistent(bound) => HandlerFrame::Persistent(arm(bound)),
            }
        })
        .collect();
    Flat {
        env: writer.env_id(&env),
        rows: writer.rows,
        context: RawDatum::from_datum(dynamic_env.map_handlers(drop)),
        handlers,
        sources,
        terms,
        grant: RawDatum::from_datum(grant.clone()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum NodeKey {
    Env(NonZeroUsize),
    /// `0` keys the empty list (`None`); every non-empty list uses its `Arc` address.
    List(usize),
    /// `0` keys the empty map (`None`); every non-empty map uses its `Arc` address.
    Map(usize),
}

#[derive(Clone, Copy)]
enum Node<'a> {
    Env(&'a Env),
    List(ListRef<'a>),
    Map(MapRef<'a>),
}

impl Node<'_> {
    fn key(self) -> Option<NodeKey> {
        match self {
            Self::Env(env) => env.addr().map(NodeKey::Env),
            Self::List(list) => Some(NodeKey::List(list.alloc_addr())),
            Self::Map(map) => Some(NodeKey::Map(map.alloc_addr())),
        }
    }
}

fn node_of(value: &Value) -> Option<Node<'_>> {
    match value.foot().view() {
        View::List(list) => Some(Node::List(list)),
        View::Map(map) => Some(Node::Map(map)),
        View::Thunk { env, .. } => env.addr().map(|_| Node::Env(env)),
        View::Unit
        | View::Bool(_)
        | View::Int(_)
        | View::Float(_)
        | View::String(_)
        | View::Bytes(_)
        | View::Builtin(_)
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
    rows: Vec<Row>,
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

    fn row(&self, node: Node<'_>) -> Row {
        match node {
            Node::Env(env) => Row::Env(
                env.iter()
                    .map(|(name, binding)| {
                        (
                            name.to_string(),
                            flat::Binding {
                                value: self.value(&binding.value),
                                scheme: binding.scheme.clone().map(Into::into),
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
        }
    }

    fn value(&self, value: &Value) -> FlatValue {
        let (labels, scalar) = value.peel_variants();
        let tags = labels.into_iter().map(ToString::to_string).collect();
        let scalar = match scalar.view() {
            View::Unit => FlatScalar::Unit,
            View::Bool(b) => FlatScalar::Bool(b),
            View::Int(n) => FlatScalar::Int(n),
            View::Float(f) => FlatScalar::Float(f),
            View::String(s) => FlatScalar::String(s.clone()),
            View::Bytes(b) => FlatScalar::Bytes(b.to_base64()),
            View::List(list) => FlatScalar::List(self.ids[&NodeKey::List(list.alloc_addr())]),
            View::Map(map) => FlatScalar::Map(self.ids[&NodeKey::Map(map.alloc_addr())]),
            View::Thunk { comp, env } => FlatScalar::Thunk {
                comp: Arc::clone(comp).into(),
                env: self.env_id(env),
            },
            View::Builtin(entry) => FlatScalar::Builtin(entry.decl.name.to_string()),
            View::Handle(handle) => FlatScalar::Handle(handle.title().into()),
            View::Variant { .. } => unreachable!("peel_variants stripped the tag spine"),
        };
        FlatValue { tags, scalar }
    }
}
