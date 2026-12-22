//! Values and primitives.

use super::{Generator, written};
use crate::ir::{
    CommandName, CommandWord, Fields, FieldsNode, Key, MapEntryV, Prim, UpdateFields, Val,
    ValListElem,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::{ArithOp, BinaryOp, Name, Redirects};
use crate::ty::{Kind, Label};
use crate::typecheck::builtins::{Decl, LANGUAGE_CONSTANTS};
use crate::typecheck::error::{Reason, TypeErrorKind, UnitCall};
use crate::typecheck::unify::{RowId, TyId};
use std::collections::HashMap;
use std::sync::Arc;

fn spell_literal(v: &Val) -> Option<String> {
    match v {
        Val::String(s) => Some(format!("'{s}'")),
        Val::Int(n) => Some(n.to_string()),
        Val::Float(f) => Some(f.to_string()),
        Val::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn spell_key(key: &Key) -> String {
    match key {
        Key::Label(label) => label.to_string(),
        Key::Position(n) => n.to_string(),
        Key::Data(v) => written(v).map_or_else(|| "…".into(), |x| format!("${x}")),
    }
}

impl Generator {
    pub(super) fn diagnose_if_duplicate<'a>(
        &mut self,
        key: &str,
        existing: impl Iterator<Item = &'a str>,
    ) -> bool {
        let duplicate = existing.into_iter().any(|seen| seen == key);
        if duplicate {
            self.diagnose(TypeErrorKind::DuplicateField {
                label: key.to_string(),
            });
        }
        duplicate
    }

    // Last-declared fields are innermost.
    fn fields_row(&mut self, fields: Vec<(Name, TyId)>, tail: RowId) -> RowId {
        fields.into_iter().rev().fold(tail, |rest, (key, ty)| {
            self.u.extend_row(Label::Field(key), ty, rest)
        })
    }

    fn field_val(&mut self, value: &Spanned<Val>) -> (TyId, Spanned<Val>) {
        let (ty, node) = self.with_span(value.span, |this| this.val(&value.item, value.span));
        (ty, Spanned::with_span(value.span, node))
    }

    fn record_val(&mut self, entries: &Fields) -> (TyId, Arc<FieldsNode>) {
        let mut tys = HashMap::with_capacity(entries.len());
        let mut nodes = Fields::new();
        for (key, value) in super::in_span_order(entries) {
            let (ty, node) = self.field_val(value);
            tys.insert(key.as_ref(), ty);
            nodes.insert(key.clone(), node);
        }
        let fields = entries
            .keys()
            .map(|key| (key.clone(), tys[key.as_ref()]))
            .collect();
        let empty = self.u.empty_row();
        let row = self.fields_row(fields, empty);
        (self.u.record(row), FieldsNode::new(nodes))
    }

    fn update(&mut self, base: &Spanned<Val>, entries: &UpdateFields) -> (TyId, Prim) {
        let (base_ty, base_node) =
            self.with_span(base.span, |this| this.val(&base.item, base.span));
        let mut fields: Vec<(Name, TyId)> = Vec::new();
        let mut nodes = Vec::new();
        for (key, value) in entries {
            let duplicate = self.with_span(value.span, |this| {
                this.diagnose_if_duplicate(key, fields.iter().map(|(seen, _)| seen.as_ref()))
            });
            let (ty, node) = self.field_val(value);
            if !duplicate {
                fields.push((key.clone(), ty));
            }
            nodes.push((key.clone(), node));
        }
        let tail = self.u.fresh_row();
        let probe = fields.iter().rev().fold(tail, |rest, (key, _)| {
            let old = self.u.fresh_ty();
            self.u.extend_row(Label::Field(key.clone()), old, rest)
        });
        self.with_span(base.span, |this| {
            let probe_rec = this.u.record(probe);
            this.equate_with(base_ty, probe_rec, || Reason::RecordUpdate {
                base: written(&base.item).map(str::to_owned),
            });
        });
        let updated_row = self.fields_row(fields, tail);
        (
            self.u.record(updated_row),
            Prim::Update {
                base: Spanned::with_span(base.span, base_node),
                fields: nodes.into(),
            },
        )
    }

    fn map_val(&mut self, entries: &Fields) -> (TyId, Arc<FieldsNode>) {
        let elem = self.u.fresh_ty();
        let nodes = super::in_span_order(entries)
            .into_iter()
            .map(|(key, value)| {
                let (value_ty, node) = self.field_val(value);
                self.with_span(value.span, |this| {
                    this.equate(value_ty, elem, &Reason::MapElem);
                });
                (key.clone(), node)
            })
            .collect();
        (self.u.map(elem), FieldsNode::new(nodes))
    }

    fn map(&mut self, entries: &[MapEntryV]) -> (TyId, Prim) {
        let elem = self.u.fresh_ty();
        let mut seen: Vec<&str> = Vec::new();
        let mut nodes = Vec::new();
        for entry in entries {
            match entry {
                MapEntryV::Entry(key, value) => {
                    let (key_ty, key_node) =
                        self.with_span(key.span, |this| this.val(&key.item, key.span));
                    self.with_span(key.span, |this| {
                        let string = this.u.string();
                        this.equate(key_ty, string, &Reason::MapKey);
                        if let Val::String(label) = &key.item {
                            this.diagnose_if_duplicate(label.as_str(), seen.iter().copied());
                            seen.push(label.as_str());
                        }
                    });
                    let (value_ty, value_node) =
                        self.with_span(value.span, |this| this.val(&value.item, value.span));
                    self.with_span(value.span, |this| {
                        this.equate(value_ty, elem, &Reason::MapElem);
                    });
                    nodes.push(MapEntryV::Entry(
                        Spanned::with_span(key.span, key_node),
                        Spanned::with_span(value.span, value_node),
                    ));
                }
                MapEntryV::Spread(value) => {
                    let (spread_ty, value_node) =
                        self.with_span(value.span, |this| this.val(&value.item, value.span));
                    self.with_span(value.span, |this| {
                        let map_ty = this.u.map(elem);
                        this.equate(spread_ty, map_ty, &Reason::MapSpread);
                    });
                    nodes.push(MapEntryV::Spread(Spanned::with_span(
                        value.span, value_node,
                    )));
                }
            }
        }
        (self.u.map(elem), Prim::Map(nodes.into()))
    }

    fn list_entry(&mut self, value: &Spanned<Val>, spread: bool, elem: TyId) -> Spanned<Val> {
        self.with_span(value.span, |this| {
            let (ty, node) = this.val(&value.item, value.span);
            let entry_ty = if spread {
                let inner = this.u.fresh_ty();
                let list = this.u.list(inner);
                this.equate(ty, list, &Reason::ListSpread);
                inner
            } else {
                ty
            };
            this.equate(entry_ty, elem, &Reason::ListElem);
            Spanned::with_span(value.span, node)
        })
    }

    fn list(&mut self, elems: &[ValListElem]) -> (TyId, Prim) {
        let elem = self.u.fresh_ty();
        let nodes = elems
            .iter()
            .map(|entry| match entry {
                ValListElem::Single(v) => ValListElem::Single(self.list_entry(v, false, elem)),
                ValListElem::Spread(v) => ValListElem::Spread(self.list_entry(v, true, elem)),
            })
            .collect();
        (self.u.list(elem), Prim::List(nodes))
    }

    fn diagnose_unbound(&mut self, name: &str) {
        let candidates = self
            .env
            .binding_names()
            .chain(self.builtins.value_names())
            .chain(LANGUAGE_CONSTANTS.iter().map(|&(name, _)| name));
        let suggestions = crate::text::near_names(name, candidates, 3)
            .into_iter()
            .map(str::to_string)
            .collect();
        let boundary = crate::typecheck::explain::hyphen_boundary(name, |p| {
            self.env.lookup_scheme(p).is_some()
                || self.builtins.value_names().any(|n| n == p)
                || LANGUAGE_CONSTANTS.iter().any(|&(c, _)| c == p)
        })
        .map(str::to_string);
        self.diagnose(TypeErrorKind::UnboundVariable {
            name: name.to_string(),
            suggestions,
            boundary,
        });
    }

    fn builtin_value(&mut self, entry: &Decl, at: Option<Span>) -> (TyId, Val) {
        if entry.is_boundary() {
            let (params, tail) = self.declared_spine(entry);
            let boundary = self.boundary(entry, tail, entry.fixed_arity());
            let body = self.u.arrows(params, tail);
            let ty = self.u.thunk(body);
            if let Some(boundary) = boundary {
                let block = self.builtin_exec(
                    CommandWord::Name(CommandName::Bare(entry.name.as_ref().into())),
                    Vec::new(),
                    Redirects::default(),
                    Some(boundary),
                    at,
                );
                return (ty, Val::thunk(Arc::new(block)));
            }
            return (ty, Val::Variable(entry.name.clone().into()));
        }
        let scheme = self.builtin_scheme(entry);
        let ty = self.u.instantiate(scheme);
        (ty, Val::Variable(entry.name.clone().into()))
    }

    // Record the read now; check whether its type is Unit at end of unit.
    fn note_unit_read(&mut self, name: &str, ty: TyId) {
        if let Some(callee) = self.env.lookup_called(name) {
            self.unit_read(
                UnitCall {
                    name: name.to_string(),
                    callee: callee.to_string(),
                },
                ty,
            );
        }
    }

    /// `at` places boundary blocks without changing the diagnostic span.
    pub(in crate::typecheck) fn val(&mut self, val: &Val, at: Option<Span>) -> (TyId, Val) {
        match val {
            Val::Unit => (self.u.unit(), Val::Unit),
            Val::String(v) => (self.u.string(), Val::String(v.clone())),
            Val::Int(v) => (self.u.int(), Val::Int(*v)),
            Val::Float(v) => (self.u.float(), Val::Float(*v)),
            Val::Bool(v) => (self.u.bool(), Val::Bool(*v)),
            Val::Variable(name) => {
                if crate::syntax::is_control_operator(name) {
                    self.diagnose(TypeErrorKind::ControlOperatorAsValue {
                        name: name.to_string(),
                    });
                    (self.u.fresh_ty(), Val::Unit)
                } else if let Some((scheme, residual)) = self.env.lookup_residual(name) {
                    let ty = self.u.instantiate(scheme);
                    self.note_residual_use(name, residual.as_ref(), ty);
                    self.note_unit_read(name, ty);
                    (ty, Val::Variable(name.clone()))
                } else if let Some(entry) = self.builtins.clone().value(name) {
                    // A manifest clone shares its rows, and so their scheme caches.
                    self.builtin_value(entry, at)
                } else if self.builtins.get(name).is_some() {
                    self.diagnose(TypeErrorKind::BuiltinNotFirstClass {
                        name: name.to_string(),
                    });
                    (self.u.fresh_ty(), Val::Unit)
                } else if self.env.is_handled(name) {
                    self.diagnose(TypeErrorKind::HandlerNotFirstClass {
                        name: name.to_string(),
                    });
                    (self.u.fresh_ty(), Val::Unit)
                } else if LANGUAGE_CONSTANTS.iter().any(|&(c, _)| c == &**name) {
                    (self.u.bool(), Val::Variable(name.clone()))
                } else {
                    self.diagnose_unbound(name);
                    (self.u.fresh_ty(), Val::Unit)
                }
            }
            Val::Thunk(comp) => {
                let (cty, comp) = self.scope(|this| this.comp(comp.shape()));
                (self.u.thunk(cty), Val::thunk(Arc::new(comp)))
            }
            Val::List(elems) => {
                let elem = self.u.fresh_ty();
                let nodes: Vec<_> = elems
                    .iter()
                    .map(|entry| self.list_entry(entry, false, elem))
                    .collect();
                (self.u.list(elem), Val::list(nodes))
            }
            Val::Record(entries) => {
                let (ty, entries) = self.record_val(entries.shape());
                (ty, Val::Record(entries))
            }
            Val::Map(entries) => {
                let (ty, entries) = self.map_val(entries.shape());
                (ty, Val::Map(entries))
            }
            Val::Variant { label, payload } => {
                // Construction leaves the row open for other alternatives.
                let (payload_ty, payload) = self.val(payload, None);
                let rest = self.u.fresh_row();
                let row = self
                    .u
                    .extend_row(Label::Case(label.clone()), payload_ty, rest);
                (
                    self.u.variant(row),
                    Val::Variant {
                        label: label.clone(),
                        payload: Box::new(payload),
                    },
                )
            }
        }
    }

    fn index(&mut self, target: &Val, key: &Spanned<Key>) -> (TyId, Prim) {
        if let Some(literal) = spell_literal(target) {
            if let Key::Data(value) = &key.item {
                self.val(value, None);
            }
            self.diagnose(TypeErrorKind::IndexOnLiteral {
                literal,
                key: spell_key(&key.item),
            });
            return (
                self.u.fresh_ty(),
                Prim::Index {
                    target: Val::Unit,
                    key: Spanned::with_span(key.span, Key::Position(0)),
                },
            );
        }
        let (target_ty, target) = self.val(target, None);
        let (ty, key_node) = self.with_span(key.span, |this| this.index_step(target_ty, &key.item));
        (
            ty,
            Prim::Index {
                target,
                key: Spanned::with_span(key.span, key_node),
            },
        )
    }

    fn index_step(&mut self, current_ty: TyId, key: &Key) -> (TyId, Key) {
        let elem = self.u.fresh_ty();
        let key = match key {
            Key::Label(label) => {
                let tail = self.u.fresh_row();
                let row = self
                    .u
                    .extend_row(Label::Field(label.as_str().into()), elem, tail);
                let record = self.u.record(row);
                self.equate(current_ty, record, &Reason::RecordFieldRead);
                Key::Label(label.clone())
            }
            Key::Position(n) => {
                let list = self.u.list(elem);
                self.equate(current_ty, list, &Reason::ListPositionRead);
                Key::Position(*n)
            }
            Key::Data(value) => {
                let (key_ty, value) = self.val(value, None);
                let map = self.u.map(elem);
                self.equate(current_ty, map, &Reason::MapKeyRead);
                let string = self.u.string();
                self.equate(key_ty, string, &Reason::MapIndexKey);
                Key::Data(value)
            }
        };
        (elem, key)
    }

    pub(in crate::typecheck) fn prim(&mut self, prim: &Prim) -> (TyId, Prim) {
        match prim {
            Prim::Binary(op, lhs, rhs) => self.binary(*op, lhs, rhs),
            Prim::Negate(value) => {
                let (ty, value) = self.val(value, None);
                let number = self.u.fresh_kinded(Kind::Number);
                self.equate(ty, number, &Reason::Negation);
                (number, Prim::Negate(value))
            }
            Prim::Not(value) => self.not(value),
            Prim::Index { target, key } => self.index(target, key),
            Prim::Update { base, fields } => self.update(base, fields),
            Prim::List(elems) => self.list(elems),
            Prim::Map(entries) => self.map(entries),
            Prim::Render(value) => {
                let (ty, value) = self.val(value, None);
                let scalar = self.u.fresh_kinded(Kind::Scalar);
                self.equate(ty, scalar, &Reason::Interpolation);
                (self.u.string(), Prim::Render(value))
            }
            Prim::Concat(parts) => {
                let mut nodes = Vec::new();
                for value in parts {
                    let (ty, value) = self.val(value, None);
                    let string = self.u.string();
                    self.equate(ty, string, &Reason::Interpolation);
                    nodes.push(value);
                }
                (self.u.string(), Prim::Concat(nodes.into()))
            }
            Prim::Decode(value) => {
                let (ty, value) = self.val(value, None);
                let bytes = self.u.bytes();
                self.equate(ty, bytes, &Reason::Capture);
                (self.u.string(), Prim::Decode(value))
            }
        }
    }

    fn not(&mut self, val: &Val) -> (TyId, Prim) {
        let (ty, val) = self.val(val, None);
        let bool_ = self.u.bool();
        self.equate(ty, bool_, &Reason::NotOperand);
        (self.u.bool(), Prim::Not(val))
    }

    fn binary(&mut self, op: BinaryOp, lhs: &Val, rhs: &Val) -> (TyId, Prim) {
        let (lhs_ty, lhs) = self.val(lhs, None);
        let (rhs_ty, rhs) = self.val(rhs, None);
        let why = Reason::BinaryOperands(op);
        let operand = match op {
            BinaryOp::Arith(_) => self.u.fresh_kinded(Kind::Number),
            BinaryOp::Compare(_) => self.u.fresh_kinded(Kind::Comparable),
            BinaryOp::Eq(_) => self.u.fresh_kinded(Kind::Data),
        };
        self.equate(operand, lhs_ty, &why);
        self.equate(operand, rhs_ty, &why);
        if op == BinaryOp::Arith(ArithOp::Mod) {
            let int = self.u.int();
            self.equate(operand, int, &why);
        }
        let ty = match op {
            BinaryOp::Eq(_) | BinaryOp::Compare(_) => self.u.bool(),
            BinaryOp::Arith(_) => operand,
        };
        (ty, Prim::Binary(op, lhs, rhs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{CompKind, Phrase};
    use crate::source::FileId;
    use crate::syntax::Name;
    use crate::test_helper::core_schemes;
    use crate::ty::ValShape;
    use crate::typecheck::Unit;
    use crate::typecheck::generate::tests::{generator, refused, solved};
    use crate::typecheck::tests::{check, refuses};

    fn fields(entries: Vec<(&str, Spanned<Val>)>) -> Arc<FieldsNode> {
        FieldsNode::from_entries(
            entries
                .into_iter()
                .map(|(key, value)| (Name::from(key), value)),
        )
    }

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    fn value(start: u32, value: Val) -> Spanned<Val> {
        Spanned::new(at(start), value)
    }

    /// A decoder held or under-applied is a function of what it awaits, whose
    /// body is its saturated call, sealed at the type the unit's uses decide.
    #[test]
    fn a_held_boundary_is_a_function_ending_in_its_sealed_call() {
        for held in ["from-json-at", "$from-json-at"] {
            let src = format!("let f = {held}; let n = $[!{{f []}} + 1]");
            let top = check(Unit::Script, core_schemes(), &src).unwrap();
            let Phrase::Define { comp, .. } = &top.phrases[0].item else {
                panic!("a definition")
            };
            let CompKind::Return(Val::Thunk(block)) = &comp.item else {
                panic!("{held} is a block: {comp:?}")
            };
            let CompKind::Lam { body, .. } = &block.shape().item else {
                panic!("{held} awaits a path: {block:?}")
            };
            let CompKind::Exec(exec) = &body.item else {
                panic!("{held} ends in its call: {body:?}")
            };
            assert_eq!(exec.argv.len(), 1);
            let site = exec.site.as_ref().expect("a boundary's site");
            assert_eq!(site[site.root()].shape, ValShape::Int);
        }
    }

    #[test]
    fn update_replaces_a_slot_type_but_preserves_the_other_fields() {
        let mut generator = generator();
        let base = Val::Record(fields(vec![
            ("change", value(1, Val::Int(1))),
            ("keep", value(2, Val::Bool(true))),
        ]));
        let (ty, node) = generator.prim(&Prim::Update {
            base: value(0, base),
            fields: vec![("change".into(), value(3, Val::String("new".into())))].into(),
        });
        assert!(matches!(node, Prim::Update { .. }));
        let (changed, _) = generator.index_step(ty, &Key::Label("change".into()));
        let (kept, _) = generator.index_step(ty, &Key::Label("keep".into()));
        let u = solved(generator);
        assert_eq!(u.shown_ty(changed), "String");
        assert_eq!(u.shown_ty(kept), "Bool");
    }

    #[test]
    fn unbound_reads_suggest_values_not_handlers() {
        let mut generator = generator();
        let int = generator.u.int();
        generator.bind_mono("result".into(), int);
        generator.env.bind_handler("resalt".into());
        generator.val(&Val::Variable("reslt".into()), None);
        let errors = refused(generator).1;
        let TypeErrorKind::UnboundVariable { suggestions, .. } = &errors[0].kind else {
            panic!("unbound variable diagnosis")
        };
        assert!(suggestions.iter().any(|s| s == "result"));
        assert!(!suggestions.iter().any(|s| s == "resalt"));
    }

    /// A refused index still checks its key.
    #[test]
    fn indexing_a_literal_still_checks_a_computed_key() {
        let errors = check(Unit::Script, core_schemes(), "'x'[$missing]").unwrap_err();
        let codes: Vec<_> = errors.iter().map(|e| e.kind.code()).collect();
        assert_eq!(codes, ["T0071", "T0063"]);
    }

    /// A literal that is computed is checked for repeated keys as a plain one
    /// is, and each of its entries against the others.
    #[test]
    fn a_computed_literal_is_checked_entry_by_entry() {
        const TWICE: &str = "'a' twice";
        refuses(
            Unit::Script,
            &[
                ("let r = [a: 0]; [...$r, a: 1, a: 2]", "T0022", TWICE, "2"),
                ("let k = 'b'; [$k: 0, a: 1, a: 2]", "T0022", TWICE, "a"),
                ("let xs = [1]; [...$xs, 'a']", "T0010", "one type", "'a'"),
                ("let m = [:, b: true]; [:, a: 1, ...$m]", "T0010", "", "$m"),
            ],
        );
    }
}
