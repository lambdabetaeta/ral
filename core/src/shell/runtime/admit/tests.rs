use super::*;
use crate::shell::runtime::{Env, block_over};
use crate::source::{FileId, SourceOrigin};
use crate::test_helper::deep::{DEPTH, on_a_small_stack};
use crate::ty::{Label, Ty, closed_record, closed_variant};
use crate::typecheck::{RowId, TyId, Unifier};

fn site(u: &Unifier, ty: TyId) -> Site {
    u.snapshot_site(ty)
}

fn ground(ty: &Ty) -> Site {
    let mut u = Unifier::new();
    let id = u.embed_ty(ty);
    site(&u, id)
}

fn kinded(kind: Kind) -> Site {
    let mut u = Unifier::new();
    let var = u.fresh_kinded(kind);
    site(&u, var)
}

fn row(u: &mut Unifier, fields: &[(Label, TyId)], tail: RowId) -> RowId {
    let fields = fields.iter().rev();
    fields.fold(tail, |rest, (label, ty)| {
        u.extend_row(label.clone(), *ty, rest)
    })
}

fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::map(entries.map(|(k, v)| (k.to_owned(), v)))
}

fn list<const N: usize>(items: [Value; N]) -> Value {
    Value::list(items.into())
}

fn float(f: f64) -> Value {
    Value::float(crate::data::Finite::new(f).unwrap())
}

fn block() -> Value {
    block_over(&Env::EMPTY)
}

/// `value` under `n` tags `label`.
fn tags(label: &str, n: usize, value: Value) -> Value {
    (0..n).fold(value, |payload, _| Value::variant(label, Some(payload)))
}

fn admits(site: &Site, value: &Value) -> bool {
    site.admit(value).is_ok()
}

fn refused(site: &Site, value: &Value) -> Mismatch {
    site.admit(value).expect_err("the value is refused")
}

fn shape(found: ActualValue, expected: impl Into<Expected>) -> DecodeCause {
    let expected = expected.into();
    DecodeCause::Shape { expected, found }
}

/// A site, a value it admits, one it refuses, and where and why.
#[test]
fn a_site_refuses_where_a_value_departs_from_its_type() {
    let expects = Expected::Shape;
    let a_int = || closed_record(&[("a", Ty::int())]);
    let option = || {
        ground(&closed_variant(&[
            ("none", Ty::unit()),
            ("some", Ty::int()),
        ]))
    };
    let tag = Value::variant;
    let handle = || Value::withheld("job");
    let list_of = |kind| {
        let mut u = Unifier::new();
        let var = u.fresh_kinded(kind);
        let list = u.list(var);
        site(&u, list)
    };
    for (site, admitted, value, pointer, cause) in [
        (
            ground(&closed_record(&[(
                "o/",
                Ty::map(closed_record(&[("~l", Ty::int())])),
            )])),
            map([("o/", map([("e/~", map([("~l", Value::int(1))]))]))]),
            map([("o/", map([("e/~", map([("~l", Value::UNIT)]))]))]),
            "/o~1/e~1~0/~0l",
            shape(ActualValue::Unit, expects(ValueShape::Int)),
        ),
        (
            ground(&a_int()),
            map([("a", Value::int(1))]),
            map([]),
            "",
            DecodeCause::MissingField("a".into()),
        ),
        (
            ground(&a_int()),
            map([("a", Value::int(1))]),
            map([("a", Value::int(1)), ("b", Value::int(1))]),
            "",
            DecodeCause::UnknownField {
                field: "b".into(),
                offered: vec!["a".into()],
            },
        ),
        (
            ground(&Ty::float()),
            float(3.0),
            Value::int(3),
            "",
            shape(ActualValue::Int(3), expects(ValueShape::Float)),
        ),
        (
            option(),
            tag("some", Some(Value::int(1))),
            tag("other", None),
            "",
            shape(
                ActualValue::Variant("other".into()),
                Expected::Tags(vec!["none".into(), "some".into()]),
            ),
        ),
        (
            option(),
            tag("none", None),
            map([]),
            "",
            shape(ActualValue::Map, expects(ValueShape::Variant)),
        ),
        (
            list_of(Kind::Number),
            list([Value::int(1), float(2.5)]),
            list([Value::string("x")]),
            "/0",
            shape(Value::string("x").found(), Kind::Number),
        ),
        (
            list_of(Kind::Any),
            list([Value::int(1), Value::string("a"), handle()]),
            Value::UNIT,
            "",
            shape(ActualValue::Unit, expects(ValueShape::List)),
        ),
        (
            kinded(Kind::Data),
            map([("k", list([Value::UNIT, map([("x", tag("t", None))])]))]),
            map([
                (
                    "a",
                    list([
                        Value::UNIT,
                        map([("ok", list([Value::UNIT]))]),
                        tag("t", Some(block())),
                    ]),
                ),
                ("b", block()),
            ]),
            "/a/2/payload",
            shape(ActualValue::Block, Kind::Data),
        ),
        (
            ground(&Ty::list(Ty::handle(crate::ty::Grade::Value, Ty::int()))),
            list([handle()]),
            list([block()]),
            "/0",
            shape(ActualValue::Block, expects(ValueShape::Handle)),
        ),
    ] {
        assert!(admits(&site, &admitted), "{admitted}");
        let failure = refused(&site, &value).failure;
        assert_eq!(
            (&*failure.pointer, failure.cause),
            (pointer, cause),
            "{value}"
        );
    }
}

/// An open row admits any other field or tag, unless it stands for data.
#[test]
fn an_open_row_admits_what_its_tail_could_hold() {
    let at = Span::new(FileId::DUMMY, 11, 17);
    for deep in [false, true] {
        let mut u = Unifier::new();
        u.at = Some(at);
        let tail = u.fresh_deep_row(deep);
        let (int, unit) = (u.int(), u.unit());
        let fields = row(&mut u, &[(Label::Field("a".into()), int)], tail);
        let cases = row(&mut u, &[(Label::Case("known".into()), unit)], tail);
        let (record, variant) = (u.record(fields), u.variant(cases));
        for (ty, wrap, pointer) in [
            (
                record,
                (|v| map([("a", Value::int(1)), ("x", v)])) as fn(Value) -> Value,
                "/x",
            ),
            (variant, |v| Value::variant("other", Some(v)), "/payload"),
        ] {
            let root = u.fresh_ty();
            u.unify_ty(root, ty).unwrap();
            let site = site(&u, root);
            assert!(admits(&site, &wrap(Value::UNIT)));
            let block = wrap(tags("t", 1, block()));
            if deep {
                let mismatch = refused(&site, &block);
                assert_eq!(mismatch.failure.pointer, format!("{pointer}/payload"));
                assert_eq!(
                    mismatch.failure.cause,
                    shape(ActualValue::Block, Kind::Data)
                );
                assert_eq!(mismatch.witness(), Some(at));
            } else {
                assert!(admits(&site, &block));
            }
        }
    }
}

#[test]
fn a_recursive_type_admits_a_nested_document_and_refuses_a_scalar_leaf() {
    let mut u = Unifier::new();
    let v = u.fresh_ty();
    let map_v = u.map(v);
    u.unify_ty(v, map_v).expect("a cycle through a map is data");
    let site = site(&u, v);
    assert!(admits(&site, &map([("a", map([("b", map([]))]))])));
    let mismatch = refused(&site, &map([("a", map([("b", Value::int(1))]))]));
    assert_eq!(mismatch.failure.pointer, "/a/b");
}

/// The use nearest the mismatch is cited, else one that fixed a type around it.
#[test]
fn the_witness_is_the_use_that_fixed_the_structure() {
    let mut u = Unifier::new();
    let mut shell = crate::test_helper::core_shell();
    let file = shell.install_script_context(&SourceOrigin::named("uses"), "0123456789");
    let [outer, inner] = [3, 9].map(|at| Some(Span::new(file, at, at + 1)));
    u.at = inner;
    let (cited, int) = (u.fresh_kinded(Kind::Number), u.int());
    u.at = outer;
    let uncited = u.list(int);
    let empty = u.empty_row();
    let cases = [("cited", cited), ("uncited", uncited)];
    let cases = cases.map(|(name, ty)| (Label::Case(name.into()), ty));
    let cases = row(&mut u, &cases, empty);
    let (variant, root) = (u.variant(cases), u.fresh_ty());
    u.unify_ty(root, variant).unwrap();
    let site = site(&u, root);
    for (tag, witness) in [("cited", inner), ("uncited", outer)] {
        let within = |payload| refused(&site, &Value::variant(tag, Some(payload)));
        assert_eq!(
            within(Value::variant("t", None)).witness(),
            witness,
            "{tag}"
        );
        let mismatch = within(Value::string("x"));
        assert_eq!(mismatch.witness(), witness, "{tag}");
        let Break::Error(error) = mismatch.refusal("from-json", &shell) else {
            panic!("a refusal is an error")
        };
        assert_eq!(error.witness().map(|at| at.span), witness, "{tag}");
    }
}

#[test]
fn text_where_a_number_is_wanted_is_told_how_to_read_one() {
    let text = refused(&kinded(Kind::Number), &Value::string("b"));
    assert!(text.hint().is_some_and(|hint| hint.contains("`sort-text`")));
}

/// Tags are peeled and data walked in loops, each keeping its pointer.
#[test]
fn admission_of_deep_values_takes_constant_stack() {
    on_a_small_stack(|| {
        let payloads = |n| "/payload".repeat(n);
        let data = kinded(Kind::Data);
        let lists = |foot| (0..DEPTH).fold(foot, |inner, _| list([inner]));
        assert!(admits(&data, &lists(Value::UNIT)));
        assert!(admits(&data, &tags("t", DEPTH, Value::UNIT)));
        let held = refused(&data, &lists(block()));
        assert!(held.failure.pointer == "/0".repeat(DEPTH), "a list's foot");
        let held = refused(&data, &tags("t", DEPTH, block()));
        assert!(held.failure.pointer == payloads(DEPTH), "a spine's foot");

        let mut u = Unifier::new();
        let recursive = u.fresh_ty();
        let number = u.fresh_kinded(Kind::Number);
        let empty = u.empty_row();
        let cases = [("more", recursive), ("stop", number)];
        let cases = cases.map(|(name, ty)| (Label::Case(name.into()), ty));
        let cases = row(&mut u, &cases, empty);
        let variant = u.variant(cases);
        u.unify_ty(recursive, variant).unwrap();
        let pair = u.list(recursive);
        let site = site(&u, pair);
        let deep = |foot| tags("more", DEPTH, foot);
        let stop = |value| deep(Value::variant("stop", Some(value)));
        assert!(admits(
            &site,
            &list([stop(Value::int(1)), stop(Value::int(2))])
        ));
        let shared = refused(
            &site,
            &list([stop(Value::int(1)), stop(Value::string("x"))]),
        );
        assert!(
            shared.failure.pointer == format!("/1{}", payloads(DEPTH + 1)),
            "the text"
        );
        for (foot, steps, found) in [
            (
                Value::variant("other", None),
                DEPTH,
                ActualValue::Variant("other".into()),
            ),
            (Value::variant("more", None), DEPTH + 1, ActualValue::Unit),
        ] {
            let failure = refused(&site, &list([deep(foot)])).failure;
            assert!(
                failure.pointer == format!("/0{}", payloads(steps)),
                "{found:?}"
            );
            assert!(matches!(
                failure.cause,
                DecodeCause::Shape { found: at, .. } if at == found
            ));
        }
    });
}
