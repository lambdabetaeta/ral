use super::*;
use crate::source::FileId;
use crate::ty::{Label, Ty, UnitId, closed_record, closed_variant};
use crate::typecheck::{RowId, TyId, Unifier, WeakSource};

fn site(u: &Unifier, ty: TyId) -> Site {
    u.snapshot_site(ty, UnitId::fresh())
}

fn ground(ty: &Ty) -> Site {
    let mut u = Unifier::new();
    let id = u.embed_ty(ty);
    site(&u, id)
}

fn weak_comparable(u: &mut Unifier) -> TyId {
    let v = u.fresh_kinded(Kind::Comparable);
    u.mark_weak(v, &WeakSource::Residual);
    v
}

fn record_with(u: &mut Unifier, fields: &[(&str, TyId)], tail: RowId) -> TyId {
    let row = fields.iter().rev().fold(tail, |rest, &(name, ty)| {
        u.extend_row(Label::Field(name.into()), ty, rest)
    });
    u.record(row)
}

fn variant_with(u: &mut Unifier, cases: &[(&str, TyId)], tail: RowId) -> TyId {
    let row = cases.iter().rev().fold(tail, |rest, &(name, ty)| {
        u.extend_row(Label::Case(name.into()), ty, rest)
    });
    u.variant(row)
}

fn map(entries: &[(&str, Value)]) -> Value {
    Value::map(entries.iter().map(|(k, v)| ((*k).to_owned(), v.clone())))
}

fn refusal(site: &Site, value: &Value) -> String {
    site.admit(value, &Fixings::default())
        .expect_err("the value must be refused")
        .to_string()
}

#[test]
fn a_withheld_handle_keeps_its_type_but_is_not_data() {
    let handle = Value::withheld("child job");
    assert!(
        ground(&Ty::handle(crate::ty::Grade::Value, Ty::int()))
            .admit(&handle, &Fixings::default())
            .is_ok()
    );
    let mut u = Unifier::new();
    let data = u.fresh_kinded(Kind::Data);
    let value = Value::list(vec![Value::variant("job", Some(handle))]);
    let mismatch = site(&u, data)
        .admit(&value, &Fixings::default())
        .expect_err("a withheld handle is still not data");
    assert_eq!(mismatch.failure.pointer, "/0/payload");
    assert_eq!(
        mismatch.failure.cause,
        AdmissionCause::Decode(DecodeCause::Shape {
            found: Value::withheld("child job").found(),
            expected: Expected::from(Kind::Data),
        })
    );

    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut u = Unifier::new();
            let data = u.fresh_kinded(Kind::Data);
            let s = site(&u, data);
            let depth = 10_000;
            let tagged = |terminal| {
                (0..depth).fold(terminal, |payload, _| Value::variant("job", Some(payload)))
            };
            let value = Value::list(vec![
                tagged(Value::UNIT),
                tagged(Value::withheld("first job")),
                Value::withheld("later job"),
            ]);
            let mismatch = s.admit(&value, &Fixings::default()).unwrap_err();
            assert_eq!(
                mismatch.failure.pointer,
                format!("/1{}", "/payload".repeat(depth))
            );
            assert_eq!(
                mismatch.failure.cause,
                AdmissionCause::Decode(DecodeCause::Shape {
                    found: Value::withheld("first job").found(),
                    expected: Expected::from(Kind::Data),
                })
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_key_with_a_slash_or_a_tilde_is_escaped_in_its_pointer() {
    let ty = Ty::map(Ty::int());
    let value = map(&[("a/b~c", Value::string("x"))]);
    assert!(refusal(&ground(&ty), &value).contains("`/a~1b~0c`"));
}

#[test]
fn a_nested_map_and_record_keep_their_keys_in_a_refusal() {
    let record = closed_record(&[("~leaf", Ty::int())]);
    let ty = closed_record(&[("outer/", Ty::map(record))]);
    let value = |leaf| {
        let record = map(&[("~leaf", leaf)]);
        map(&[("outer/", map(&[("entry/~", record)]))])
    };
    let site = ground(&ty);
    let fixings = Fixings::default();
    site.admit(&value(Value::int(1)), &fixings).unwrap();
    let mismatch = site.admit(&value(Value::bool(true)), &fixings).unwrap_err();
    assert_eq!(mismatch.failure.pointer, "/outer~1/entry~1~0/~0leaf");
    assert_eq!(
        mismatch.failure.cause,
        AdmissionCause::Decode(DecodeCause::Shape {
            found: Found::Bool(true),
            expected: Expected::Shape(ValueShape::Int),
        })
    );
}

#[test]
fn an_open_row_admits_extra_fields_and_a_closed_one_names_them() {
    let mut u = Unifier::new();
    let tail = u.fresh_row();
    let int = u.int();
    let value = map(&[("a", Value::int(1)), ("extra", Value::bool(true))]);
    let open = record_with(&mut u, &[("a", int)], tail);
    assert!(site(&u, open).admit(&value, &Fixings::default()).is_ok());
    let closed = closed_record(&[("a", Ty::int())]);
    assert!(refusal(&ground(&closed), &value).contains("has a field \"extra\""));

    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let depth = 10_000;
            let at = Span::new(FileId::DUMMY, 11, 17);
            for deep in [false, true] {
                let mut u = Unifier::new();
                u.at = Some(at);
                let tail = u.fresh_deep_row(deep);
                let int = u.int();
                let unit = u.unit();
                let row = record_with(&mut u, &[("a", int)], tail);
                let tags = variant_with(&mut u, &[("known", unit)], tail);
                for terminal in [Value::UNIT, Value::withheld("hidden job")] {
                    let is_unit = matches!(terminal.view(), View::Unit);
                    let payload = (0..depth).fold(terminal, |payload, _| {
                        Value::variant("unknown", Some(payload))
                    });
                    for (ty, value, prefix) in [
                        (
                            row,
                            map(&[("a", Value::int(1)), ("extra/~", payload.clone())]),
                            "/extra~1~0",
                        ),
                        (tags, Value::variant("other", Some(payload)), "/payload"),
                    ] {
                        let root = u.fresh_ty();
                        u.unify_ty(root, ty).unwrap();
                        let result = site(&u, root).admit(&value, &Fixings::default());
                        if deep && !is_unit {
                            let mismatch = result.unwrap_err();
                            assert_eq!(
                                mismatch.failure.pointer,
                                format!("{prefix}{}", "/payload".repeat(depth))
                            );
                            assert_eq!(mismatch.witness(), Some(at));
                            assert_eq!(
                                mismatch.failure.cause,
                                AdmissionCause::Decode(DecodeCause::Shape {
                                    found: Value::withheld("hidden job").found(),
                                    expected: Expected::from(Kind::Data),
                                })
                            );
                        } else {
                            result.unwrap();
                        }
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_kinded_variable_admits_only_its_heads() {
    let mut u = Unifier::new();
    let v = u.fresh_kinded(Kind::Number);
    let list = u.list(v);
    let s = site(&u, list);
    assert!(
        s.admit(
            &Value::list(vec![
                Value::int(1),
                Value::float(crate::data::Finite::new(2.5).expect("finite"))
            ]),
            &Fixings::default()
        )
        .is_ok()
    );
    let mismatch = s
        .admit(&Value::list(vec![Value::string("x")]), &Fixings::default())
        .unwrap_err();
    assert_eq!(mismatch.failure.pointer, "/0");
    assert_eq!(
        mismatch.failure.cause,
        AdmissionCause::Decode(DecodeCause::Shape {
            found: Value::string("x").found(),
            expected: Expected::from(Kind::Number),
        })
    );
}

#[test]
fn a_free_variable_admits_anything_a_parametric_use_could_hold() {
    let mut u = Unifier::new();
    let v = u.fresh_ty();
    let list = u.list(v);
    let s = site(&u, list);
    assert!(
        s.admit(
            &Value::list(vec![Value::int(1), Value::string("a")]),
            &Fixings::default()
        )
        .is_ok()
    );
}

#[test]
fn a_comparable_variable_is_fixed_to_numbers_or_to_text() {
    let mut u = Unifier::new();
    let v = weak_comparable(&mut u);
    let empty = u.empty_row();
    let ty = record_with(&mut u, &[("a", v), ("c", v)], empty);
    let s = site(&u, ty);
    assert!(
        s.admit(
            &map(&[
                ("a", Value::int(1)),
                (
                    "c",
                    Value::float(crate::data::Finite::new(2.5).expect("finite"))
                )
            ]),
            &Fixings::default()
        )
        .is_ok()
    );
    let mixed = map(&[("a", Value::int(1)), ("c", Value::string("x"))]);
    let mismatch = s.admit(&mixed, &Fixings::default()).unwrap_err();
    assert_eq!(mismatch.failure.pointer, "/c");
    assert_eq!(
        mismatch.failure.cause,
        AdmissionCause::Shares {
            other: "/a".into(),
            other_side: Side::Number,
            side: Side::Text,
        }
    );
}

#[test]
fn fixings_are_shared_by_every_site_of_a_unit() {
    let mut u = Unifier::new();
    let v = weak_comparable(&mut u);
    let (unit, fixings) = (UnitId::fresh(), Fixings::default());
    let first = u.snapshot_site(v, unit);
    let second = u.snapshot_site(v, unit);
    assert!(first.admit(&Value::int(1), &fixings).is_ok());
    let refused = second
        .admit(&Value::string("x"), &fixings)
        .expect_err("the unit's variable is fixed to numbers");
    assert!(refused.to_string().contains("compares them"));
}

#[test]
fn a_unit_fixes_independently_in_two_stores() {
    let mut u = Unifier::new();
    let v = weak_comparable(&mut u);
    let s = site(&u, v);
    let (one, other) = (Fixings::default(), Fixings::default());
    assert!(s.admit(&Value::int(1), &one).is_ok());
    assert!(s.admit(&Value::string("x"), &other).is_ok());
}

#[test]
fn a_recursive_type_admits_a_nested_document_and_refuses_a_scalar_leaf() {
    let mut u = Unifier::new();
    let v = u.fresh_ty();
    let map_v = u.map(v);
    u.unify_ty(v, map_v).expect("a cycle through a map is data");
    let s = site(&u, v);
    let nested = map(&[("a", map(&[("b", map(&[]))]))]);
    assert!(s.admit(&nested, &Fixings::default()).is_ok());
    let leaf = map(&[("a", map(&[("b", Value::int(1))]))]);
    let mismatch = s.admit(&leaf, &Fixings::default()).unwrap_err();
    assert_eq!(mismatch.failure.pointer, "/a/b");
    assert_eq!(
        mismatch.failure.cause,
        AdmissionCause::Decode(DecodeCause::Shape {
            found: Found::Int(1),
            expected: Expected::Shape(ValueShape::Map),
        })
    );
}

#[test]
fn a_json_number_keeps_its_kind_at_a_ground_site() {
    let float = refusal(&ground(&Ty::float()), &Value::int(3));
    assert!(float.contains("the integer 3") && float.contains("a float"));
    let int = ground(&Ty::int())
        .admit(
            &Value::float(crate::data::Finite::new(2.5).expect("finite")),
            &Fixings::default(),
        )
        .expect_err("a fraction is not an Int");
    assert!(
        int.hint()
            .is_some_and(|hint| hint.contains("`float` or `int`"))
    );
}

#[test]
fn a_variant_site_needs_a_tag_of_its_row() {
    let ty = closed_variant(&[("none", Ty::unit()), ("some", Ty::int())]);
    let s = ground(&ty);
    let some = Value::variant("some", Some(Value::int(1)));
    assert!(s.admit(&some, &Fixings::default()).is_ok());
    let none = Value::variant("none", None);
    assert!(s.admit(&none, &Fixings::default()).is_ok());
    let other = Value::variant("other", None);
    assert!(
        matches!(s.admit(&other, &Fixings::default()).unwrap_err().failure.cause, AdmissionCause::Decode(DecodeCause::Shape { expected: Expected::Tags(tags), found: Found::Variant(label) }) if tags == ["none", "some"] && label == "other")
    );
    assert_eq!(
        s.admit(&map(&[]), &Fixings::default())
            .unwrap_err()
            .failure
            .cause,
        AdmissionCause::Decode(DecodeCause::Shape {
            found: Found::Map,
            expected: Expected::Shape(ValueShape::Variant),
        })
    );
    assert!(refusal(&s, &map(&[])).contains("uses it as a tag"));

    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut u = Unifier::new();
            let at = Span::new(FileId::DUMMY, 21, 27);
            u.at = Some(at);
            let recursive = u.fresh_ty();
            let unit = u.unit();
            let empty = u.empty_row();
            let var_ty = variant_with(&mut u, &[("more", recursive), ("stop", unit)], empty);
            u.unify_ty(recursive, var_ty).unwrap();
            let s = site(&u, recursive);
            let depth = 10_000;
            for (terminal, expected_failure) in [
                (Value::variant("stop", None), None),
                (
                    Value::variant("other", None),
                    Some((
                        depth,
                        Found::Variant("other".into()),
                        Expected::Tags(vec!["more".into(), "stop".into()]),
                    )),
                ),
                (
                    Value::variant("more", None),
                    Some((depth + 1, Found::Unit, Expected::Shape(ValueShape::Variant))),
                ),
                (
                    Value::variant("stop", Some(Value::variant("other", None))),
                    Some((
                        depth + 1,
                        Found::Variant("other".into()),
                        Expected::Shape(ValueShape::Unit),
                    )),
                ),
            ] {
                let value =
                    (0..depth).fold(terminal, |payload, _| Value::variant("more", Some(payload)));
                let result = s.admit(&value, &Fixings::default());
                if let Some((steps, found, expected)) = expected_failure {
                    let mismatch = result.unwrap_err();
                    assert_eq!(mismatch.failure.pointer, "/payload".repeat(steps));
                    assert_eq!(mismatch.witness(), Some(at));
                    assert_eq!(
                        mismatch.failure.cause,
                        AdmissionCause::Decode(DecodeCause::Shape { found, expected })
                    );
                } else {
                    result.unwrap();
                }
            }

            let payload_at = Span::new(FileId::DUMMY, 31, 37);
            for kind in [Kind::Any, Kind::Data, Kind::Comparable] {
                u.at = Some(payload_at);
                let payload_ty = u.fresh_kinded(kind);
                u.at = Some(at);
                let root = u.fresh_ty();
                let empty = u.empty_row();
                let var_ty = variant_with(&mut u, &[("some", payload_ty)], empty);
                u.unify_ty(root, var_ty).unwrap();
                let payload = (0..depth).fold(Value::withheld("hidden job"), |payload, _| {
                    Value::variant("more", Some(payload))
                });
                let value = Value::variant("some", Some(payload));
                let result = site(&u, root).admit(&value, &Fixings::default());
                if kind == Kind::Any {
                    result.unwrap();
                    continue;
                }
                let mismatch = result.unwrap_err();
                let (steps, found) = if kind == Kind::Data {
                    (depth + 1, Value::withheld("hidden job").found())
                } else {
                    (1, Found::Variant("more".into()))
                };
                assert_eq!(mismatch.failure.pointer, "/payload".repeat(steps));
                assert_eq!(mismatch.witness(), Some(payload_at));
                assert_eq!(
                    mismatch.failure.cause,
                    AdmissionCause::Decode(DecodeCause::Shape {
                        found,
                        expected: Expected::from(kind),
                    })
                );
            }

            let comparable = weak_comparable(&mut u);
            let recursive = u.fresh_ty();
            let empty = u.empty_row();
            let var_ty = variant_with(&mut u, &[("more", recursive), ("value", comparable)], empty);
            u.unify_ty(recursive, var_ty).unwrap();
            let tagged = |terminal| {
                (0..depth).fold(Value::variant("value", Some(terminal)), |payload, _| {
                    Value::variant("more", Some(payload))
                })
            };
            let value = Value::list(vec![tagged(Value::int(1)), tagged(Value::string("x"))]);
            let list = u.list(recursive);
            let mismatch = site(&u, list)
                .admit(&value, &Fixings::default())
                .unwrap_err();
            let payload_path = "/payload".repeat(depth + 1);
            assert_eq!(mismatch.failure.pointer, format!("/1{payload_path}"));
            assert_eq!(
                mismatch.failure.cause,
                AdmissionCause::Shares {
                    other: format!("/0{payload_path}"),
                    other_side: Side::Number,
                    side: Side::Text,
                }
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn the_witness_is_the_use_that_fixed_the_structure() {
    let mut u = Unifier::new();
    let at = Span::new(FileId::DUMMY, 3, 9);
    u.at = Some(at);
    let v = u.fresh_ty();
    let int = u.int();
    u.unify_ty(v, int).expect("a free variable meets Int");
    let mismatch = site(&u, v)
        .admit(&Value::string("x"), &Fixings::default())
        .expect_err("text is not an Int");
    assert_eq!(mismatch.witness(), Some(at));
    let Break::Error(error) = mismatch.refusal("from-json") else {
        panic!("admission refusal")
    };
    assert_eq!(error.witness(), Some(&crate::error::Place::Live(at)));
    let without_witness = Mismatch {
        witness: None,
        ..mismatch
    };
    let Break::Error(portable) = without_witness.refusal("from-json") else {
        panic!("admission refusal")
    };
    assert_eq!(error.reason, portable.reason);
    assert_eq!(portable.witness(), None);
}

#[test]
fn a_site_round_trips_with_its_unit() {
    let mut u = Unifier::new();
    let v = weak_comparable(&mut u);
    let unit = UnitId::fresh();
    let (a, b) = (u.snapshot_site(v, unit), u.snapshot_site(v, unit));
    let wire = |site: &Site| postcard::to_allocvec(site).expect("a site serialises");
    let (a2, b2): (Site, Site) = (
        postcard::from_bytes(&wire(&a)).expect("and reads back"),
        postcard::from_bytes(&wire(&b)).expect("and reads back"),
    );
    assert_eq!(a2.graph, a.graph);
    assert_eq!((a2.unit, b2.unit), (unit, unit));
    let fixings = Fixings::default();
    assert!(a2.admit(&Value::int(1), &fixings).is_ok());
    assert!(b2.admit(&Value::string("x"), &fixings).is_err());
}

#[test]
fn admission_reasons_keep_structured_causes_and_witnesses_outside_records() {
    use crate::data::datum::Datum as _;
    use crate::fact::Reason;
    use crate::ir::{Node, Val};
    use crate::shell::runtime::{Binding, Env, Signature};
    use crate::source::Spanned;
    use std::collections::BTreeMap;

    let mut env = Env::EMPTY;
    env.bind(
        "size".into(),
        Binding {
            value: Value::string("wrong"),
            scheme: None,
        },
    );
    let literal = Val::List(Box::new([Spanned::synthetic(Val::Record(Node::new(
        BTreeMap::from([(
            "size".into(),
            Spanned::synthetic(Val::Variable("size".into())),
        )]),
    )))]));
    let ty = Ty::list(closed_record(&[("size", Ty::int())]));
    for value in [
        Value::list(vec![map(&[("size", Value::string("wrong"))])]),
        Value::close(&literal, &env, &Signature::default()).unwrap(),
    ] {
        let mismatch = ground(&ty).admit(&value, &Fixings::default()).unwrap_err();
        let failure = mismatch.failure().clone();
        assert_eq!(failure.pointer, "/0/size");
        assert_eq!(
            failure.cause,
            AdmissionCause::Decode(DecodeCause::Shape {
                found: Value::string("wrong").found(),
                expected: Expected::Shape(ValueShape::Int),
            })
        );
        let Break::Error(error) = mismatch.refusal("from-json") else {
            panic!("refusal")
        };
        assert_eq!(
            error.witness().and_then(crate::error::Place::span),
            mismatch.witness()
        );
        assert_eq!(error.hints(), []);
        assert!(
            matches!(&error.reason, Reason::Invalid(f) if f.detail.cause == InvalidCause::Admission(failure))
        );
        assert_eq!(
            crate::fact::Reason::decode(&error.reason.clone().encode()).unwrap(),
            error.reason
        );
    }
    let missing = ground(&closed_record(&[("a", Ty::int())]))
        .admit(&map(&[]), &Fixings::default())
        .unwrap_err();
    assert_eq!(
        missing.failure.cause,
        AdmissionCause::Decode(DecodeCause::MissingField("a".into()))
    );
    assert_eq!(missing.failure.pointer, "");
    let extra = ground(&closed_record(&[]))
        .admit(&map(&[("a", Value::int(1))]), &Fixings::default())
        .unwrap_err();
    assert_eq!(
        extra.failure.cause,
        AdmissionCause::Decode(DecodeCause::UnknownField {
            field: "a".into(),
            offered: vec![],
        })
    );
    assert_eq!(extra.failure.pointer, "");
}

#[test]
fn data_walks_deep_containers_in_constant_stack_and_keeps_pointers() {
    use crate::shell::runtime::{Env, block_over};
    use crate::test_helper::deep::{deep_list, deep_map};

    fn block() -> Value {
        block_over(&Env::EMPTY)
    }

    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut u = Unifier::new();
            let data = u.fresh_kinded(Kind::Data);
            let s = site(&u, data);
            let depth = 50_000;

            let list = Value::from(deep_list(depth));
            assert!(s.admit(&list, &Fixings::default()).is_ok());

            let deep_record = Value::from(deep_map(depth));
            assert!(s.admit(&deep_record, &Fixings::default()).is_ok());

            let deep_thunk = (0..depth).fold(block(), |acc, _| Value::list(vec![acc]));
            let mismatch = s.admit(&deep_thunk, &Fixings::default()).unwrap_err();
            assert_eq!(mismatch.failure.pointer, "/0".repeat(depth));
            assert_eq!(
                mismatch.failure.cause,
                AdmissionCause::Decode(DecodeCause::Shape {
                    found: Found::Block,
                    expected: Expected::from(Kind::Data),
                })
            );
        })
        .unwrap()
        .join()
        .unwrap();

    let mut u = Unifier::new();
    let data = u.fresh_kinded(Kind::Data);
    let s = site(&u, data);
    let nested = map(&[
        (
            "a",
            Value::list(vec![
                Value::int(1),
                map(&[("ok", Value::list(vec![Value::string("yes")]))]),
                Value::variant("tag", Some(block())),
            ]),
        ),
        ("b", block()),
    ]);
    let mismatch = s.admit(&nested, &Fixings::default()).unwrap_err();
    assert_eq!(mismatch.failure.pointer, "/a/2/payload");
    assert_eq!(
        mismatch.failure.cause,
        AdmissionCause::Decode(DecodeCause::Shape {
            found: Found::Block,
            expected: Expected::from(Kind::Data),
        })
    );

    let escaped = map(&[(
        "k/0",
        Value::list(vec![Value::int(1), map(&[("x~y", block())])]),
    )]);
    let mismatch = s.admit(&escaped, &Fixings::default()).unwrap_err();
    assert_eq!(mismatch.failure.pointer, "/k~10/1/x~0y");
}
