//! Scope forms and options.

use super::control::JoinArm;
use super::{Expected, Generator, written};
use crate::ir::{
    Comp, CompKind, Fields, FieldsNode, Name, Pattern, Prim, Val, ValListElem, is_synthetic,
};
use crate::source::{Span, Spanned, WithSpan};
use crate::ty::{Binders, Label, Ty};
use crate::typecheck::builtins::{Arm, audit_record, handlers_ty};
use crate::typecheck::error::{Reason, TypeErrorKind, Unwritten};
use crate::typecheck::table::{self, Form, Holds, Key, Table, declared};
use crate::typecheck::unify::{CompHead, CompId, GradeId, TyId};
use std::sync::Arc;

impl Unwritten {
    fn of(value: &Val) -> Self {
        if let Some(name) = written(value) {
            return Self::Variable(name.to_owned());
        }
        match value {
            Val::Variable(_) => Self::Computed,
            Val::Map(_) => Self::Map,
            Val::List(_) => Self::List,
            Val::Thunk(block) => {
                let mut body = block.shape().as_ref();
                let mut params = 0;
                while let CompKind::Lam { body: rest, .. } = &body.item {
                    params += 1;
                    body = rest;
                }
                Self::Block { params }
            }
            Val::Unit => Self::Unit,
            _ => Self::Value,
        }
    }
}

fn hoisted_tail(comp: &Comp) -> Option<&Comp> {
    // Synthetic Bind ... Return(same name) identifies an elaborator-hoisted tail.
    let CompKind::Bind {
        pattern,
        comp: rhs,
        rest,
    } = &comp.item
    else {
        return None;
    };
    let Pattern::Name(name) = pattern.as_ref() else {
        return None;
    };
    let CompKind::Return(Val::Variable(tail)) = &rest.item else {
        return None;
    };
    (is_synthetic(name) && tail == name).then_some(rhs.as_ref())
}

/// The key of `table` at which the record literal `rest` returns reads
/// `name`, past the other names the elaborator hoisted out of it.
fn hoisted_into(table: &'static Table, name: &Name, mut rest: &Comp) -> Option<&'static Key> {
    if !is_synthetic(name) {
        return None;
    }
    loop {
        match &rest.item {
            CompKind::Bind {
                pattern,
                rest: next,
                ..
            } if matches!(pattern.as_ref(), Pattern::Name(other) if is_synthetic(other)) => {
                rest = next;
            }
            CompKind::Return(Val::Record(fields)) => {
                let (label, _) = fields.shape().iter().find(
                    |(_, value)| matches!(&value.item, Val::Variable(read) if read == name),
                )?;
                return table.keys.iter().find(|key| key.label == label.as_ref());
            }
            _ => return None,
        }
    }
}

fn unwritten(comp: &Comp) -> Unwritten {
    match &comp.item {
        CompKind::Return(value) => Unwritten::of(value),
        CompKind::Prim(Prim::Update { .. }) => Unwritten::Spread,
        CompKind::Prim(Prim::Map(_)) => Unwritten::Map,
        CompKind::Prim(Prim::List(_)) => Unwritten::List,
        _ => Unwritten::Computed,
    }
}

impl Generator {
    /// A declared type: `rule` closed, imported and instantiated here, as a
    /// builtin's scheme is.
    pub(super) fn declared(&mut self, rule: impl FnOnce(&mut Binders) -> Ty) -> TyId {
        let scheme = self.u.import_scheme(&Binders::close(rule));
        self.u.instantiate(scheme)
    }

    pub(super) fn diagnose_unwritten(&mut self, table: &'static Table, found: Unwritten) {
        self.diagnose(TypeErrorKind::OptionsNotWritten {
            form: table.form,
            found,
            offered: table.offered(),
            unit_ok: !table.total,
        });
    }

    /// A partial table's file tail, which must be its clauses written out.
    pub(super) fn file_options(&mut self, comp: &Comp, table: &'static Table) -> Comp {
        self.with_span(comp.span, |this| {
            let hoisted = hoisted_tail(comp);
            let item = match &comp.item {
                CompKind::Bind {
                    pattern,
                    comp: rhs,
                    rest,
                } if hoisted.is_none() => {
                    let rhs = this.let_(pattern, rhs);
                    this.bind(pattern, rhs, |this| ((), this.file_options(rest, table)))
                        .1
                }
                CompKind::Seq { first, rest } => {
                    this.seq(first, |this| ((), this.file_options(rest, table)))
                        .1
                }
                CompKind::Return(value @ (Val::Record(_) | Val::Unit)) => {
                    CompKind::Return(this.written_options(value, table, None))
                }
                _ => {
                    let tail = hoisted.unwrap_or(comp);
                    this.with_span(tail.span, |this| {
                        this.diagnose_unwritten(table, unwritten(tail));
                    });
                    this.statement(comp).1.item
                }
            };
            Spanned::with_span(comp.span, item)
        })
    }

    /// A table written as a record literal, `()` writing no keys.
    pub(super) fn written_options(
        &mut self,
        value: &Val,
        table: &'static Table,
        instance: Option<TyId>,
    ) -> Val {
        match value {
            Val::Record(fields) => Val::Record(self.check_options(fields, table, instance)),
            Val::Unit => {
                self.check_options(&FieldsNode::new(Fields::new()), table, instance);
                Val::Unit
            }
            _ => unreachable!("only a record or `()` writes a table"),
        }
    }

    /// `opts`, key by key. Given `instance`, the type a context fixed for a
    /// total table (its record, beneath any lists), each key is held to its
    /// field, so the keys make exactly the equations a whole meet with it
    /// would; otherwise each key draws its own type.
    pub(super) fn check_options(
        &mut self,
        opts: &FieldsNode,
        table: &'static Table,
        instance: Option<TyId>,
    ) -> Arc<FieldsNode> {
        let nodes = super::in_span_order(opts.shape())
            .into_iter()
            .map(|(label, value)| {
                let node = self.with_span(value.span, |this| {
                    this.check_option(label, &value.item, value.span, table, instance)
                });
                (label.clone(), Spanned::with_span(value.span, node))
            })
            .collect();
        let missing: Vec<_> = table
            .keys
            .iter()
            .filter(|key| table.total && !matches!(key.holds, Holds::Refused(_)))
            .filter(|key| !opts.shape().contains_key(key.label))
            .collect();
        if !missing.is_empty() {
            self.diagnose(TypeErrorKind::OptionsMissing {
                form: table.form,
                missing: missing.iter().map(|key| key.label).collect(),
                blanks: missing.iter().map(|key| key.blank).collect(),
            });
        }
        FieldsNode::new(nodes)
    }

    fn check_option(
        &mut self,
        label: &str,
        value: &Val,
        at: Option<Span>,
        table: &'static Table,
        instance: Option<TyId>,
    ) -> Val {
        let Some(key) = table.keys.iter().find(|key| key.label == label) else {
            let (_, node) = self.val(value, at);
            self.diagnose(TypeErrorKind::UnknownKey {
                form: table.form,
                key: label.to_string(),
                offered: table.offered(),
            });
            return node;
        };
        match key.holds {
            Holds::CatchAll => self.arm(value, Arm::CatchAll, at),
            Holds::At(_) => {
                let (found, node) = self.val(value, at);
                let declared = self.key_ty(instance, key);
                self.equate_held(declared, found, table, key);
                node
            }
            Holds::Handlers => {
                if let Val::Map(entries) = value {
                    let nodes = super::in_span_order(entries.shape())
                        .into_iter()
                        .map(|(label, value)| {
                            let node = self.arm(&value.item, Arm::Named(label), value.span);
                            (label.clone(), Spanned::with_span(value.span, node))
                        })
                        .collect();
                    Val::Map(FieldsNode::new(nodes))
                } else {
                    let (found, node) = self.val(value, at);
                    let declared = self.key_ty(instance, key);
                    self.equate_held(declared, found, table, key);
                    node
                }
            }
            Holds::Table(sub) => match value {
                Val::Record(fields) => {
                    let instance = instance.map(|record| self.field_of(record, key.label));
                    Val::Record(self.check_options(fields, sub, instance))
                }
                _ if sub.total => {
                    let (found, node) = self.val(value, at);
                    let declared = self.key_ty(instance, key);
                    self.equate_held(declared, found, table, key);
                    node
                }
                _ => {
                    self.diagnose(TypeErrorKind::TableNotWritten {
                        key: key.label,
                        first: sub.offered().first().copied(),
                        found: Unwritten::of(value),
                    });
                    self.val(value, at).1
                }
            },
            Holds::Each(sub) => {
                let list = self.key_ty(instance, key);
                if let Val::List(elems) = value {
                    let nodes: Vec<_> = (elems.shape().iter())
                        .map(|value| self.each_elem(value, false, sub, list))
                        .collect();
                    Val::list(nodes)
                } else {
                    let (found, node) = self.val(value, at);
                    self.equate_held(list, found, table, key);
                    node
                }
            }
            Holds::Refused(cause) => {
                let (_, node) = self.val(value, at);
                self.diagnose(TypeErrorKind::RefusedKey {
                    form: table.form,
                    key: key.label,
                    advice: cause.advice(),
                });
                node
            }
        }
    }

    /// What `key` holds its value to: its field of `instance`, or else a
    /// type drawn for this key alone.
    fn key_ty(&mut self, instance: Option<TyId>, key: &Key) -> TyId {
        match instance {
            Some(instance) => self.field_of(instance, key.label),
            None => self.key_instance(key),
        }
    }

    /// An instance of a total table's record type. Each key is drawn apart,
    /// as [`Table::ty`] types it, so no two keys share a node: a witness one
    /// key's use stamps never speaks for another's.
    pub(super) fn instance(&mut self, table: &'static Table) -> TyId {
        assert!(
            table.total,
            "{} is a partial table, which has no type",
            table.form
        );
        let empty = self.u.empty_row();
        let row = table.keys.iter().rev().fold(empty, |rest, key| {
            if matches!(key.holds, Holds::Refused(_)) {
                return rest;
            }
            let ty = self.key_instance(key);
            self.u.extend_row(Label::Field(key.label.into()), ty, rest)
        });
        self.u.record(row)
    }

    fn key_instance(&mut self, key: &Key) -> TyId {
        match key.holds {
            Holds::At(rule) => self.declared(rule),
            Holds::Handlers => self.declared(|_| handlers_ty()),
            Holds::Table(sub) => self.instance(sub),
            Holds::Each(sub) => {
                let elem = self.instance(sub);
                self.u.list(elem)
            }
            Holds::CatchAll | Holds::Refused(_) => {
                unreachable!("`{}` types no field", key.label)
            }
        }
    }

    /// The field `label` of `instance`, beneath any lists: read, not met, so
    /// projecting stamps no span on the instance.
    fn field_of(&self, instance: TyId, label: &str) -> TyId {
        let (field, _) = (self.u.record_field_at(instance, instance, label))
            .expect("a total table's instance has a field for each key it types");
        field
    }

    /// An element of a written list of `table`s, against `list`, the list's
    /// instance: a literal checked key by key against its fields, any other
    /// element met as the one-element list it contributes, and a spread's
    /// operand as the list it is.
    fn each_elem(
        &mut self,
        value: &Spanned<Val>,
        spread: bool,
        table: &'static Table,
        list: TyId,
    ) -> Spanned<Val> {
        self.with_span(value.span, |this| {
            let node = match &value.item {
                written @ (Val::Record(_) | Val::Unit) if !spread => {
                    this.written_options(written, table, Some(list))
                }
                computed => {
                    let (found, node) = this.val(computed, value.span);
                    let contributed = if spread {
                        let inner = this.u.fresh_ty();
                        let any_list = this.u.list(inner);
                        this.equate(found, any_list, Reason::ListSpread)
                            .then_some(found)
                    } else {
                        Some(this.u.list(found))
                    };
                    if let Some(contributed) = contributed {
                        let outcome = table::unify_declared(&mut this.u, table, list, contributed);
                        this.held(outcome);
                    }
                    node
                }
            };
            Spanned::with_span(value.span, node)
        })
    }

    /// A list with a spread, which the elaborator hoists out of the literal
    /// it is written in, checked as that literal's key would check it: when
    /// `rest` returns a record literal of the declared table reading the
    /// list at a key holding a list of tables, the list is bound to that
    /// key's field and checked element by element against it.
    pub(super) fn hoisted_each(
        &mut self,
        pattern: &Pattern,
        rhs: &Comp,
        rest: &Comp,
        expected: Expected<'_>,
    ) -> Option<Arc<Comp>> {
        let (
            Some((cty, &Reason::Declared(table))),
            Pattern::Name(name),
            CompKind::Prim(Prim::List(elems)),
        ) = (expected, pattern, &rhs.item)
        else {
            return None;
        };
        let CompHead::Return(_, record) = self.u.inspect_comp(cty) else {
            return None;
        };
        let key = hoisted_into(table, name, rest)?;
        let Holds::Each(sub) = key.holds else {
            return None;
        };
        let list = self.field_of(record, key.label);
        let node = self.with_span(rhs.span, |this| {
            this.bind_pattern(pattern, |this| {
                let nodes = elems
                    .iter()
                    .map(|entry| match entry {
                        ValListElem::Single(value) => {
                            ValListElem::Single(this.each_elem(value, false, sub, list))
                        }
                        ValListElem::Spread(value) => {
                            ValListElem::Spread(this.each_elem(value, true, sub, list))
                        }
                    })
                    .collect();
                let list_node = Spanned::with_span(rhs.span, CompKind::Prim(Prim::List(nodes)));
                (list_node, list)
            })
        });
        Some(Arc::new(node))
    }

    pub(in crate::typecheck) fn within(
        &mut self,
        opts: &FieldsNode,
        body: &Val,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let opts = self.check_options(opts, declared(Form::Within), None);
        let (cty, _, body) = self.scope(|this| {
            if let Some(Spanned {
                item: Val::Map(entries),
                ..
            }) = opts.shape().get("handlers")
            {
                for name in entries.shape().keys() {
                    this.env.bind_handler(name.to_string());
                }
            }
            this.scope_body(body, expected)
        });
        (cty, CompKind::Within { opts, body })
    }

    pub(in crate::typecheck) fn grant(
        &mut self,
        caps: &FieldsNode,
        body: &Val,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let caps = self.check_options(caps, declared(Form::Grant), None);
        let (cty, _, body) = self.scope_body(body, expected);
        (cty, CompKind::Grant { caps, body })
    }

    pub(in crate::typecheck) fn audit(&mut self, body: &Val) -> (CompId, CompKind) {
        let (_, (_, alpha), body) = self.scope_body(body, None);
        let record = audit_record(&mut self.u, alpha);
        (self.produces(record), CompKind::Audit { body })
    }

    pub(in crate::typecheck) fn spawn(
        &mut self,
        title: Option<&Spanned<Val>>,
        body: &Val,
    ) -> (CompId, CompKind) {
        let title = title.map(|title| {
            self.with_span(title.span, |this| {
                let (ty, node) = this.val(&title.item, title.span);
                let string = this.u.string();
                this.equate(ty, string, Reason::SpawnTitle);
                Spanned::with_span(title.span, node)
            })
        });
        let (_, (grade, ty), body) = self.scope_body(body, None);
        let handle = self.u.handle(grade, ty);
        (self.produces(handle), CompKind::Spawn { title, body })
    }

    pub(in crate::typecheck) fn gather(
        &mut self,
        body: &Val,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let (cty, _, body) = self.scope_body(body, expected);
        (cty, CompKind::Gather { body })
    }

    /// A scope form's body block, whose tail meets `expected`, and the
    /// producer it must be ready to run as.
    pub(super) fn scope_body(
        &mut self,
        body: &Val,
        expected: Expected<'_>,
    ) -> (CompId, (GradeId, TyId), Val) {
        self.body_block(
            body,
            expected,
            vec![],
            &Reason::ScopeBody,
            &Reason::ReturnShape,
        )
    }

    /// A block given `params`, whose tail meets `expected`, and the producer
    /// it must be ready to run as: `why` explains its shape, `ready` that it
    /// must run once given them.
    pub(super) fn body_block(
        &mut self,
        body: &Val,
        expected: Expected<'_>,
        params: Vec<TyId>,
        why: &Reason,
        ready: &Reason,
    ) -> (CompId, (GradeId, TyId), Val) {
        let grade = self.u.fresh_grade();
        let ty = self.u.fresh_ty();
        let producer = self.u.ret(grade, ty);
        let tail_why = match expected {
            Some((exp, exp_why)) => {
                self.equate_comp(exp, producer, exp_why.clone());
                exp_why
            }
            None => ready,
        };
        let arm = JoinArm::with_reasons(body, None, params, why.clone(), ready.clone());
        let node = self.check_arm(&arm, producer, tail_why);
        (producer, (grade, ty), node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Argv, CommandName, CommandWord, Redirects};
    use crate::source::FileId;
    use crate::ty::Ty;
    use crate::typecheck::generate::tests::{generator, refused, shown, solved};
    use crate::typecheck::generate::{exec_node, lambda_comp};

    static OPTIONAL: Table = Table {
        form: "custom",
        keys: &[Key {
            label: "flag",
            holds: Holds::At(|_| Ty::bool()),
            blank: None,
            reason: None,
        }],
        total: false,
    };

    static TOTAL: Table = Table {
        form: "custom",
        keys: OPTIONAL.keys,
        total: true,
    };

    static EMPTY: Table = Table {
        form: "custom",
        keys: &[],
        total: false,
    };

    fn file_errors(source: &str, table: &'static Table) -> Vec<crate::TypeError> {
        match crate::compile::compile_and_typecheck(
            source,
            crate::test_helper::core_schemes(),
            FileId::DUMMY,
            None,
            crate::typecheck::Unit::Host(table),
            &mut crate::compile::no_modules,
        ) {
            Ok(_) => Vec::new(),
            Err(crate::compile::CompileError::Types(errors)) => errors,
            Err(error) => panic!("{source}: {error:?}"),
        }
    }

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

    fn node(start: u32, item: CompKind) -> Comp {
        Spanned::new(at(start), item)
    }

    fn command(start: u32, name: &str) -> Comp {
        node(
            start,
            exec_node(
                &CommandWord::Name(CommandName::Bare(name.into())),
                Argv::default(),
                Redirects::default(),
                None,
            ),
        )
    }

    fn block(comp: Comp) -> Val {
        Val::thunk(Arc::new(comp))
    }

    fn arm(params: &[&str], body: Comp) -> Val {
        block(lambda_comp(
            body.span,
            params.iter().map(|name| (*name).into()).collect(),
            body.item,
        ))
    }

    #[test]
    fn within_grant_guard_and_gather_preserve_the_body_producer() {
        for output in [false, true] {
            for form in 0..4 {
                let mut generator = generator();
                let comp = if output {
                    command(1, "emit")
                } else {
                    node(1, CompKind::Return(Val::Int(1)))
                };
                let guard_body = arm(&["resource"], comp.clone());
                let body = block(comp);
                let opts = FieldsNode::new(Fields::new());
                let (cty, _) = match form {
                    0 => generator.within(&opts, &body, None),
                    1 => generator.grant(&opts, &body, None),
                    2 => generator.guard(
                        Some(at(0)),
                        &block(node(0, CompKind::Return(Val::Unit))),
                        &guard_body,
                        &arm(&["resource", "end"], command(2, "release")),
                        None,
                    ),
                    _ => generator.gather(&body, None),
                };
                let u = solved(generator);
                assert_eq!(
                    u.shown_comp(cty),
                    if output { "Command" } else { "Returns Integer" }
                );
            }
        }
    }

    #[test]
    fn scope_bodies_require_ready_thunks_and_guard_release_is_checked_independently() {
        let mut generator = generator();
        generator.gather(&Val::Int(1), None);
        generator.guard(
            None,
            &block(node(1, CompKind::Return(Val::Int(1)))),
            &arm(&["resource"], node(2, CompKind::Return(Val::Int(1)))),
            &arm(&["resource"], node(3, CompKind::Return(Val::Unit))),
            None,
        );
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(matches!(errors[0].reason, Some(Reason::ScopeBody)));
        assert!(matches!(errors[1].reason, Some(Reason::GuardRelease)));
    }

    #[test]
    fn audit_keeps_the_raw_output_unit_instead_of_capturing_text() {
        let mut generator = generator();
        let (cty, item) = generator.audit(&block(command(1, "emit")));
        assert!(matches!(item, CompKind::Audit { .. }));
        let mut u = solved(generator);
        let unit = u.unit();
        let expected = audit_record(&mut u, unit);
        assert_eq!(
            u.shown_comp(cty),
            format!("Returns {}", u.shown_ty(expected))
        );
    }

    #[test]
    fn spawn_preserves_the_child_grade_in_its_handle_and_title_span() {
        let mut generator = generator();
        let (cty, item) = generator.spawn(
            Some(&Spanned::new(at(1), Val::String("child".into()))),
            &block(command(2, "emit")),
        );
        let CompKind::Spawn {
            title: Some(title), ..
        } = item
        else {
            panic!("spawn title preserved")
        };
        assert_eq!(title.span, Some(at(1)));
        let u = solved(generator);
        assert_eq!(u.shown_comp(cty), "Returns Handle Command");

        let mut generator = self::generator();
        generator.spawn(
            Some(&Spanned::new(at(4), Val::Int(1))),
            &block(command(5, "emit")),
        );
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].pos, Some(at(4)));
        assert!(matches!(errors[0].reason, Some(Reason::SpawnTitle)));
    }

    #[test]
    fn options_check_in_source_order_but_keep_their_original_field_order() {
        static TABLE: Table = Table {
            form: "test scope",
            keys: &[
                Key {
                    label: "later",
                    holds: Holds::At(|_| Ty::string()),
                    blank: None,
                    reason: None,
                },
                Key {
                    label: "early",
                    holds: Holds::At(|_| Ty::bool()),
                    blank: None,
                    reason: None,
                },
                Key {
                    label: "absent",
                    holds: Holds::At(|_| Ty::string()),
                    blank: None,
                    reason: None,
                },
            ],
            total: true,
        };
        let mut generator = generator();
        let opts = fields(vec![
            ("later", Spanned::new(at(5), Val::Int(1))),
            ("early", Spanned::new(at(2), Val::Int(2))),
        ]);
        let nodes = generator.check_options(&opts, &TABLE, None);
        assert_eq!(nodes.shape()["later"].span, Some(at(5)));
        assert_eq!(nodes.shape()["early"].span, Some(at(2)));
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors.iter().any(|error| matches!(
            &error.kind, TypeErrorKind::OptionsMissing { missing, .. } if missing == &["absent"]
        )));
        let positions: Vec<_> = errors.iter().filter_map(|error| error.pos).collect();
        assert_eq!(positions, [at(2), at(5)]);
    }

    #[test]
    fn grant_options_keep_unknown_refused_and_vocabulary_refusals_distinct() {
        let mut generator = generator();
        let caps = fields(vec![
            ("missing", Spanned::new(at(1), Val::Unit)),
            ("detach", Spanned::new(at(2), Val::Bool(true))),
            ("net", Spanned::new(at(3), Val::Int(1))),
        ]);
        generator.grant(&caps, &block(command(4, "emit")), None);
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(matches!(errors[0].kind, TypeErrorKind::UnknownKey { .. }));
        assert!(matches!(
            errors[1].kind,
            TypeErrorKind::RefusedKey { key: "detach", .. }
        ));
        assert!(matches!(errors[2].reason, Some(Reason::Vocabulary(_))));
        assert_eq!(errors[2].pos, Some(at(3)));
    }

    #[test]
    fn written_nested_tables_constrain_their_values_at_the_form() {
        let mut generator = generator();
        let unknown = generator.u.fresh_ty();
        generator.bind_mono("targets".into(), unknown);
        let caps = fields(vec![(
            "exec",
            Spanned::new(
                at(1),
                Val::record(vec![(
                    "allow".into(),
                    Spanned::new(at(2), Val::Variable("targets".into())),
                )]),
            ),
        )]);
        generator.grant(&caps, &block(command(3, "emit")), None);
        let string = generator.u.string();
        assert!(!generator.equate(unknown, string, Reason::Argument));
        let (store, errors) = refused(generator);
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(matches!(error.kind, TypeErrorKind::TyMismatch { .. }));
        assert_eq!(
            store.shown_ty(unknown),
            shown(&Ty::list(
                crate::typecheck::table::EXEC_TARGET.ty(&mut Binders::default())
            ))
        );
    }

    #[test]
    fn bound_nested_tables_are_refused_without_guessing_their_contents() {
        let mut generator = generator();
        let unknown = generator.u.fresh_ty();
        generator.bind_mono("caps".into(), unknown);
        let caps = fields(vec![(
            "exec",
            Spanned::new(at(2), Val::Variable("caps".into())),
        )]);
        generator.grant(&caps, &block(command(3, "emit")), None);
        let string = generator.u.string();
        assert!(generator.equate(unknown, string, Reason::Argument));
        let (store, errors) = refused(generator);
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(matches!(&error.kind, TypeErrorKind::TableNotWritten {
            key: "exec", found: Unwritten::Variable(name), ..
        } if name == "caps"));
        assert_eq!(error.pos, Some(at(2)));
        assert_eq!(store.shown_ty(unknown), "String");
    }

    #[test]
    fn within_installs_named_arms_only_for_its_body_and_keeps_arm_spans() {
        let mut generator = generator();
        generator.env.bind_handler("outer".into());
        let entries = fields(vec![(
            "tool",
            Spanned::new(
                at(1),
                block(node(
                    2,
                    CompKind::Lam {
                        param: "args".into(),
                        body: Arc::new(command(3, "tool")),
                    },
                )),
            ),
        )]);
        let opts = fields(vec![("handlers", Spanned::new(at(0), Val::Map(entries)))]);
        let (cty, item) = generator.within(&opts, &block(command(4, "tool")), None);
        let CompKind::Within { opts, .. } = item else {
            panic!("within preserved")
        };
        let Val::Map(entries) = &opts.shape()["handlers"].item else {
            panic!("handler map preserved")
        };
        assert_eq!(entries.shape()["tool"].span, Some(at(1)));
        assert!(generator.env.is_handled("outer"));
        assert!(!generator.env.is_handled("tool"));
        assert!(generator.env.lookup_scheme("args").is_none());
        let u = solved(generator);
        assert_eq!(u.shown_comp(cty), "Command");
    }

    #[test]
    fn written_handler_maps_bind_labels_for_body_diagnostics_but_bound_maps_do_not() {
        for (source, handled) in [
            (
                "within [handlers: [:, tool: { |args| echo ...$args }]] { tool () }",
                true,
            ),
            (
                "let h = [:, tool: { |args| echo ...$args }]; within [handlers: $h] { tool () }",
                false,
            ),
        ] {
            let errors = crate::compile::compile_and_typecheck(
                source,
                crate::test_helper::core_schemes(),
                FileId::DUMMY,
                None,
                crate::typecheck::Unit::Script,
                &mut crate::compile::no_modules,
            )
            .expect_err("unit is not a command argument");
            let crate::compile::CompileError::Types(errors) = errors else {
                panic!("{source}: {errors:?}")
            };
            let [error] = &errors[..] else {
                panic!("one argv refusal: {errors:?}")
            };
            assert!(matches!(
                error.kind,
                TypeErrorKind::ExecArgNotText { handled: found, .. } if found == handled
            ));
        }
    }

    #[test]
    fn unwritten_classification_is_syntactic_and_never_prints_synthetic_names() {
        use crate::ir::synthetic;
        for (value, found) in [
            (Val::Variable(synthetic("tail", 0)), Unwritten::Computed),
            (
                block(node(
                    1,
                    CompKind::Return(arm(&["inner"], node(2, CompKind::Return(Val::Unit)))),
                )),
                Unwritten::Block { params: 0 },
            ),
            (Val::Unit, Unwritten::Unit),
        ] {
            assert_eq!(Unwritten::of(&value), found);
            assert_eq!(unwritten(&node(0, CompKind::Return(value))), found);
        }
    }

    #[test]
    fn hoisted_tails_require_a_synthetic_name_returned_unchanged() {
        let name = crate::ir::synthetic("tail", 0);
        for (pattern, value, expected) in [
            (
                Pattern::Name(name.clone()),
                Val::Variable(name.clone()),
                true,
            ),
            (
                Pattern::Name("tail".into()),
                Val::Variable("tail".into()),
                false,
            ),
            (
                Pattern::Name(name.clone()),
                Val::Variable("other".into()),
                false,
            ),
            (Pattern::Name(name), Val::Unit, false),
            (Pattern::Wildcard, Val::Unit, false),
        ] {
            let comp = node(
                0,
                CompKind::bind(
                    pattern,
                    node(1, CompKind::Return(Val::Unit)),
                    node(2, CompKind::Return(value)),
                ),
            );
            let rhs = hoisted_tail(&comp);
            assert_eq!(rhs.is_some(), expected);
            if let Some(rhs) = rhs {
                let CompKind::Bind { comp, .. } = &comp.item else {
                    panic!("constructed bind")
                };
                assert!(std::ptr::eq(rhs, comp.as_ref()));
            }
        }
        assert!(hoisted_tail(&node(0, CompKind::Return(Val::Unit))).is_none());
    }

    #[test]
    fn rejected_tails_still_check_their_computations() {
        let mut generator = generator();
        generator.file_options(&node(1, CompKind::Force(Val::Int(1))), &OPTIONAL);
        let errors = refused(generator).1;
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(matches!(
            errors[0].kind,
            TypeErrorKind::OptionsNotWritten { .. }
        ));
        assert!(matches!(errors[1].reason, Some(Reason::ForceOperand)));
        assert_eq!(errors[1].pos, Some(at(1)));
    }

    #[test]
    fn file_options_accept_written_records_unit_and_empty_files() {
        for source in [
            "[flag: true]",
            "return [flag: true]",
            "let value = 7; echo preparing; let value = true; return [flag: $value]",
            "return [flag: !{ return true }]",
            "()",
            "return ()",
            "return",
            "",
        ] {
            assert!(file_errors(source, &OPTIONAL).is_empty(), "{source}");
        }
    }

    #[test]
    fn a_total_table_written_as_unit_or_an_empty_file_misses_every_key() {
        for source in ["return ()", ""] {
            let errors = file_errors(source, &TOTAL);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(
                matches!(&error.kind, TypeErrorKind::OptionsMissing { missing, .. } if missing == &["flag"])
            );
        }
    }

    #[test]
    fn file_options_rebuild_the_written_value_and_keep_its_spans() {
        for value in [
            Val::Unit,
            Val::record(vec![("flag".into(), Spanned::new(at(2), Val::Bool(true)))]),
        ] {
            let mut generator = generator();
            let comp = generator.file_options(&node(1, CompKind::Return(value.clone())), &OPTIONAL);
            assert_eq!(comp.span, Some(at(1)));
            if let CompKind::Return(Val::Record(fields)) = &comp.item {
                assert_eq!(fields.shape()["flag"].span, Some(at(2)));
                assert!(matches!(fields.shape()["flag"].item, Val::Bool(true)));
            }
            solved(generator);
            assert_eq!(comp.item, CompKind::Return(value));
        }
    }

    #[test]
    fn file_options_refuse_each_unwritten_tail_shape() {
        for (source, found) in [
            (
                "let cfg = [flag: true]; return $cfg",
                Unwritten::Variable("cfg".into()),
            ),
            ("return !{ return [flag: true] }", Unwritten::Computed),
            ("return [:]", Unwritten::Map),
            ("let key = 'flag'; return [$key: true]", Unwritten::Map),
            ("return []", Unwritten::List),
            ("let xs = []; return [...$xs]", Unwritten::List),
            ("return { [flag: true] }", Unwritten::Block { params: 0 }),
            (
                "return { |a b| [flag: true] }",
                Unwritten::Block { params: 2 },
            ),
            ("let value = 1", Unwritten::Let),
            ("return 7", Unwritten::Value),
        ] {
            let errors = file_errors(source, &OPTIONAL);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(
                matches!(&error.kind, TypeErrorKind::OptionsNotWritten {
                found: actual, unit_ok: true, ..
            } if actual == &found),
                "{source}: {error:?}"
            );
        }
    }

    #[test]
    fn both_bare_and_returned_spreads_are_classified_at_the_spread() {
        for tail in ["[...$cfg, flag: false]", "return [...$cfg, flag: false]"] {
            let source = format!("let cfg = [flag: true]; {tail}");
            let errors = file_errors(&source, &OPTIONAL);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(matches!(
                error.kind,
                TypeErrorKind::OptionsNotWritten {
                    found: Unwritten::Spread,
                    ..
                }
            ));
            let pos = error.pos.expect("spread tail");
            assert_eq!(
                &source[pos.start as usize..pos.end as usize],
                "[...$cfg, flag: false]"
            );
            assert_eq!(
                error.kind.render_label(),
                "a spread hides which keys it brings"
            );
        }
    }

    #[test]
    fn computed_tail_diagnostics_exclude_return() {
        for tail in [
            "!{ return [flag: true] }",
            "return !{ return [flag: true] }",
        ] {
            let source = format!("echo preparing; {tail}");
            let errors = file_errors(&source, &OPTIONAL);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(matches!(
                error.kind,
                TypeErrorKind::OptionsNotWritten {
                    found: Unwritten::Computed,
                    ..
                }
            ));
            let pos = error.pos.expect("computed tail");
            assert_eq!(
                &source[pos.start as usize..pos.end as usize],
                "!{ return [flag: true] }"
            );
        }
    }

    #[test]
    fn rejected_hoisted_tails_keep_full_node_spans_but_diagnose_the_rhs() {
        let mut generator = generator();
        let name = crate::ir::synthetic("tail", 0);
        let source = node(
            0,
            CompKind::bind(
                Pattern::Name(name.clone()),
                node(
                    3,
                    CompKind::Force(block(node(4, CompKind::Return(Val::Unit)))),
                ),
                node(9, CompKind::Return(Val::Variable(name))),
            ),
        );
        let comp = generator.file_options(&source, &OPTIONAL);
        assert_eq!(comp.span, Some(at(0)));
        let CompKind::Bind {
            comp: rhs, rest, ..
        } = &comp.item
        else {
            panic!("hoisted bind preserved")
        };
        assert_eq!(rhs.span, Some(at(3)));
        assert_eq!(rest.span, Some(at(9)));
        let errors = refused(generator).1;
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(matches!(
            error.kind,
            TypeErrorKind::OptionsNotWritten {
                found: Unwritten::Computed,
                ..
            }
        ));
        assert_eq!(error.pos, Some(at(3)));
    }

    #[test]
    fn nested_spreads_are_computed_and_never_name_the_hoisted_binder() {
        for source in [
            "let cfg = [allow: [], deny: []]; grant [exec: [...$cfg, deny: []]] { echo ok }; return ()",
            "let cfg = [allow: [], deny: []]; return [exec: [...$cfg, deny: []]]",
        ] {
            let errors = file_errors(source, declared(Form::Grant));
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(matches!(
                error.kind,
                TypeErrorKind::TableNotWritten {
                    key: "exec",
                    found: Unwritten::Computed,
                    ..
                }
            ));
            assert_eq!(error.kind.render_label(), "a computed value hides its keys");
            for text in [
                error.message(),
                error.kind.render_label(),
                error.hint().expect("rewrite"),
            ] {
                assert!(!text.contains('%'), "{text}");
            }
            let pos = error.pos.expect("nested value");
            assert_eq!(
                &source[pos.start as usize..pos.end as usize],
                "[...$cfg, deny: []]"
            );
        }
    }

    #[test]
    fn file_options_preserve_exact_tail_spans_through_bind_and_seq() {
        for prefix in 0..2 {
            let mut generator = generator();
            let unit = generator.u.unit();
            generator.bind_mono("cfg".into(), unit);
            let tail = node(9, CompKind::Return(Val::Variable("cfg".into())));
            let comp = match prefix {
                0 => node(
                    0,
                    CompKind::bind(
                        Pattern::Name("value".into()),
                        node(1, CompKind::Return(Val::Int(1))),
                        tail,
                    ),
                ),
                _ => node(
                    0,
                    CompKind::Seq {
                        first: Arc::new(command(1, "echo")),
                        rest: Arc::new(tail),
                    },
                ),
            };
            generator.file_options(&comp, &OPTIONAL);
            let errors = refused(generator).1;
            let [error] = &errors[..] else {
                panic!("{errors:?}")
            };
            assert!(
                matches!(&error.kind, TypeErrorKind::OptionsNotWritten { found: Unwritten::Variable(name), .. } if name == "cfg")
            );
            assert_eq!(error.pos, Some(at(9)));
        }
    }

    #[test]
    fn missing_keys_are_located_at_the_terminal_record() {
        static TABLE: Table = Table {
            form: "custom",
            keys: &[
                Key {
                    label: "flag",
                    holds: Holds::At(|_| Ty::bool()),
                    blank: None,
                    reason: None,
                },
                Key {
                    label: "other",
                    holds: Holds::At(|_| Ty::bool()),
                    blank: None,
                    reason: None,
                },
            ],
            total: true,
        };
        for source in [
            "echo preparing; return [other: true]",
            "if true { echo preparing; [other: true] } else { [flag: true, other: true] }",
        ] {
            let errors = file_errors(source, &TABLE);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(
                matches!(&error.kind, TypeErrorKind::OptionsMissing { missing, .. } if missing == &["flag"])
            );
            let pos = error.pos.expect("terminal record");
            assert_eq!(
                &source[pos.start as usize..pos.end as usize],
                "[other: true]"
            );
        }
    }

    #[test]
    fn written_options_refuse_duplicate_keys_at_the_second_value() {
        for (source, table, value) in [
            ("return [flag: true, flag: false]", &OPTIONAL, "false"),
            (
                "return [exec: [allow: [], allow: []]]",
                declared(Form::Grant),
                "[]",
            ),
        ] {
            let errors = file_errors(source, table);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(matches!(error.kind, TypeErrorKind::DuplicateField { .. }));
            let pos = error.pos.expect("second value");
            assert_eq!(pos.start as usize, source.rfind(value).unwrap());
            assert_eq!(&source[pos.start as usize..pos.end as usize], value);
        }
    }

    #[test]
    fn unwritten_tails_carry_totality_and_the_offering() {
        for (table, source, offering, unit_ok) in [
            (&TOTAL, "let value = true", &["flag"][..], false),
            (&OPTIONAL, "return 7", &["flag"][..], true),
            (&EMPTY, "return 7", &[][..], true),
        ] {
            let errors = file_errors(source, table);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(
                matches!(&error.kind, TypeErrorKind::OptionsNotWritten {
                    offered, unit_ok: actual, ..
                } if offered == offering && *actual == unit_ok),
                "{source}: {error:?}"
            );
        }
    }

    #[test]
    fn a_total_tail_checks_through_let_if_and_case_arms() {
        for source in [
            "echo preparing; return [flag: !{ return true }]",
            "if true { let v = true; return [flag: $v] } else { return [flag: false] }",
            "let s = `on; case $s [`on: { |_| let v = true; [flag: $v] }, `off: { |_| [flag: false] }]",
            "let cfg = [flag: true]; return $cfg",
        ] {
            assert!(file_errors(source, &TOTAL).is_empty(), "{source}");
        }
        for source in [
            "if true { let v = 1; return [flag: $v] } else { return [flag: false] }",
            "let s = `on; case $s [`on: { |_| let v = 1; [flag: $v] }]",
        ] {
            let errors = file_errors(source, &TOTAL);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(
                matches!(&error.reason, Some(Reason::OptionField { form: "custom", key }) if key == "flag"),
                "{source}: {error:?}"
            );
            let pos = error.pos.expect("the key's value");
            assert_eq!(&source[pos.range()], "$v");
        }
    }

    /// The rc's record literal, its blanks written, without the keys `omitted`.
    fn rc_record(omitted: &[&str]) -> String {
        let rc = crate::test_helper::rc_source(&[]);
        rc.strip_prefix("return ")
            .expect("rc_source returns its record")
            .lines()
            .filter(|line| {
                !omitted
                    .iter()
                    .any(|label| line.trim_start().starts_with(&format!("{label}:")))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn rc_errors(source: &str) -> Vec<crate::TypeError> {
        file_errors(source, declared(Form::Rc))
    }

    #[test]
    fn computed_rc_values_check_against_the_rcs_type() {
        for source in [
            format!("let cfg = {}\nreturn $cfg", rc_record(&[])),
            format!(
                "let base = {}\nreturn [...$base, bell: true]",
                rc_record(&[])
            ),
            format!(
                "let l = [open-files: `inherit, core-bytes: `inherit, stack-bytes: `inherit]\n{}",
                crate::test_helper::rc_source(&[("limits", "$l")])
            ),
        ] {
            let errors = rc_errors(&source);
            assert!(errors.is_empty(), "{source}: {errors:?}");
        }
    }

    #[test]
    fn a_missing_rc_key_is_one_error_written_or_bound() {
        let record = rc_record(&["bell"]);
        let errors = rc_errors(&format!("return {record}"));
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(
            matches!(&error.kind, TypeErrorKind::OptionsMissing { missing, .. } if missing == &["bell"]),
            "{error:?}"
        );
        let errors = rc_errors(&format!("let cfg = {record}\nreturn $cfg"));
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(
            matches!(error.reason, Some(Reason::Declared(table)) if std::ptr::eq(table, declared(Form::Rc))),
            "{error:?}"
        );
        assert!(error.message().contains("bell"), "{error:?}");
    }

    #[test]
    fn a_computed_limits_missing_a_key_is_worded_by_rc_limits() {
        let source = format!(
            "let l = [open-files: `inherit, stack-bytes: `inherit]\n{}",
            crate::test_helper::rc_source(&[("limits", "$l")])
        );
        let errors = rc_errors(&source);
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(
            matches!(error.reason, Some(Reason::Declared(table)) if table.form == "rc limits"),
            "{error:?}"
        );
        assert!(error.message().contains("core-bytes"), "{error:?}");
        let pos = error.pos.expect("the key's value");
        assert_eq!(&source[pos.range()], "$l");
    }

    #[test]
    fn an_rc_ending_in_a_let_does_not_offer_unit() {
        let errors = rc_errors(&format!(
            "{}\nlet done = true",
            crate::test_helper::rc_source(&[])
        ));
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(
            matches!(
                error.kind,
                TypeErrorKind::OptionsNotWritten {
                    found: Unwritten::Let,
                    unit_ok: false,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(error.kind.code(), "T0077");
        assert!(
            !error.hint().is_some_and(|hint| hint.contains("return ()")),
            "{error:?}"
        );
    }

    /// The rc's record literal with `fields` written over its blanks.
    fn rc_with(fields: &[(&str, &str)]) -> String {
        crate::test_helper::rc_source(fields)
            .strip_prefix("return ")
            .expect("rc_source returns its record")
            .to_owned()
    }

    #[test]
    fn a_literal_rc_is_accepted_exactly_when_the_same_rc_bound_is() {
        let startup =
            |result: &str| rc_with(&[("startup", &format!("`set {{ return {result} }}"))]);
        for (second, accepted) in [("2", true), ("'x'", false)] {
            let (a, b) = (startup("1"), startup(second));
            for source in [
                format!("if true {{ return {a} }} else {{ return {b} }}"),
                format!("let b = {b}\nif true {{ return {a} }} else {{ return $b }}"),
                format!("let a = {a}\nif true {{ return $a }} else {{ return {b} }}"),
                format!("let a = {a}\nlet b = {b}\nif true {{ return $a }} else {{ return $b }}"),
            ] {
                let errors = rc_errors(&source);
                assert_eq!(errors.is_empty(), accepted, "{source}: {errors:?}");
            }
        }
    }

    #[test]
    fn every_arm_of_a_join_is_checked_against_the_declared_table() {
        let (full, short) = (rc_record(&[]), rc_record(&["bell"]));
        for source in [
            format!("if true {{ return {full} }} else {{ return {short} }}"),
            format!(
                "let s = `on; case $s [`on: {{ |_| return {full} }}, `off: {{ |_| return {short} }}]"
            ),
            format!("try {{ return {full} }} {{ |_| return {short} }}"),
        ] {
            let errors = rc_errors(&source);
            let [error] = &errors[..] else {
                panic!("{source}: {errors:?}")
            };
            assert!(
                matches!(&error.kind, TypeErrorKind::OptionsMissing { missing, .. } if missing == &["bell"]),
                "{source}: {error:?}"
            );
            assert_eq!(error.kind.code(), "T0081");
            let hint = error.hint().expect("the missing key's blank");
            assert!(hint.contains("bell: false"), "{hint}");
        }
    }

    const MANIFEST_A: &str = "[name: 'a', handlers: [:], hooks: [], keybindings: []]";

    #[test]
    fn a_written_plugin_list_is_checked_element_by_element() {
        let second = "[name: 'b', handlers: [:], hooks: []]";
        let source =
            crate::test_helper::rc_source(&[("plugins", &format!("[{MANIFEST_A}, {second}]"))]);
        let errors = rc_errors(&source);
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(
            matches!(&error.kind, TypeErrorKind::OptionsMissing { form: "plugin manifest", missing, .. } if missing == &["keybindings"]),
            "{error:?}"
        );
        let pos = error.pos.expect("the second manifest");
        assert_eq!(&source[pos.range()], second);
        let hint = error.hint().expect("the missing key's blank");
        assert!(hint.contains("keybindings: []"), "{hint}");
    }

    #[test]
    fn a_written_plugin_list_with_a_spread_is_checked_element_by_element() {
        let source = format!(
            "let good = [{MANIFEST_A}]\nlet bad = [name: 'b', handlers: [:], hooks: []]\n{}",
            crate::test_helper::rc_source(&[("plugins", "[...$good, $bad]")])
        );
        let errors = rc_errors(&source);
        let [error] = &errors[..] else {
            panic!("{source}: {errors:?}")
        };
        assert!(
            matches!(error.reason, Some(Reason::Declared(table)) if table.form == "plugin manifest"),
            "{error:?}"
        );
        let pos = error.pos.expect("the computed element");
        assert_eq!(&source[pos.range()], "$bad");
        let hint = error.hint().expect("the missing key's blank");
        assert!(hint.contains("keybindings: []"), "{hint}");
        let source = format!(
            "let good = [{MANIFEST_A}]\n{}",
            crate::test_helper::rc_source(&[("plugins", &format!("[...$good, {MANIFEST_A}]"))])
        );
        let errors = rc_errors(&source);
        assert!(errors.is_empty(), "{source}: {errors:?}");
    }

    #[test]
    fn an_inline_manifest_is_checked_key_by_key() {
        let arms = "[:, first: { |args| return 1 }, second: { |args| return true }]";
        let manifest = format!("[name: 'p', handlers: {arms}, hooks: [], keybindings: []]");
        let source = crate::test_helper::rc_source(&[("plugins", &format!("[{manifest}]"))]);
        let errors = rc_errors(&source);
        assert_eq!(errors.len(), 2, "{source}: {errors:?}");
        for (error, name, arm) in [
            (&errors[0], "first", "{ |args| return 1 }"),
            (&errors[1], "second", "{ |args| return true }"),
        ] {
            assert!(
                matches!(&error.reason, Some(Reason::StandsIn(crate::typecheck::error::Standing::Command(found))) if found == name),
                "{source}: {error:?}"
            );
            let pos = error.pos.expect("arm");
            assert_eq!(&source[pos.range()], arm);
        }
        let manifest = "[name: 'p', handlers: [:], hooks: [], keybindings: [], capabilities: [:]]";
        let source = crate::test_helper::rc_source(&[("plugins", &format!("[{manifest}]"))]);
        let errors = rc_errors(&source);
        let [error] = &errors[..] else {
            panic!("{source}: {errors:?}")
        };
        assert!(
            matches!(
                error.kind,
                TypeErrorKind::RefusedKey {
                    key: "capabilities",
                    ..
                }
            ),
            "{error:?}"
        );
    }
}
