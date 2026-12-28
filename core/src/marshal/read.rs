//! Reconstruct rows in order; only completed rows can be referenced.

use super::flat::{self, Flat, FlatScalar, FlatValue, Row, RowId};
use crate::data::Bytes;
use crate::data::json::JsonRef;
use crate::fact::{DecodeCause, DecodeFailure, Expected, RowDefect, RowKind, ValueShape};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{
    Binding, Env, HandlerFrame, Runtime, SessionImage, Signature, Value, View,
};
use std::collections::HashSet;

mod ir;
pub(crate) use ir::Unadmitted;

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
    flat: Flat,
) -> Result<(SessionImage, SpawnGrant), DecodeFailure> {
    let mut reader = Reader {
        sig: &runtime.sig,
        total: flat.rows.len(),
        rows: Vec::with_capacity(flat.rows.len()),
    };
    for (index, row) in flat.rows.iter().enumerate() {
        let row = reader
            .row(row)
            .map_err(|error| error.index(index.into()).field("rows"))?;
        reader.rows.push(row);
    }
    let env = reader
        .environment(flat.env)
        .map_err(|error| error.field("env"))?;
    flat.env.map_or(Ok(()), |root| schemed(&flat.rows, root))?;
    let dynamic_env = flat
        .context
        .validate()
        .map_err(|error| error.field("context"))?;
    let handlers = flat
        .handlers
        .iter()
        .enumerate()
        .map(|(index, frame)| {
            reader
                .frame(frame)
                .map_err(|error| error.index(index.into()).field("handlers"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut dynamic_env = dynamic_env.map_handlers(|()| handlers);
    if flat.terms.ceiling_len > dynamic_env.grants.len() {
        return Err(DecodeFailure::new(DecodeCause::CeilingOverrun {
            ceiling_len: flat.terms.ceiling_len.into(),
            grants: dynamic_env.grants.len().into(),
        })
        .field("ceiling_len")
        .field("terms"));
    }
    dynamic_env.grants.rehold();
    let grant = flat
        .grant
        .validate()
        .map_err(|error| error.field("grant"))?;
    Ok((
        SessionImage {
            env,
            dynamic_env,
            sources: flat.sources,
            terms: flat.terms,
        },
        grant,
    ))
}

/// Each binding of the session root carries its checker's scheme; a
/// capture row's need not.
///
/// # Errors
/// [`DecodeCause::MissingField`] at the first unschemed binding of `root`.
fn schemed(rows: &[Row], root: RowId) -> Result<(), DecodeFailure> {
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

enum DecodedRow {
    Env(Env),
    List(Value),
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

    /// The value of the earlier list or map row `row`, which must be a `kind`.
    fn earlier_value(&self, row: RowId, kind: RowKind) -> Result<&Value, DecodeFailure> {
        match (
            self.earlier(row)
                .map_err(|defect| unresolved(row, defect))?,
            kind,
        ) {
            (DecodedRow::List(value), RowKind::List) | (DecodedRow::Map(value), RowKind::Map) => {
                Ok(value)
            }
            (other, _) => Err(unresolved(
                row,
                RowDefect::Kind {
                    expected: kind,
                    found: other.kind(),
                },
            )),
        }
    }

    /// Σ's own builtin value for `name`.
    fn builtin(&self, name: &str) -> Result<&Value, DecodeFailure> {
        self.sig
            .native(name)
            .filter(|value| matches!(value.view(), View::Builtin(_)))
            .ok_or_else(|| DecodeFailure::new(DecodeCause::UnknownBuiltin(name.into())))
    }

    fn row(&self, row: &Row) -> Result<DecodedRow, DecodeFailure> {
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
                    .map_err(|repeat| {
                        let cause = DecodeCause::DuplicateField(entries[repeat].0.clone());
                        DecodeFailure::new(cause)
                            .index(0usize.into())
                            .index(repeat.into())
                            .payload("Env")
                    })
            }
            Row::List(items) => items
                .iter()
                .enumerate()
                .map(|(index, value)| self.value(value).map_err(|error| error.index(index.into())))
                .collect::<Result<Vec<_>, _>>()
                .map(|items| DecodedRow::List(Value::list(items)))
                .map_err(|error| error.payload("List")),
            Row::Map(entries) => {
                ir::check_sorted_keys(entries.iter().map(|(key, _)| key))
                    .map_err(|error| error.payload("Map"))?;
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

    fn binding(&self, binding: &flat::Binding) -> Result<Binding, DecodeFailure> {
        let scheme = binding
            .scheme
            .as_ref()
            .map(Unadmitted::admit)
            .transpose()
            .map_err(|error| error.field("scheme"))?;
        Ok(Binding {
            value: self
                .value(&binding.value)
                .map_err(|error| error.field("value"))?,
            scheme,
        })
    }

    fn value(&self, value: &FlatValue) -> Result<Value, DecodeFailure> {
        let scalar = self
            .scalar(&value.scalar)
            .map_err(|error| error.field("foot"))?;
        Ok(value.tags.iter().rev().fold(scalar, |payload, label| {
            Value::variant(label.as_str(), Some(payload))
        }))
    }

    fn scalar(&self, scalar: &FlatScalar) -> Result<Value, DecodeFailure> {
        match scalar {
            FlatScalar::Unit => Ok(Value::UNIT),
            FlatScalar::Bool(b) => Ok(Value::bool(*b)),
            FlatScalar::Int(n) => Ok(Value::int(*n)),
            FlatScalar::Float(f) => Ok(Value::float(*f)),
            FlatScalar::String(s) => Ok(Value::string(s.clone())),
            FlatScalar::Bytes(encoded) => Bytes::from_base64(encoded)
                .map(Value::bytes)
                .map_err(|error| error.payload("Bytes")),
            FlatScalar::List(row) => self
                .earlier_value(*row, RowKind::List)
                .cloned()
                .map_err(|error| error.payload("List")),
            FlatScalar::Map(row) => self
                .earlier_value(*row, RowKind::Map)
                .cloned()
                .map_err(|error| error.payload("Map")),
            FlatScalar::Thunk { comp, env } => {
                let env = self
                    .environment(*env)
                    .map_err(|error| error.field("env").payload("Thunk"))?;
                comp.admit()
                    .map(|comp| Value::thunk(comp, &env))
                    .map_err(|error| error.field("comp").payload("Thunk"))
            }
            FlatScalar::Builtin(name) => self
                .builtin(name)
                .cloned()
                .map_err(|error| error.payload("Builtin")),
            FlatScalar::Handle(title) => Ok(Value::withheld(title.as_str())),
        }
    }

    /// A handler thunk, which its dispatch trusts to be a block.
    fn arm(&self, value: &FlatValue) -> Result<Value, DecodeFailure> {
        let value = self.value(value)?;
        // An installer takes any thunk its checker admitted, builtins included.
        match value.shape() {
            ValueShape::Block => Ok(value),
            _ => Err(DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::Shape(ValueShape::Block),
                found: value.found(),
            })),
        }
    }

    fn frame(&self, frame: &HandlerFrame<FlatValue>) -> Result<HandlerFrame, DecodeFailure> {
        let named = |(name, value): &(String, FlatValue)| {
            let arm = self
                .arm(value)
                .map_err(|error| error.index(1usize.into()))?;
            Ok((name.clone(), arm))
        };
        match frame {
            HandlerFrame::Within { arms, catch_all } => {
                let mut names = HashSet::with_capacity(arms.len());
                let arms = (arms.iter().enumerate())
                    .map(|(index, arm)| {
                        if names.insert(&arm.0) {
                            named(arm)
                        } else {
                            let repeated = DecodeCause::DuplicateField(arm.0.clone());
                            Err(DecodeFailure::new(repeated).index(0usize.into()))
                        }
                        .map_err(|error| error.index(index.into()).field("arms").payload("Within"))
                    })
                    .collect::<Result<_, _>>()?;
                let catch_all = (catch_all.as_ref().map(|value| self.arm(value)))
                    .transpose()
                    .map_err(|error| error.field("catch_all").payload("Within"))?;
                Ok(HandlerFrame::Within { arms, catch_all })
            }
            HandlerFrame::Persistent(arm) => named(arm)
                .map(HandlerFrame::Persistent)
                .map_err(|error| error.payload("Persistent")),
        }
    }
}
