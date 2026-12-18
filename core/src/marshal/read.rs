//! Reconstruct rows in wire order; only completed rows can be referenced.

use super::wire::{self, Foot, RawData, Row, RowId, Wire, WireValue};
use crate::builtin::BuiltinEntry;
use crate::data::Bytes;
use crate::data::json::JsonRef;
use crate::fact::{
    DecodeCause, DecodeFailure, Expected, RowDefect, RowKind, ShapeFailure, ValueShape,
};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{
    Binding, Env, HandlerEntry, HandlerFrame, Image, Runtime, Signature, Value, View,
};
use crate::ty::Scheme;
use std::cell::OnceCell;
use std::collections::HashSet;
use std::sync::Arc;

mod ir;

/// Levels of JSON nesting an image may hold, scalars counted.
// 100 linked files (`MAX_SOURCE_DEPTH`) through `Use`, each at most 64 source levels
// (`NESTING_DEPTH_LIMIT`) at under 8 JSON levels each, bounds every image a parent writes;
// `STACK` holds the recursive drop of a raw tree this deep.
pub(super) const NESTING_LIMIT: usize = 65_536;

/// Stack for decoding and dropping a raw tree up to [`NESTING_LIMIT`] deep, whatever
/// the thread's own.
pub(super) const STACK: usize = 64 << 20;

/// Refuse a document nested past [`NESTING_LIMIT`], before any recursive walk
/// or drop meets it.
///
/// # Errors
/// [`DecodeCause::TooDeep`] at the root.
pub(super) fn nesting(root: JsonRef<'_, '_>) -> Result<(), DecodeFailure> {
    let mut pending = vec![(root, 1)];
    while let Some((node, depth)) = pending.pop() {
        if depth > NESTING_LIMIT {
            return Err(DecodeFailure::new(DecodeCause::TooDeep(
                NESTING_LIMIT.into(),
            )));
        }
        let items = node.items().into_iter().flatten();
        let members = node.members().into_iter().flatten().map(|(_, value)| value);
        pending.extend(items.chain(members).map(|child| (child, depth + 1)));
    }
    Ok(())
}

pub(super) fn image(
    runtime: &Runtime,
    wire: Wire<RawData>,
) -> Result<(Image, SpawnGrant), DecodeFailure> {
    let mut reader = Reader {
        sig: &runtime.sig,
        total: wire.rows.len(),
        rows: Vec::with_capacity(wire.rows.len()),
    };
    for (index, row) in wire.rows.iter().enumerate() {
        let row = reader
            .row(row)
            .map_err(|error| error.index(index.into()).field("rows"))?;
        reader.rows.push(row);
    }
    let env = reader
        .environment(wire.env)
        .map_err(|error| error.field("env"))?;
    wire.env.map_or(Ok(()), |root| schemed(&wire.rows, root))?;
    let mut context = wire
        .context
        .validate_with(|frames| {
            frames
                .iter()
                .enumerate()
                .map(|(index, frame)| {
                    reader
                        .frame(frame)
                        .map_err(|error| error.index(index.into()))
                })
                .collect()
        })
        .map_err(|error| error.field("context"))?;
    if wire.terms.ceiling_len > context.grants.len() {
        return Err(DecodeFailure::new(DecodeCause::CeilingOverrun {
            ceiling_len: wire.terms.ceiling_len.into(),
            grants: context.grants.len().into(),
        })
        .field("ceiling_len")
        .field("terms"));
    }
    context.grants.rehold();
    let grant = wire
        .grant
        .validate()
        .map_err(|error| error.field("grant"))?;
    Ok((
        Image {
            env,
            context,
            sources: wire.sources,
            terms: wire.terms,
            fixings: wire.fixings,
        },
        grant,
    ))
}

/// Each binding of the session root carries its checker's scheme; a
/// capture row's need not.
///
/// # Errors
/// [`DecodeCause::MissingField`] at the first unschemed binding of `root`.
fn schemed(rows: &[Row<RawData>], root: RowId) -> Result<(), DecodeFailure> {
    let row = usize::try_from(root).unwrap_or(usize::MAX);
    let Some(Row::Env(entries)) = rows.get(row) else {
        return Ok(());
    };
    entries
        .iter()
        .position(|(_, binding)| binding.scheme.is_none())
        .map_or(Ok(()), |entry| {
            Err(
                DecodeFailure::new(DecodeCause::MissingField("scheme".into()))
                    .index(1usize.into())
                    .index(entry.into())
                    .payload("Env")
                    .index(row.into())
                    .field("rows"),
            )
        })
}

struct DecodedList {
    items: Option<Arc<imbl::Vector<Value>>>,
    supplied: OnceCell<Arc<[Value]>>,
}

impl DecodedList {
    fn from_vec(items: Vec<Value>) -> Self {
        Self {
            items: (!items.is_empty()).then(|| Arc::new(imbl::Vector::from(items))),
            supplied: OnceCell::new(),
        }
    }

    fn to_value(&self) -> Value {
        Value::from_list_arc(self.items.clone())
    }

    fn len(&self) -> usize {
        self.items.as_deref().map_or(0, imbl::Vector::len)
    }

    fn as_supplied(&self) -> Arc<[Value]> {
        Arc::clone(self.supplied.get_or_init(|| {
            self.items
                .as_deref()
                .map_or_else(|| Arc::from([]), |items| items.iter().cloned().collect())
        }))
    }
}

enum DecodedRow {
    Env(Env),
    List(DecodedList),
    Map(Value),
}

impl DecodedRow {
    const fn kind(&self) -> RowKind {
        match self {
            Self::Env(_) => RowKind::Env,
            Self::List(_) => RowKind::List,
            Self::Map(_) => RowKind::Map,
        }
    }
}

struct Reader<'a> {
    sig: &'a Signature,
    /// Every row of the document, read or not.
    total: usize,
    rows: Vec<DecodedRow>,
}

fn unresolved(row: RowId, defect: RowDefect) -> DecodeFailure {
    DecodeFailure::new(DecodeCause::UnresolvedRow {
        row: u64::from(row).into(),
        defect,
    })
}

impl Reader<'_> {
    fn earlier(&self, row: RowId) -> Result<&DecodedRow, RowDefect> {
        let index = usize::try_from(row).unwrap_or(usize::MAX);
        self.rows.get(index).ok_or_else(|| {
            if index < self.total {
                RowDefect::Forward(self.rows.len().into())
            } else {
                RowDefect::Absent(self.total.into())
            }
        })
    }

    fn environment(&self, row: Option<RowId>) -> Result<Env, DecodeFailure> {
        let Some(row) = row else {
            return Ok(Env::EMPTY);
        };
        match self
            .earlier(row)
            .map_err(|defect| unresolved(row, defect))?
        {
            DecodedRow::Env(env) => Ok(env.clone()),
            other => Err(unresolved(
                row,
                RowDefect::Kind {
                    expected: RowKind::Env,
                    found: other.kind(),
                },
            )),
        }
    }

    fn earlier_list(&self, row: RowId) -> Result<&DecodedList, DecodeFailure> {
        match self
            .earlier(row)
            .map_err(|defect| unresolved(row, defect))?
        {
            DecodedRow::List(list) => Ok(list),
            other => Err(unresolved(
                row,
                RowDefect::Kind {
                    expected: RowKind::List,
                    found: other.kind(),
                },
            )),
        }
    }

    fn map_row(&self, row: RowId) -> Result<&Value, DecodeFailure> {
        match self
            .earlier(row)
            .map_err(|defect| unresolved(row, defect))?
        {
            DecodedRow::Map(value) => Ok(value),
            other => Err(unresolved(
                row,
                RowDefect::Kind {
                    expected: RowKind::Map,
                    found: other.kind(),
                },
            )),
        }
    }

    /// Σ's own value and entry for `name`.
    fn builtin(&self, name: &str) -> Result<(&Value, &Arc<BuiltinEntry>), DecodeFailure> {
        self.sig
            .native(name)
            .and_then(|value| match value.view() {
                View::Builtin {
                    entry,
                    supplied: [],
                } => Some((value, entry)),
                _ => None,
            })
            .ok_or_else(|| DecodeFailure::new(DecodeCause::UnknownBuiltin(name.into())))
    }

    fn row(&self, row: &Row<RawData>) -> Result<DecodedRow, DecodeFailure> {
        match row {
            Row::Env(entries) => {
                let bindings = entries
                    .iter()
                    .enumerate()
                    .map(|(index, (name, binding))| {
                        self.binding(binding)
                            .map(|binding| (name.as_str().into(), binding))
                            .map_err(|error| error.index(1usize.into()).index(index.into()))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| error.payload("Env"))?;
                Env::from_bindings(bindings)
                    .map(DecodedRow::Env)
                    .map_err(|name| {
                        let mut error =
                            DecodeFailure::new(DecodeCause::DuplicateField(name.to_string()));
                        if let Some((index, _)) = entries
                            .iter()
                            .enumerate()
                            .filter(|(_, (bound, _))| bound.as_str() == name.as_ref())
                            .nth(1)
                        {
                            error = error.index(0usize.into()).index(index.into());
                        }
                        error.payload("Env")
                    })
            }
            Row::List(items) => items
                .iter()
                .enumerate()
                .map(|(index, value)| self.value(value).map_err(|error| error.index(index.into())))
                .collect::<Result<Vec<_>, _>>()
                .map(|items| DecodedRow::List(DecodedList::from_vec(items)))
                .map_err(|error| error.payload("List")),
            Row::Map(entries) => {
                ir::check_sorted_keys(entries).map_err(|error| error.payload("Map"))?;
                let pairs = entries
                    .iter()
                    .enumerate()
                    .map(|(index, (key, value))| {
                        self.value(value)
                            .map(|value| (key.clone(), value))
                            .map_err(|error| error.index(1usize.into()).index(index.into()))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| error.payload("Map"))?;
                Ok(DecodedRow::Map(Value::map(pairs)))
            }
        }
    }

    fn binding(&self, binding: &wire::Binding<RawData>) -> Result<Binding, DecodeFailure> {
        let scheme = binding
            .scheme
            .as_ref()
            .map(|scheme| Scheme::new(scheme.clone()).map(Arc::new))
            .transpose()
            .map_err(|error| error.field("scheme"))?;
        Ok(Binding {
            value: self
                .value(&binding.value)
                .map_err(|error| error.field("value"))?,
            scheme,
        })
    }

    fn value(&self, value: &WireValue<RawData>) -> Result<Value, DecodeFailure> {
        let foot = self
            .foot(&value.foot)
            .map_err(|error| error.field("foot"))?;
        Ok(value.tags.iter().rev().fold(foot, |payload, label| {
            Value::variant(label.as_str(), Some(payload))
        }))
    }

    fn foot(&self, foot: &Foot<RawData>) -> Result<Value, DecodeFailure> {
        match foot {
            Foot::Unit => Ok(Value::UNIT),
            Foot::Bool(b) => Ok(Value::bool(*b)),
            Foot::Int(n) => Ok(Value::int(*n)),
            Foot::Float(f) => Ok(Value::float(*f)),
            Foot::String(s) => Ok(Value::string(s.clone())),
            Foot::Bytes(encoded) => Bytes::from_base64(encoded)
                .map(Value::bytes)
                .map_err(|error| error.payload("Bytes")),
            Foot::List(row) => self
                .earlier_list(*row)
                .map(DecodedList::to_value)
                .map_err(|error| error.payload("List")),
            Foot::Map(row) => self
                .map_row(*row)
                .cloned()
                .map_err(|error| error.payload("Map")),
            Foot::Thunk { comp, env } => {
                let env = self
                    .environment(*env)
                    .map_err(|error| error.field("env").payload("Thunk"))?;
                let comp =
                    ir::admit_comp(comp).map_err(|error| error.field("comp").payload("Thunk"))?;
                Ok(Value::thunk(Arc::new(comp), &env))
            }
            Foot::Builtin { name, supplied } => {
                let (value, entry) = self
                    .builtin(name)
                    .map_err(|error| error.field("name").payload("Builtin"))?;
                let Some(row) = *supplied else {
                    return Ok(value.clone());
                };
                let list = self
                    .earlier_list(row)
                    .map_err(|error| error.field("supplied").payload("Builtin"))?;
                let arity = entry.decl.fixed_arity();
                let count = list.len();
                if count == 0 || count >= arity {
                    return Err(DecodeFailure::new(DecodeCause::SaturatedBuiltin {
                        name: name.clone(),
                        arity: arity.into(),
                        supplied: count.into(),
                    })
                    .payload("Builtin"));
                }
                Ok(Value::partial_builtin(
                    Arc::clone(entry),
                    list.as_supplied(),
                ))
            }
            Foot::Handle(title) => Ok(Value::withheld(title.as_str())),
        }
    }

    /// A handler thunk, which `HandlerEntry::ral_per_name` trusts to be a block.
    fn arm(&self, value: &WireValue<RawData>) -> Result<Value, DecodeFailure> {
        let value = self.value(value)?;
        // `within` installs any thunk its checker admitted, builtins included.
        match value.shape() {
            ValueShape::Block => Ok(value),
            _ => Err(DecodeFailure::new(DecodeCause::Shape(ShapeFailure {
                expected: Expected::Shape(ValueShape::Block),
                found: value.found(),
            }))),
        }
    }

    fn frame(&self, frame: &wire::Frame<RawData>) -> Result<HandlerFrame, DecodeFailure> {
        let mut names = HashSet::with_capacity(frame.entries.len());
        let mut entries = Vec::with_capacity(frame.entries.len());
        for (index, (name, value)) in frame.entries.iter().enumerate() {
            if !names.insert(name) {
                return Err(
                    DecodeFailure::new(DecodeCause::DuplicateField(name.clone()))
                        .index(0usize.into())
                        .index(index.into())
                        .field("entries"),
                );
            }
            let arm = self.arm(value).map_err(|error| {
                error
                    .index(1usize.into())
                    .index(index.into())
                    .field("entries")
            })?;
            entries.push(HandlerEntry::ral_per_name(name.clone(), arm));
        }
        let catch_all = frame
            .catch_all
            .as_ref()
            .map(|value| self.arm(value))
            .transpose()
            .map_err(|error| error.field("catch_all"))?;
        Ok(HandlerFrame {
            entries,
            catch_all,
            kind: frame.kind,
        })
    }
}
