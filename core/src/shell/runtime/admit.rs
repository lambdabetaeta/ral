//! Checked boundaries: a boundary admits a value against the type the checker
//! solved at its call.
//!
//! Admission validates the original value without coercion.

use crate::error::Error;
use crate::fact::{
    AdmissionCause, AdmissionFailure, DecodeCause, Expected, Found, InvalidCause, ValueShape,
};
use crate::shell::runtime::{Break, MapRef, Settled, Shell, Value, View};
use crate::source::Span;
use crate::sync::LockExt as _;
use crate::ty::{
    Fields, Fixed, Fixings, Head, Kind, Side, Site, Tail, UnitId, ValIx, ValShape, on_graph_stack,
};
use std::collections::HashSet;
use std::fmt::{self, Write as _};

// ── Fixings ─────────────────────────────────────────────────────────────

/// Which side of the number/text line `value` is on, if it is on one.
fn side(value: &Value) -> Option<Side> {
    match value.view() {
        View::Int(_) | View::Float(_) => Some(Side::Number),
        View::String(_) => Some(Side::Text),
        _ => None,
    }
}

impl Fixings {
    /// Fix `var` to `side` if it is not fixed yet; otherwise, what it was
    /// fixed to when that is the other side.
    #[allow(
        clippy::significant_drop_tightening,
        reason = "the read and the insert are one step under the lock"
    )]
    pub(crate) fn fix(
        &self,
        unit: UnitId,
        var: u32,
        side: Side,
        pointer: &str,
    ) -> Result<(), Fixed> {
        let mut table = self.0.lock_ignore_poison();
        match table.get(&(unit, var)) {
            Some(first) if first.side != side => Err(first.clone()),
            Some(_) => Ok(()),
            None => {
                table.insert(
                    (unit, var),
                    Fixed {
                        side,
                        pointer: pointer.to_owned(),
                    },
                );
                Ok(())
            }
        }
    }
}

// ── Mismatch ────────────────────────────────────────────────────────────

/// A type mismatch, its RFC 6901 value pointer, and the use that imposed the type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    failure: AdmissionFailure,
    witness: Option<Span>,
}

impl Mismatch {
    /// The source use that imposed the expected type, if known.
    pub fn witness(&self) -> Option<Span> {
        self.witness
    }

    /// Portable data, without the source witness.
    pub fn failure(&self) -> &AdmissionFailure {
        &self.failure
    }

    pub fn hint(&self) -> Option<&'static str> {
        self.failure().advice()
    }

    /// The portable refusal and its report-only use witness.
    pub fn refusal(&self, operation: &str) -> Break {
        Error::invalid(operation, InvalidCause::Admission(self.failure.clone()))
            .with_witness(self.witness)
            .into()
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.failure().describe())
    }
}

/// A reference token as RFC 6901 writes it inside a pointer.
pub(crate) fn pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn pointer_of(path: &[Step<'_>]) -> String {
    let mut out = String::new();
    for step in path {
        match step {
            Step::Key(key) => {
                out.push('/');
                out.push_str(&pointer_token(key));
            }
            Step::At(index) => {
                let _ = write!(out, "/{index}");
            }
            Step::Payload => out.push_str("/payload"),
        }
    }
    out
}

// ── Site ────────────────────────────────────────────────────────────────

impl Site {
    /// Whether `value` may be what the program decided this site is.
    ///
    /// # Errors
    /// The first place the value and the type disagree.
    pub fn admit(&self, value: &Value, fixings: &Fixings) -> Result<(), Mismatch> {
        Walk {
            site: self,
            fixings,
            path: Vec::new(),
        }
        .run(self.root(), value, None)
    }

    /// `value` admitted for `operation`, or `operation`'s refusal of it.
    ///
    /// # Errors
    /// As [`Self::admit`], as [`Mismatch::refusal`] words it.
    pub fn admitted(&self, operation: &str, value: Value, shell: &Shell) -> Settled<Value> {
        self.admit(&value, shell.fixings())
            .map_err(|mismatch| mismatch.refusal(operation))?;
        Ok(value)
    }
}

// ── Admission ───────────────────────────────────────────────────────────

#[derive(Clone)]
enum Step<'a> {
    Key(&'a str),
    At(usize),
    Payload,
}

struct Walk<'a> {
    site: &'a Site,
    fixings: &'a Fixings,
    path: Vec<Step<'a>>,
}

impl<'a> Walk<'a> {
    fn below<T>(&mut self, step: Step<'a>, f: impl FnOnce(&mut Self) -> T) -> T {
        self.path.push(step);
        let out = f(self);
        self.path.pop();
        out
    }

    fn mismatch(&self, witness: Option<Span>, why: AdmissionCause) -> Mismatch {
        Mismatch {
            failure: AdmissionFailure {
                pointer: pointer_of(&self.path),
                cause: why,
            },
            witness,
        }
    }

    fn uses(&self, value: &Value, expected: Expected, witness: Option<Span>) -> Mismatch {
        self.uses_found(value.found(), expected, witness)
    }

    fn uses_found(&self, found: Found, expected: Expected, witness: Option<Span>) -> Mismatch {
        self.mismatch(
            witness,
            AdmissionCause::Decode(DecodeCause::Shape { expected, found }),
        )
    }

    fn run(
        &mut self,
        mut id: ValIx,
        value: &'a Value,
        inherited: Option<Span>,
    ) -> Result<(), Mismatch> {
        let site: &'a Site = self.site;
        let (labels, terminal) = value.peel_variants();
        let saved = self.path.len();
        let result = on_graph_stack(|| {
            let mut at = inherited;
            for (index, label) in labels.iter().enumerate() {
                let node = &site[id];
                at = node.witness.or(at);
                match &node.shape {
                    ValShape::Variant(fields) => {
                        if let Some((_, next)) = fields
                            .labels
                            .iter()
                            .find(|(name, _)| name == label.as_ref())
                        {
                            self.path.push(Step::Payload);
                            id = *next;
                            continue;
                        }
                        match fields.tail {
                            Tail::Closed => {
                                return Err(self.uses_found(
                                    Found::Variant(label.to_string()),
                                    Expected::Tags(
                                        fields
                                            .unique_names()
                                            .into_iter()
                                            .map(str::to_owned)
                                            .collect(),
                                    ),
                                    at,
                                ));
                            }
                            Tail::Open { deep: false, .. } => return Ok(()),
                            Tail::Open { deep: true, .. } => {}
                        }
                    }
                    ValShape::Free { kind, .. } => {
                        if !kind.admits(Head::Variant) {
                            return Err(self.uses_found(
                                Found::Variant(label.to_string()),
                                (*kind).into(),
                                at,
                            ));
                        }
                        if !kind.is_deep() {
                            return Ok(());
                        }
                    }
                    shape => {
                        return Err(self.uses_found(
                            Found::Variant(label.to_string()),
                            expected(shape),
                            at,
                        ));
                    }
                }
                self.path
                    .extend(std::iter::repeat_n(Step::Payload, labels.len() - index));
                return self.data(terminal, at);
            }
            let node = &site[id];
            let at = node.witness.or(at);
            match (&node.shape, terminal.view()) {
                (ValShape::Unit, View::Unit)
                | (ValShape::Bool, View::Bool(_))
                | (ValShape::Int, View::Int(_))
                | (ValShape::Float, View::Float(_))
                | (ValShape::String, View::String(_))
                | (ValShape::Bytes, View::Bytes(_))
                | (ValShape::Handle(..), View::Handle(_))
                | (ValShape::Thunk(_), View::Thunk { .. } | View::Builtin(_)) => Ok(()),
                (ValShape::List(elem), View::List(items)) => {
                    for (index, item) in items.iter().enumerate() {
                        self.below(Step::At(index), |w| w.run(*elem, item, at))?;
                    }
                    Ok(())
                }
                (ValShape::Map(elem), View::Map(entries)) => {
                    for (key, item) in entries.iter() {
                        self.below(Step::Key(key), |w| w.run(*elem, item, at))?;
                    }
                    Ok(())
                }
                (ValShape::Record(fields), View::Map(entries)) => self.record(fields, entries, at),
                (ValShape::Free { var, kind, weak }, _) => {
                    self.free(*var, *kind, *weak, terminal, at)
                }
                (shape, _) => Err(self.uses(terminal, expected(shape), at)),
            }
        });
        self.path.truncate(saved);
        result
    }

    fn record(
        &mut self,
        fields: &'a Fields,
        entries: MapRef<'a>,
        at: Option<Span>,
    ) -> Result<(), Mismatch> {
        let mut seen = HashSet::with_capacity(fields.labels.len());
        for (name, id) in &fields.labels {
            if !seen.insert(name.as_str()) {
                continue;
            }
            let Some(item) = entries.get(name) else {
                return Err(self.mismatch(
                    at,
                    AdmissionCause::Decode(DecodeCause::MissingField(name.clone())),
                ));
            };
            self.below(Step::Key(name), |w| w.run(*id, item, at))?;
        }
        for (key, item) in entries.iter() {
            if seen.contains(key) {
                continue;
            }
            match fields.tail {
                Tail::Closed => {
                    return Err(self.mismatch(
                        at,
                        AdmissionCause::Decode(DecodeCause::UnknownField {
                            field: key.to_string(),
                            offered: fields
                                .unique_names()
                                .into_iter()
                                .map(str::to_owned)
                                .collect(),
                        }),
                    ));
                }
                Tail::Open { deep: true, .. } => {
                    self.below(Step::Key(key), |w| w.data(item, at))?;
                }
                Tail::Open { deep: false, .. } => {}
            }
        }
        Ok(())
    }

    fn free(
        &mut self,
        var: u32,
        kind: Kind,
        weak: bool,
        value: &'a Value,
        at: Option<Span>,
    ) -> Result<(), Mismatch> {
        if !value.heads().iter().any(|&head| kind.admits(head)) {
            return Err(self.uses(value, kind.into(), at));
        }
        if kind.is_deep() {
            self.data(value, at)?;
        }
        if weak
            && kind == Kind::Comparable
            && let Some(side) = side(value)
        {
            let pointer = pointer_of(&self.path);
            self.fixings
                .fix(self.site.unit, var, side, &pointer)
                .map_err(|first| {
                    self.mismatch(
                        at,
                        AdmissionCause::Shares {
                            other: first.pointer,
                            other_side: first.side,
                            side,
                        },
                    )
                })?;
        }
        Ok(())
    }

    /// No block or handle anywhere in `value`.
    fn data(&mut self, value: &'a Value, at: Option<Span>) -> Result<(), Mismatch> {
        enum Frame<'v> {
            Root(&'v Value),
            Index(usize, &'v Value),
            Field(&'v str, &'v Value),
            Pop(usize),
        }

        let saved = self.path.len();
        let mut pending = vec![Frame::Root(value)];
        while let Some(frame) = pending.pop() {
            let frame_saved = self.path.len();
            let value = match frame {
                Frame::Pop(len) => {
                    self.path.truncate(len);
                    continue;
                }
                Frame::Root(value) => value,
                Frame::Index(index, value) => {
                    self.path.push(Step::At(index));
                    value
                }
                Frame::Field(key, value) => {
                    self.path.push(Step::Key(key));
                    value
                }
            };
            let (labels, terminal) = value.peel_variants();
            self.path
                .extend(std::iter::repeat_n(Step::Payload, labels.len()));
            match terminal.view() {
                View::Thunk { .. } | View::Builtin(_) | View::Handle(_) => {
                    let err = self.uses(terminal, Expected::from(Kind::Data), at);
                    self.path.truncate(saved);
                    return Err(err);
                }
                View::List(items) if !items.is_empty() => {
                    if self.path.len() > frame_saved {
                        pending.push(Frame::Pop(frame_saved));
                    }
                    pending.extend(
                        items
                            .iter()
                            .enumerate()
                            .rev()
                            .map(|(index, item)| Frame::Index(index, item)),
                    );
                }
                View::Map(entries) if !entries.is_empty() => {
                    if self.path.len() > frame_saved {
                        pending.push(Frame::Pop(frame_saved));
                    }
                    pending.extend(
                        entries
                            .iter()
                            .rev()
                            .map(|(key, item)| Frame::Field(key, item)),
                    );
                }
                View::Variant { .. } => unreachable!("peeling tags leaves a nonvariant terminal"),
                View::List(_)
                | View::Map(_)
                | View::Unit
                | View::Bool(_)
                | View::Int(_)
                | View::Float(_)
                | View::String(_)
                | View::Bytes(_) => self.path.truncate(frame_saved),
            }
        }
        self.path.truncate(saved);
        Ok(())
    }
}

/// The solved value expectation, without compiler or diagnostic state.
fn expected(shape: &ValShape) -> Expected {
    match shape {
        ValShape::Unit => Expected::Shape(ValueShape::Unit),
        ValShape::Bool => Expected::Shape(ValueShape::Bool),
        ValShape::Int => Expected::Shape(ValueShape::Int),
        ValShape::Float => Expected::Shape(ValueShape::Float),
        ValShape::String => Expected::Shape(ValueShape::String),
        ValShape::Bytes => Expected::Shape(ValueShape::Bytes),
        ValShape::List(_) => Expected::Shape(ValueShape::List),
        ValShape::Map(_) => Expected::Shape(ValueShape::Map),
        ValShape::Record(fields) => Expected::Record(
            fields
                .unique_names()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        ),
        ValShape::Variant(_) => Expected::Shape(ValueShape::Variant),
        ValShape::Thunk(_) => Expected::Shape(ValueShape::Block),
        ValShape::Handle(..) => Expected::Shape(ValueShape::Handle),
        ValShape::Free { kind, .. } => (*kind).into(),
    }
}

#[cfg(test)]
mod tests;
