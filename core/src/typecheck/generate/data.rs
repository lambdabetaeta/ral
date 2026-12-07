//! Values and primitives.

use super::{Generator, eta_exec, written};
use crate::ir::{
    Argv, ArithOp, BinaryOp, CommandName, CommandWord, Exec, Fields, FieldsNode, Key, MapEntryV,
    Prim, Redirects, UpdateFields, Val, ValListElem,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::ty::{Kind, Label};
use crate::typecheck::builtins::{Decl, LANGUAGE_CONSTANTS};
use crate::typecheck::error::{Reason, TypeErrorKind, UnitCall};
use crate::typecheck::unify::{RowId, TyId};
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
    fn fields_row(&mut self, fields: Vec<(String, TyId)>, tail: RowId) -> RowId {
        fields.into_iter().rev().fold(tail, |rest, (key, ty)| {
            self.u.extend_row(Label::Field(key), ty, rest)
        })
    }

    fn field_val(&mut self, value: &Spanned<Val>) -> (TyId, Spanned<Val>) {
        let (ty, node) = self.with_span(value.span, |this| this.val(&value.item, value.span));
        (ty, Spanned::with_span(value.span, node))
    }

    fn record_val(&mut self, entries: &Fields) -> (TyId, Arc<FieldsNode>) {
        let (fields, nodes): (Vec<_>, Fields) = entries
            .iter()
            .map(|(key, value)| {
                let (ty, node) = self.field_val(value);
                ((key.to_string(), ty), (key.clone(), node))
            })
            .unzip();
        let empty = self.u.empty_row();
        let row = self.fields_row(fields, empty);
        (self.u.record(row), FieldsNode::new(nodes))
    }

    fn update(&mut self, base: &Spanned<Val>, entries: &UpdateFields) -> (TyId, Prim) {
        let (base_ty, base_node) =
            self.with_span(base.span, |this| this.val(&base.item, base.span));
        let mut fields: Vec<(String, TyId)> = Vec::new();
        let mut nodes = Vec::new();
        for (key, value) in entries {
            let duplicate = self.with_span(value.span, |this| {
                this.diagnose_if_duplicate(key, fields.iter().map(|(seen, _)| seen.as_str()))
            });
            let (ty, node) = self.field_val(value);
            if !duplicate {
                fields.push((key.to_string(), ty));
            }
            nodes.push((key.clone(), node));
        }
        let tail = self.u.fresh_row();
        let probe = fields.iter().rev().fold(tail, |rest, (key, _)| {
            let old = self.u.fresh_ty();
            self.u.extend_row(Label::Field(key.clone()), old, rest)
        });
        let reason = Reason::RecordUpdate {
            base: written(&base.item).map(ToString::to_string),
        };
        self.with_span(base.span, |this| {
            let probe_rec = this.u.record(probe);
            this.equate(base_ty, probe_rec, reason);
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
        let nodes = entries
            .iter()
            .map(|(key, value)| {
                let (value_ty, node) = self.field_val(value);
                self.with_span(value.span, |this| {
                    this.equate(value_ty, elem, Reason::MapElem);
                });
                (key.clone(), node)
            })
            .collect();
        (self.u.map(elem), FieldsNode::new(nodes))
    }

    fn map(&mut self, entries: &[MapEntryV]) -> (TyId, Prim) {
        let elem = self.u.fresh_ty();
        let mut seen: Vec<String> = Vec::new();
        let mut nodes = Vec::new();
        for entry in entries {
            match entry {
                MapEntryV::Entry(key, value) => {
                    let (key_ty, key_node) =
                        self.with_span(key.span, |this| this.val(&key.item, key.span));
                    self.with_span(key.span, |this| {
                        let string = this.u.string();
                        this.equate(key_ty, string, Reason::MapKey);
                        if let Val::String(label) = &key.item {
                            this.diagnose_if_duplicate(
                                label.as_str(),
                                seen.iter().map(String::as_str),
                            );
                            seen.push(label.as_str().to_string());
                        }
                    });
                    let (value_ty, value_node) =
                        self.with_span(value.span, |this| this.val(&value.item, value.span));
                    self.with_span(value.span, |this| {
                        this.equate(value_ty, elem, Reason::MapElem);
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
                        this.equate(spread_ty, map_ty, Reason::MapSpread);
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
                this.equate(ty, list, Reason::ListSpread);
                inner
            } else {
                ty
            };
            this.equate(entry_ty, elem, Reason::ListElem);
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
            .chain(self.env.builtins.value_names())
            .chain(LANGUAGE_CONSTANTS.iter().map(|&(name, _)| name));
        let suggestions = crate::text::near_names(name, candidates, 3)
            .into_iter()
            .map(str::to_string)
            .collect();
        let boundary = crate::typecheck::explain::hyphen_boundary(name, |p| {
            self.env.lookup_binding(p).is_some()
                || self.env.builtins.value_names().any(|n| n == p)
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
            let boundary = self.note_boundary_call(entry, tail, entry.fixed_arity());
            let body = self.u.arrows(params, tail);
            let ty = self.u.thunk(body);
            if let Some((result, missing)) = boundary {
                let exec = Exec {
                    head: CommandWord::Name(CommandName::Bare(entry.name.as_ref().into())),
                    argv: Argv::default(),
                    redirects: Redirects::default(),
                    site: Some(self.pending_site(result)),
                };
                let block = eta_exec(exec, missing, at, &mut self.synth_counter);
                return (ty, Val::thunk(Arc::new(block)));
            }
            return (ty, Val::Variable(entry.name.clone().into()));
        }
        let scheme = self.builtin_scheme(entry);
        let ty = self.u.instantiate(scheme);
        (ty, Val::Variable(entry.name.clone().into()))
    }

    // End of unit, not this read, decides whether the value is unit.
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
            Val::Bytes(v) => (self.u.bytes(), Val::Bytes(v.clone())),
            Val::Builtin(_) | Val::Handle(_) => {
                unreachable!("the elaborator writes no builtin or handle")
            }
            Val::Int(v) => (self.u.int(), Val::Int(*v)),
            Val::Float(v) => (self.u.float(), Val::Float(*v)),
            Val::Bool(v) => (self.u.bool(), Val::Bool(*v)),
            Val::Variable(name) => {
                if crate::syntax::is_control_operator(name) {
                    self.diagnose(TypeErrorKind::ControlOperatorAsValue {
                        name: name.to_string(),
                    });
                    (self.u.fresh_ty(), Val::Unit)
                } else {
                    match self.env.lookup_binding(name).cloned() {
                        Some((scheme, residual)) => {
                            let ty = self.u.instantiate(scheme);
                            self.note_residual_use(name, residual.as_ref(), ty);
                            self.note_unit_read(name, ty);
                            (ty, Val::Variable(name.clone()))
                        }
                        // Rows are borrowed, not cloned: a cloned row's scheme cache dies with it.
                        None => match self.env.builtins.clone().value(name) {
                            Some(entry) => self.builtin_value(entry, at),
                            // A base frame has no first-class value.
                            None if self.env.builtins.get(name).is_some() => {
                                self.diagnose(TypeErrorKind::BuiltinNotFirstClass {
                                    name: name.to_string(),
                                });
                                (self.u.fresh_ty(), Val::Unit)
                            }
                            None if self.env.is_handled(name) => {
                                self.diagnose(TypeErrorKind::HandlerNotFirstClass {
                                    name: name.to_string(),
                                });
                                (self.u.fresh_ty(), Val::Unit)
                            }
                            None if LANGUAGE_CONSTANTS.iter().any(|&(c, _)| c == &**name) => {
                                (self.u.bool(), Val::Variable(name.clone()))
                            }
                            None => {
                                self.diagnose_unbound(name);
                                (self.u.fresh_ty(), Val::Unit)
                            }
                        },
                    }
                }
            }
            Val::Thunk(comp) => {
                let (cty, comp) = self.scope(|this| this.comp(comp.shape()));
                (self.u.thunk(cty), Val::thunk(Arc::new(comp)))
            }
            Val::List(elems) => {
                let elem = self.u.fresh_ty();
                let nodes: Vec<_> = elems
                    .shape()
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
                    .extend_row(Label::Case(label.to_string()), payload_ty, rest);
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
                    .extend_row(Label::Field(label.to_string()), elem, tail);
                let record = self.u.record(row);
                self.equate(current_ty, record, Reason::RecordFieldRead);
                Key::Label(label.clone())
            }
            Key::Position(n) => {
                let list = self.u.list(elem);
                self.equate(current_ty, list, Reason::ListPositionRead);
                Key::Position(*n)
            }
            Key::Data(value) => {
                let (key_ty, value) = self.val(value, None);
                let map = self.u.map(elem);
                self.equate(current_ty, map, Reason::MapKeyRead);
                let string = self.u.string();
                self.equate(key_ty, string, Reason::MapIndexKey);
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
                self.equate(ty, number, Reason::Negation);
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
                self.equate(ty, scalar, Reason::Interpolation);
                (self.u.string(), Prim::Render(value))
            }
            Prim::Concat(parts) => {
                let mut nodes = Vec::new();
                for value in parts {
                    let (ty, value) = self.val(value, None);
                    let string = self.u.string();
                    self.equate(ty, string, Reason::Interpolation);
                    nodes.push(value);
                }
                (self.u.string(), Prim::Concat(nodes.into()))
            }
            Prim::Decode(value) => {
                let (ty, value) = self.val(value, None);
                let bytes = self.u.bytes();
                self.equate(ty, bytes, Reason::Capture);
                (self.u.string(), Prim::Decode(value))
            }
        }
    }

    fn not(&mut self, val: &Val) -> (TyId, Prim) {
        let (ty, val) = self.val(val, None);
        let bool_ = self.u.bool();
        self.equate(ty, bool_, Reason::NotOperand);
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
        self.equate(operand, lhs_ty, why.clone());
        self.equate(operand, rhs_ty, why.clone());
        if op == BinaryOp::Arith(ArithOp::Mod) {
            let int = self.u.int();
            self.equate(operand, int, why);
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
    use crate::ir::Name;
    use crate::source::FileId;
    use crate::ty::{CompTy, Row, Ty};
    use crate::typecheck::builtins::{Convention, scheme};
    use crate::typecheck::generate::ArgvBoundary;
    use crate::typecheck::generate::tests::{assert_solved_type, generator, refused, solved};
    use crate::typecheck::unify::{Unifier, WeakSource};
    use crate::typecheck::{Manifest, SessionSchemes};
    use std::borrow::Cow;

    fn fields(entries: Vec<(&str, Spanned<Val>)>) -> Arc<FieldsNode> {
        FieldsNode::new(
            entries
                .into_iter()
                .map(|(key, value)| (Name::from(key), value))
                .collect(),
        )
    }

    fn at(start: u32) -> Span {
        Span::new(FileId::DUMMY, start, start + 1)
    }

    fn value(start: u32, value: Val) -> Spanned<Val> {
        Spanned::new(at(start), value)
    }

    #[test]
    fn variable_reads_preserve_imported_token_identity_and_share_residuals() {
        let mut scratch = Unifier::new();
        let residual = scratch.fresh_ty();
        scratch.mark_weak(residual, &WeakSource::Residual);
        let residual_scheme = scratch.monomorphic(residual);
        let stored = scratch.snapshot_scheme(residual_scheme);

        let mut generator = Generator::seeded(SessionSchemes {
            bindings: vec![("imported".into(), Some(stored))],
            ..SessionSchemes::new(Manifest::default())
        });
        let seeded = generator.env.lookup_binding("imported").unwrap().0;
        let (first, node) = generator.val(&Val::Variable("imported".into()), None);
        assert_eq!(node, Val::Variable("imported".into()));
        let (second, _) = generator.val(&Val::Variable("imported".into()), None);
        assert_eq!(generator.residual_uses.len(), 1);
        let string = generator.u.string();
        generator.equate(first, string, Reason::Argument);
        let bool_ = generator.u.bool();
        generator.bind_mono("imported".into(), bool_);
        let (shadow, node) = generator.val(&Val::Variable("imported".into()), None);
        assert!(matches!(node, Val::Variable(_)));
        let mut u = solved(generator);
        assert_eq!(u.shown_ty(second), "String");
        let seeded_ty = u.instantiate(seeded);
        assert_eq!(u.shown_ty(seeded_ty), "String");
        assert_eq!(u.shown_ty(shadow), "Bool");
    }

    #[test]
    fn boundary_values_eta_expand_at_the_requested_span_and_keep_one_result_type() {
        let mut generator = generator();
        let entry = Decl::new(
            Cow::Borrowed("decode-at"),
            Convention::Value(scheme::from_json_at),
            "",
            true,
        );
        generator.env.builtins.push(vec![entry].into());
        let (node, schemes) = generator.generalizing(|this| {
            let (ty, node) = this.val(&Val::Variable("decode-at".into()), Some(at(7)));
            (node, vec![ty])
        });
        let Val::Thunk(block) = node else {
            panic!("boundary value is a thunk")
        };
        assert_eq!(block.shape().span, Some(at(7)));
        let crate::ir::CompKind::Lam { body, .. } = &block.shape().item else {
            panic!("declared argument is eta expanded")
        };
        let crate::ir::CompKind::Exec(exec) = &body.item else {
            panic!("boundary body is a saturated builtin call")
        };
        assert_eq!(exec.argv.len(), 1);
        let Some(site) = exec.site.as_ref() else {
            panic!("boundary result site")
        };
        let result = generator
            .pending_site_ty(site)
            .expect("pending boundary site");
        let stored = schemes[0];
        let first = generator.u.instantiate(stored);
        let second = generator.u.instantiate(stored);
        let expected_int = generator.u.embed_ty(&Ty::thunk(CompTy::arrows(
            [Ty::argv()],
            CompTy::pure(Ty::int()),
        )));
        let expected_bool = generator.u.embed_ty(&Ty::thunk(CompTy::arrows(
            [Ty::argv()],
            CompTy::pure(Ty::bool()),
        )));
        assert!(generator.equate(first, expected_int, Reason::Argument));
        assert!(!generator.equate(second, expected_bool, Reason::Argument));
        let (store, errors) = refused(generator);
        assert_eq!(errors.len(), 1);
        assert_eq!(store.shown_ty(result), "Integer");
    }

    #[test]
    fn builtin_values_leave_declared_unknown_computations_unknown() {
        fn unknown(binders: &mut crate::ty::Binders) -> Ty {
            Ty::thunk(CompTy::var(binders.comp()))
        }
        for boundary in [false, true] {
            let mut generator = generator();
            let entry = Decl::new(
                Cow::Borrowed("unknown"),
                Convention::Value(unknown),
                "",
                boundary,
            );
            let (ty, node) = generator.builtin_value(&entry, Some(at(1)));
            assert!(matches!(node, Val::Variable(_)));
            let wanted = Ty::thunk(CompTy::arrows([Ty::int()], CompTy::pure(Ty::bool())));
            let wanted_id = generator.u.embed_ty(&wanted);
            assert!(generator.equate(ty, wanted_id, Reason::Argument));
            let u = solved(generator);
            assert_solved_type(&u, ty, &wanted);
        }
    }

    #[test]
    fn unit_read_notes_wait_for_the_final_type() {
        let mut generator = generator();
        let ty = generator.u.fresh_ty();
        generator.bind_mono("result".into(), ty);
        generator.env.note_called("result".into(), "f".into());
        generator.with_span(Some(at(3)), |this| {
            let (read, _) = this.val(&Val::Variable("result".into()), None);
            this.gate(read, ArgvBoundary::InShell("echo".into()));
        });
        let unit = generator.u.unit();
        generator.equate(ty, unit, Reason::Argument);
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].pos, Some(at(3)));
        let call = errors[0].unit.as_ref().expect("unit read note");
        assert_eq!(call.name, "result");
        assert_eq!(call.callee, "f");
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
    fn duplicate_static_keys_are_diagnosed_in_updates_and_written_maps() {
        for form in 0..2 {
            let mut generator = generator();
            match form {
                0 => {
                    let base = Val::Record(fields(vec![("same", value(0, Val::Int(0)))]));
                    generator.prim(&Prim::Update {
                        base: value(0, base),
                        fields: vec![
                            ("same".into(), value(1, Val::Int(1))),
                            ("same".into(), value(2, Val::Int(2))),
                        ]
                        .into(),
                    });
                }
                _ => {
                    generator.prim(&Prim::Map(
                        vec![
                            MapEntryV::Entry(
                                value(0, Val::String("same".into())),
                                value(1, Val::Int(1)),
                            ),
                            MapEntryV::Entry(
                                value(3, Val::String("same".into())),
                                value(2, Val::Int(2)),
                            ),
                        ]
                        .into(),
                    ));
                }
            }
            let errors = refused(generator).1;
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(
                matches!(&errors[0].kind, TypeErrorKind::DuplicateField { label } if label == "same")
            );
            assert_eq!(errors[0].pos, Some(if form == 0 { at(2) } else { at(3) }));
        }
    }

    #[test]
    fn list_and_map_spreads_share_the_element_equations() {
        let mut generator = generator();
        let (list, _) = generator.prim(&Prim::List(
            vec![
                ValListElem::Single(value(1, Val::Int(1))),
                ValListElem::Spread(value(2, Val::list(vec![value(3, Val::Int(2))]))),
            ]
            .into(),
        ));
        let spread = Val::Map(fields(vec![("b", value(4, Val::Bool(false)))]));
        let (map, _) = generator.prim(&Prim::Map(
            vec![
                MapEntryV::Entry(value(5, Val::String("a".into())), value(6, Val::Bool(true))),
                MapEntryV::Spread(value(7, spread)),
            ]
            .into(),
        ));
        let u = solved(generator);
        assert_solved_type(&u, list, &Ty::list(Ty::int()));
        assert_solved_type(&u, map, &Ty::map(Ty::bool()));
    }

    #[test]
    fn index_shapes_are_equations_on_unknown_targets() {
        for (key, target) in [
            (
                Key::Label("field".into()),
                Ty::record(Row::extend(
                    Label::Field("field".into()),
                    Ty::int(),
                    Row::empty(),
                )),
            ),
            (Key::Position(0), Ty::list(Ty::int())),
            (Key::Data(Val::String("key".into())), Ty::map(Ty::int())),
        ] {
            let mut generator = generator();
            let unknown = generator.u.fresh_ty();
            generator.bind_mono("target".into(), unknown);
            let (result, node) = generator.prim(&Prim::Index {
                target: Val::Variable("target".into()),
                key: Spanned::new(at(2), key),
            });
            assert!(matches!(
                node,
                Prim::Index {
                    key: Spanned { span: Some(_), .. },
                    ..
                }
            ));
            let target_id = generator.u.embed_ty(&target);
            assert!(generator.equate(unknown, target_id, Reason::Argument));
            let u = solved(generator);
            assert_eq!(u.shown_ty(result), "Integer");
        }
    }

    #[test]
    fn indexing_a_literal_still_checks_a_computed_key() {
        let mut generator = generator();
        generator.prim(&Prim::Index {
            target: Val::Int(2),
            key: Spanned::new(at(1), Key::Data(Val::Variable("missing".into()))),
        });
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 2);
        assert!(matches!(
            errors[0].kind,
            TypeErrorKind::UnboundVariable { .. }
        ));
        assert!(matches!(
            errors[1].kind,
            TypeErrorKind::IndexOnLiteral { .. }
        ));
    }

    #[test]
    fn modulo_requires_integers() {
        let mut generator = generator();
        generator.prim(&Prim::Binary(
            BinaryOp::Arith(ArithOp::Mod),
            Val::Float(1.into()),
            Val::Float(2.into()),
        ));
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1);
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

    #[test]
    fn an_unbound_variable_is_refused_where_it_is_read() {
        assert_eq!(super::super::tests::error_codes("echo $nope"), ["T0071"]);
        assert_eq!(
            super::super::tests::error_codes("let f = { |x| $y }"),
            ["T0071"]
        );
        assert_eq!(
            super::super::tests::error_codes("let a = 1\necho $a"),
            Vec::<&str>::new()
        );
        assert_eq!(
            super::super::tests::error_codes("let t = $true; if $t { echo y } else { echo n }"),
            Vec::<&str>::new()
        );
    }
}
