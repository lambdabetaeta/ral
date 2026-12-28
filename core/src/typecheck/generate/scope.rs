//! Scope forms and options.

use super::{Demand, Expected, Generator, PendingEquation, written};
use crate::ir::{Comp, CompKind, Fields, FieldsNode, Prim, Val, is_synthetic};
use crate::source::{Span, Spanned, WithSpan};
use crate::syntax::Pattern;
use crate::ty::{Binders, Ty};
use crate::typecheck::builtins::audit_record;
use crate::typecheck::error::{ArmTarget, Reason, TypeErrorKind, Unwritten};
use crate::typecheck::table::{GRANT, Key, KeyRule, Table, WITHIN};
use crate::typecheck::unify::{CompId, GradeId, TyId};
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
                    this.seq(first, rest, |this| ((), this.file_options(rest, table)))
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
                    this.statement(comp, &Reason::DiscardedValueShape).1.item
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
                self.check_options(&FieldsNode::new(Fields::default()), table, instance);
                Val::Unit
            }
            _ => unreachable!("only a record or `()` writes a table"),
        }
    }

    /// `opts`, key by key. Given `instance`, the record type a context fixed
    /// for a total table, each key is held to its field, so the keys make
    /// exactly the equations a whole meet with it would; otherwise each key
    /// draws its own type.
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
            .filter(|key| table.total && opts.shape().get(key.label).is_none())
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
            KeyRule::CatchAll => self.arm(value, ArmTarget::EveryCommand, at),
            KeyRule::Handlers if let Val::Map(entries) = value => {
                let nodes = super::in_span_order(entries.shape())
                    .into_iter()
                    .map(|(label, value)| {
                        let node = self.arm(
                            &value.item,
                            ArmTarget::Command(Arc::clone(label)),
                            value.span,
                        );
                        (label.clone(), Spanned::with_span(value.span, node))
                    })
                    .collect();
                Val::Map(FieldsNode::new(nodes))
            }
            KeyRule::Table(sub)
                if !sub.total
                    && let Val::Record(fields) = value =>
            {
                Val::Record(self.check_options(fields, sub, None))
            }
            KeyRule::Table(sub) if !sub.total => {
                self.diagnose(TypeErrorKind::TableNotWritten {
                    key: key.label,
                    first: sub.offered().first().copied(),
                    found: Unwritten::of(value),
                });
                self.val(value, at).1
            }
            KeyRule::At(_)
            | KeyRule::Tag(_)
            | KeyRule::Tags(_)
            | KeyRule::Env
            | KeyRule::Handlers
            | KeyRule::Table(_)
            | KeyRule::Each(..) => {
                let declared = self.key_ty(instance, key);
                let mut owed = Vec::new();
                let node = self.check_val(value, at, declared, &key.why(table), &mut owed);
                self.equate_as(&owed);
                node
            }
        }
    }

    /// `key`'s type in `instance`, or its declared type without one.
    fn key_ty(&mut self, instance: Option<TyId>, key: &Key) -> TyId {
        match instance {
            Some(instance) => self.field_of(instance, key.label),
            None => self.declared(|b| key.ty(b)),
        }
    }

    /// Project `label` while preserving the instance's span.
    fn field_of(&self, instance: TyId, label: &str) -> TyId {
        let (field, _) = (self.u.record_field_at(instance, instance, label))
            .expect("a total table's instance has a field for each key it types");
        field
    }

    /// `value` against `declared`, which a table fixed, under `why`: a table
    /// written there key by key, a list entry by entry, and any other value
    /// synthesised, owing `declared` the equation pushed to `owed`.
    fn check_val(
        &mut self,
        value: &Val,
        at: Option<Span>,
        declared: TyId,
        why: &Reason,
        owed: &mut Vec<PendingEquation>,
    ) -> Val {
        let elem = self.u.inspect_list(declared);
        match (value, why) {
            // An element of a list of tables is a table.
            (
                Val::Record(_) | Val::Unit,
                &(Reason::Declared(table) | Reason::Each { table, .. }),
            ) if elem.is_none() => self.written_options(value, table, Some(declared)),
            (Val::List(entries), _) if let Some(elem) = elem => {
                Val::list(entries.iter().map(|entry| {
                    let node = self.with_span(entry.span, |this| {
                        this.check_val(&entry.item, entry.span, elem, why, owed)
                    });
                    Spanned::with_span(entry.span, node)
                }))
            }
            _ => {
                let (found, node) = self.val(value, at);
                owed.push((self.u.at, declared, found, why.clone()));
                node
            }
        }
    }

    pub(in crate::typecheck) fn within(
        &mut self,
        opts: &FieldsNode,
        body: &Spanned<Val>,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let opts = self.check_options(opts, &WITHIN, None);
        let (cty, _, body) = self.scope(|this| {
            if let Some(handlers) = opts.shape().get("handlers")
                && let Val::Map(entries) = &handlers.item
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
        body: &Spanned<Val>,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let caps = self.check_options(caps, &GRANT, None);
        let (cty, _, body) = self.scope_body(body, expected);
        (cty, CompKind::Grant { caps, body })
    }

    pub(in crate::typecheck) fn audit(&mut self, body: &Spanned<Val>) -> (CompId, CompKind) {
        let (_, (_, alpha), body) = self.scope_body(body, None);
        let record = audit_record(&mut self.u, alpha);
        (self.produces(record), CompKind::Audit { body })
    }

    pub(in crate::typecheck) fn spawn(
        &mut self,
        title: Option<&Spanned<Val>>,
        body: &Spanned<Val>,
    ) -> (CompId, CompKind) {
        let title = title.map(|title| {
            self.with_span(title.span, |this| {
                let (ty, node) = this.val(&title.item, title.span);
                let string = this.u.string();
                this.equate(string, ty, &Reason::SpawnTitle);
                Spanned::with_span(title.span, node)
            })
        });
        let (_, (grade, ty), body) = self.scope_body(body, None);
        let handle = self.u.handle(grade, ty);
        (self.produces(handle), CompKind::Spawn { title, body })
    }

    pub(in crate::typecheck) fn gather(
        &mut self,
        body: &Spanned<Val>,
        expected: Expected<'_>,
    ) -> (CompId, CompKind) {
        let (cty, _, body) = self.scope_body(body, expected);
        (cty, CompKind::Gather { body })
    }

    /// A scope form's body block, whose tail meets `expected`, and the
    /// producer it must be ready to run as.
    pub(super) fn scope_body(
        &mut self,
        body: &Spanned<Val>,
        expected: Expected<'_>,
    ) -> (CompId, (GradeId, TyId), Spanned<Val>) {
        self.body_block(
            body,
            expected,
            &[],
            &Reason::ScopeBody,
            &Reason::ReturnShape,
        )
    }

    /// A block given `params`, whose tail meets `expected`, and the producer
    /// it must be ready to run as: `why` explains its shape, `ready` that it
    /// must run once given them.
    pub(super) fn body_block(
        &mut self,
        body: &Spanned<Val>,
        expected: Expected<'_>,
        params: &[TyId],
        why: &Reason,
        ready: &Reason,
    ) -> (CompId, (GradeId, TyId), Spanned<Val>) {
        let grade = self.u.fresh_grade();
        let ty = self.u.fresh_ty();
        let producer = self.u.ret(grade, ty);
        if let Some(Demand { target, why, .. }) = expected {
            self.equate_comp(target, producer, why);
        }
        let demand = Demand::new(producer, expected.map_or(ready, |outer| outer.why));
        let node = self.check_arm(&body.as_ref(), params, demand, why, Some(ready));
        (producer, (grade, ty), Spanned::with_span(body.span, node))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::FileId;
    use crate::test_helper::{core_schemes, plugins_source, rc_source};
    use crate::ty::Ty;
    use crate::typecheck::Unit;
    use crate::typecheck::table::{PLUGINS, RC};
    use crate::typecheck::tests::{accepts, check, refuses};

    const fn flag(form: &'static str, total: bool) -> Table {
        Table {
            form,
            keys: &[Key {
                label: "flag",
                holds: KeyRule::At(|_| Ty::bool()),
                blank: None,
            }],
            total,
        }
    }
    static OPTIONAL: Table = flag("custom", false);
    static TOTAL: Table = flag("custom", true);

    fn rc_file() -> Unit {
        Unit::Host(&RC)
    }

    #[test]
    fn a_partial_table_accepts_written_records_and_unit() {
        accepts(
            Unit::Host(&OPTIONAL),
            &[
                "[flag: true]",
                "let value = $[7]; echo preparing; let value = true; return [flag: $value]",
                "return [flag: !{ return true }]",
                "()",
                "return",
            ],
        );
    }

    /// A partial table's file writes its clauses at its tail; any other tail
    /// is refused there, by what it is, and a hoisted one by its own text.
    #[test]
    fn a_partial_table_refuses_an_unwritten_tail_by_its_shape() {
        const LET: &str = "end the file in `return [flag: …]`, or `return ()`";
        const COMPUTED: &str = "compute only the values: `return [flag: $value, …]`";
        refuses(
            Unit::Host(&OPTIONAL),
            &[
                (
                    "let cfg = [flag: true]; return $cfg",
                    "T0077",
                    "`$cfg` cannot stand",
                    "$cfg",
                ),
                (
                    "echo hi; let cfg = $[1]; return $cfg",
                    "T0077",
                    "`$cfg` cannot stand",
                    "$cfg",
                ),
                (
                    "echo hi; !{ return [flag: true] }",
                    "T0077",
                    COMPUTED,
                    "!{ return [flag: true] }",
                ),
                (
                    "return !{ return [flag: true] }",
                    "T0077",
                    COMPUTED,
                    "!{ return [flag: true] }",
                ),
                (
                    "let c = [flag: true]; [...$c, flag: false]",
                    "T0077",
                    "write each key",
                    "[...$c, flag: false]",
                ),
                (
                    "let c = [flag: true]; return [...$c, flag: false]",
                    "T0077",
                    "write each key",
                    "[...$c, flag: false]",
                ),
                ("return [:]", "T0077", "not a map", "[:]"),
                (
                    "let k = 'flag'; return [$k: true]",
                    "T0077",
                    "not a map",
                    "[$k: true]",
                ),
                ("return []", "T0077", "`[]` is the empty list", "[]"),
                (
                    "return { [flag: true] }",
                    "T0077",
                    "not a block",
                    "{ [flag: true] }",
                ),
                ("let value = $[1]", "T0077", LET, "let value = $[1]"),
                ("return 7", "T0077", LET, "7"),
                ("", "T0077", "`custom`'s options", ""),
                ("# nothing yet\n", "T0077", "`return ()` to restrict", ""),
            ],
        );
        // A refused tail is still checked.
        let errors = check(Unit::Host(&OPTIONAL), core_schemes(), "!1").unwrap_err();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(matches!(errors[1].reason, Some(Reason::ForceOperand)));
    }

    #[test]
    fn unwritten_classification_is_syntactic_and_never_prints_synthetic_names() {
        let at = Span::new(FileId::DUMMY, 0, 1);
        let block = Val::thunk(Arc::new(Spanned::new(at, CompKind::Return(Val::Unit))));
        for (value, found) in [
            (
                Val::Variable(crate::ir::synthetic("tail", 0)),
                Unwritten::Computed,
            ),
            (block, Unwritten::Block { params: 0 }),
            (Val::Unit, Unwritten::Unit),
        ] {
            assert_eq!(Unwritten::of(&value), found);
            assert_eq!(unwritten(&Spanned::new(at, CompKind::Return(value))), found);
        }
        let grant = Unit::Host(&GRANT);
        let src = "let c = [run: []]; return [allow: [...$c, run: []]]";
        let at = "[...$c, run: []]";
        refuses(grant, &[(src, "T0079", "`allow` is a table", at)]);
        let error = &check(grant, core_schemes(), src).unwrap_err()[0];
        assert_eq!(error.kind.render_label(), "a computed value hides its keys");
        let hoisted = crate::ir::synthetic("var", 0);
        let stem = hoisted.trim_end_matches('0');
        assert!(!error.to_string().contains(stem), "{error}");
    }

    /// A total table's file ends in any value of its type, checked in every
    /// arm of a join against the table.
    #[test]
    fn a_total_table_checks_its_tail_through_joins() {
        accepts(
            Unit::Host(&TOTAL),
            &[
                "echo preparing; return [flag: !{ return true }]",
                "if true { let v = true; return [flag: $v] } else { return [flag: false] }",
                "let s = `on; case $s [`on: { |_| [flag: true] }, `off: { |_| [flag: false] }]",
                "let cfg = [flag: true]; return $cfg",
            ],
        );
        const MISSING: &str = "`custom` is missing required keys: flag";
        refuses(
            Unit::Host(&TOTAL),
            &[
                ("", "T0081", MISSING, ""),
                ("return ()", "T0081", MISSING, "()"),
                (
                    "if true { let v = $[1]; return [flag: $v] } else { return [flag: false] }",
                    "T0010",
                    "",
                    "$v",
                ),
                (
                    "case `on () [`on: { |_| let v = $[1]; [flag: $v] }]",
                    "T0010",
                    "",
                    "$v",
                ),
            ],
        );
        // `()` cannot stand for a total table.
        let error = &check(Unit::Host(&TOTAL), core_schemes(), "let v = $[1]").unwrap_err()[0];
        assert_eq!(
            error.hint().as_deref(),
            Some("end the file in `return [flag: …]`")
        );
    }

    /// The rc's record literal with `fields` over its blanks, and the same
    /// without `bell`.
    fn rc_record(fields: &[(&str, &str)]) -> String {
        let rc = rc_source(fields);
        rc.strip_prefix("return ")
            .expect("rc_source returns its record")
            .to_owned()
    }

    fn without_bell() -> String {
        let full = rc_record(&[]);
        let kept = full
            .lines()
            .filter(|line| !line.trim_start().starts_with("bell:"));
        kept.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_computed_rc_is_checked_against_the_rcs_type() {
        let full = rc_record(&[]);
        let limits = |fields: &str| {
            let rc = rc_source(&[("limits", "$l")]);
            format!("let l = [{fields}open-files: `inherit, stack-bytes: `inherit]\n{rc}")
        };
        accepts(
            rc_file(),
            &[
                &format!("let cfg = {full}\nreturn $cfg"),
                &format!("let base = {full}\nreturn [...$base, bell: true]"),
                &limits("core-bytes: `inherit, "),
            ],
        );
        refuses(rc_file(), &[(&limits(""), "T0021", "core-bytes", "$l")]);

        // Written, bound or produced, the missing key is one error, with its blank.
        let short = without_bell();
        let bound = format!("let full = {full}\nlet cfg = {short}\nlet run = {{ return $cfg }}\n");
        for (tail, code) in [
            (format!("return {short}"), "T0081"),
            (
                format!("if true {{ return $full }} else {{ return {short} }}"),
                "T0081",
            ),
            (
                format!("case `on () [`on: {{ |_| return {short} }}]"),
                "T0081",
            ),
            (
                format!("try {{ return $full }} {{ |_| return {short} }}"),
                "T0081",
            ),
            ("return $cfg".to_owned(), "T0021"),
            ("!$run".to_owned(), "T0021"),
            ("if true { return $full } else $run".to_owned(), "T0021"),
        ] {
            let errors = check(rc_file(), core_schemes(), &format!("{bound}{tail}")).unwrap_err();
            let [error] = &errors[..] else {
                panic!("{tail}: {errors:?}")
            };
            assert_eq!(error.kind.code(), code, "{tail}: {error:?}");
            let hint = error.hint().expect("the missing key's blank");
            assert!(hint.contains("bell: false"), "{tail}: {hint}");
        }
    }

    #[test]
    fn a_literal_rc_is_accepted_exactly_when_the_same_rc_bound_is() {
        let startup =
            |result: &str| rc_record(&[("startup", &format!("`set {{ return {result} }}"))]);
        for (second, accepted) in [("$[2]", true), ("'x'", false)] {
            let (a, b) = (startup("$[1]"), startup(second));
            for source in [
                format!("if true {{ return {a} }} else {{ return {b} }}"),
                format!("let b = {b}\nif true {{ return {a} }} else {{ return $b }}"),
                format!("let a = {a}\nif true {{ return $a }} else {{ return {b} }}"),
                format!("let a = {a}\nlet b = {b}\nif true {{ return $a }} else {{ return $b }}"),
            ] {
                let checked = check(rc_file(), core_schemes(), &source);
                assert_eq!(checked.is_ok(), accepted, "{source}: {checked:?}");
            }
        }
    }

    /// A written list is checked element by element; one with a spread is
    /// computed, so its key meets it whole.
    #[test]
    fn a_plugin_list_is_blamed_at_the_element_it_writes() {
        let good = "[name: 'a', adds: []]";
        let short = "[name: 'b']";
        let rc = |list: &str| plugins_source(list);
        let spread = format!("let bads = [{short}]\n{}", rc("[...$bads]"));
        let blank = "adds: []";
        refuses(
            Unit::Host(&PLUGINS),
            &[
                (&rc(&format!("[{good}, {short}]")), "T0081", blank, short),
                (&spread, "T0021", blank, "[...$bads]"),
            ],
        );
        accepts(
            Unit::Host(&PLUGINS),
            &[&format!(
                "let good = [{good}]\n{}",
                rc(&format!("[...$good, {good}]"))
            )],
        );
    }
}
