use super::{
    FOOT, child, handle, in_ir, parent, parent_over, parent_over_ir, refusal, refused,
    refused_bytes, synthetic, target,
};
use crate::data::Bytes;
use crate::fact::{DecodeCause, DecodeFailure, EvalFailure, Reason, RowDefect, RowKind};
use crate::ir::{Comp, CompKind, Val};
use crate::marshal::read::NESTING_LIMIT;
use crate::shell::concurrency::{Handle, idle_handle};
use crate::shell::evaluator::apply;
use crate::shell::runtime::{
    Break, HandlerFrame, Mooring, Shell, Value, View, block_over, captured,
};
use crate::test_helper::{core_shell, steps};
use crate::ty::{Binders, CompTy, Ty, closed_variant};
use serde_json::{Value as Json, json};
use std::sync::Arc;

fn builtin(shell: &Shell, name: &str) -> Value {
    Value::builtin(Arc::new(shell.lookup_builtin(name).unwrap()))
}

#[test]
fn live_handles_cross_withheld_in_every_value_position() {
    let mut parent = core_shell();
    let live = idle_handle();
    assert!(matches!(live.view(), View::Handle(Handle::Live(_))));
    parent.set_var("live".into(), live.clone(), Binders::close(handle));
    // The session holds `live` alone, so the block returns `[$live]`.
    parent.set_var(
        "capture".into(),
        block_over(&parent.env),
        Binders::close(|b| Ty::thunk(CompTy::pure(Ty::list(handle(b))))),
    );
    parent.set_var(
        "list".into(),
        Value::list(vec![live.clone()]),
        Binders::close(|b| Ty::list(handle(b))),
    );
    parent.set_var(
        "map".into(),
        Value::map(vec![("worker".into(), live.clone())]),
        Binders::close(|b| Ty::map(handle(b))),
    );
    parent.set_var(
        "tagged".into(),
        Value::variant("worker", Some(live)),
        Binders::close(|b| closed_variant(&[("worker", handle(b))])),
    );
    // `{ |args| return $live; return () }` and its catch-all `{ |name args| … }`.
    let node = |item| Arc::new(Comp::synthetic(item));
    let lam = |param: &str, body| CompKind::Lam {
        param: param.into(),
        body: node(body),
    };
    let command = lam(
        "args",
        CompKind::Seq {
            first: node(CompKind::Return(Val::Variable("live".into()))),
            rest: node(CompKind::Return(Val::Unit)),
        },
    );
    let arm = |item| Value::thunk(node(item), &parent.env);
    let frame = HandlerFrame::Within {
        arms: vec![("captured".into(), arm(command.clone()))],
        catch_all: Some(arm(lam("name", command))),
    };
    parent.ambient_mut().handlers.push_back(Arc::new(frame));

    let mut child = child(&parent);
    let get = |name| child.env.get(name).unwrap();
    let View::List(list) = get("list").view() else {
        panic!("the list stays a list")
    };
    let View::Map(map) = get("map").view() else {
        panic!("the map stays a map")
    };
    let frame = child.dynamic.ambient.handlers.back().unwrap();
    let in_capture = |block| captured(Some(block)).get("live").unwrap();
    let handles = [
        get("live"),
        in_capture(get("capture")),
        list.get(0).unwrap(),
        map.get("worker").unwrap(),
        get("tagged").foot(),
        in_capture(&frame.arms()[0].1),
        in_capture(frame.catch_all().unwrap()),
    ]
    .map(Value::clone);
    for handle in &handles {
        assert!(
            matches!(handle.view(), View::Handle(Handle::Withheld(title)) if &**title == "<test>")
        );
    }

    let await_builtin = builtin(&child, "await");
    let [handle, ..] = handles;
    let Err(Break::Error(refused)) =
        apply(&await_builtin, vec![handle], &Mooring::adrift(), &mut child)
    else {
        panic!("a withheld handle cannot be awaited")
    };
    assert_eq!(
        refused.reason,
        Reason::Evaluation(Box::new(EvalFailure::WithheldHandle("<test>".into())))
    );
}

#[test]
fn a_builtin_and_bytes_cross_as_themselves() {
    let mut parent = core_shell();
    let has = builtin(&parent, "has");
    let has_scheme = parent.lookup_builtin("has").unwrap().decl.scheme().clone();
    parent.set_var("bare".into(), has, has_scheme);
    let blob = Value::bytes(Bytes::from(vec![0, 1, 127, 128, 255]));
    parent.set_var("blob".into(), blob.clone(), Binders::close(|_| Ty::bytes()));

    let mut child = child(&parent);
    assert_eq!(child.env.get("blob"), Some(&blob));
    let bare = child.env.get("bare").unwrap().clone();
    let map = Value::map(vec![("present".into(), Value::int(7))]);
    for (key, expected) in [("present", true), ("absent", false)] {
        let args = vec![map.clone(), Value::string(key)];
        let found = apply(&bare, args, &Mooring::adrift(), &mut child).unwrap();
        assert_eq!(found, Value::bool(expected), "{key}");
    }
}

#[test]
fn a_scalar_that_names_no_value_is_refused_at_its_path() {
    let unknown = |name: &str| DecodeCause::UnknownBuiltin(name.into());
    for (scalar, path, cause) in [
        (
            json!({"Builtin": "not-installed"}),
            "`Builtin",
            unknown("not-installed"),
        ),
        // An argv builtin has no value in Σ.
        (json!({"Builtin": "echo"}), "`Builtin", unknown("echo")),
        (
            json!({"Bytes": "!"}),
            "`Bytes",
            *Bytes::from_base64("!").unwrap_err().cause,
        ),
    ] {
        let path = format!("{FOOT}.{path}");
        assert_eq!(refused(&parent_over(&scalar)), refusal(&path, cause));
    }
}

#[test]
fn a_reference_is_refused_unless_it_names_an_earlier_row_of_its_kind() {
    const KINDS: [RowKind; 3] = [RowKind::Env, RowKind::List, RowKind::Map];
    let unresolved = |row: u32, defect| DecodeCause::UnresolvedRow {
        row: u64::from(row).into(),
        defect,
    };
    let ret = synthetic(&json!({"Return": "Unit"}));
    let mut parent = parent();
    type ScalarFixture<'a> = &'a dyn Fn(u32) -> Json;
    let scalars: [(RowKind, &str, ScalarFixture<'_>); 3] = [
        (
            RowKind::Env,
            "`Thunk.env",
            &|row| json!({"Thunk": {"comp": ret, "env": row}}),
        ),
        (RowKind::List, "`List", &|row| json!({"List": row})),
        (RowKind::Map, "`Map", &|row| json!({"Map": row})),
    ];
    for (expected, path, scalar) in scalars {
        for row in [0, 1, 2, 3, 4, 5, u32::MAX] {
            let defect = match row {
                0..=2 if KINDS[row as usize] == expected => continue,
                0..=2 => RowDefect::Kind {
                    expected,
                    found: KINDS[row as usize],
                },
                3..=4 => RowDefect::Forward(3usize.into()),
                _ => RowDefect::Absent(5usize.into()),
            };
            let value = json!({"tags": [], "foot": scalar(row)});
            let holder = json!({"Env": [["x", {"value": value, "scheme": null}]]});
            parent["rows"] = json!([{"Env": []}, {"List": []}, {"Map": []}, holder, {"Env": []}]);
            assert_eq!(
                refused(&parent),
                refusal(
                    &format!("rows.3.`Env.0.1.value.foot.{path}"),
                    unresolved(row, defect)
                )
            );
        }
    }
    parent["rows"] = json!([{"List": []}]);
    for (row, defect) in [
        (
            0,
            RowDefect::Kind {
                expected: RowKind::Env,
                found: RowKind::List,
            },
        ),
        (1, RowDefect::Absent(1usize.into())),
    ] {
        parent["env"] = json!(row);
        assert_eq!(refused(&parent), refusal("env", unresolved(row, defect)));
    }
}

#[test]
fn keys_out_of_order_are_refused_at_the_offending_pair() {
    let unit = synthetic(&json!("Unit"));
    let mut row = parent();
    row["rows"] = json!([{"Map": []}]);
    row["env"] = json!(null);
    for (mut parent, path, value) in [
        (
            row,
            "rows.0.`Map".to_owned(),
            json!({"tags": [], "foot": "Unit"}),
        ),
        (
            parent_over_ir(&json!({"Return": {"Record": []}})),
            in_ir("`Return.`Record"),
            unit.clone(),
        ),
        (
            parent_over_ir(&json!({"Return": {"Map": []}})),
            in_ir("`Return.`Map"),
            unit.clone(),
        ),
        (
            parent_over_ir(&json!({"Within": {"opts": [], "body": unit}})),
            in_ir("`Within.opts"),
            unit.clone(),
        ),
        (
            parent_over_ir(&json!({"Grant": {"caps": [], "body": unit}})),
            in_ir("`Grant.caps"),
            unit,
        ),
    ] {
        // Options of `within`, which its admission takes no other names for.
        for (keys, cause) in [
            (
                ["dir", "env", "env"],
                DecodeCause::DuplicateField("env".into()),
            ),
            (
                ["dir", "handler", "env"],
                DecodeCause::UnorderedField("env".into()),
            ),
        ] {
            *target(&mut parent, &steps(&path)) = json!(keys.map(|key| json!([key, value])));
            assert_eq!(refused(&parent), refusal(&format!("{path}.2.0"), cause));
        }
    }
}

#[test]
fn an_environment_that_repeats_a_name_is_refused_at_the_repeat() {
    let mut parent = parent_over(&json!("Unit"));
    let bindings = target(&mut parent, &steps("rows.0.`Env"))
        .as_array_mut()
        .unwrap();
    bindings.push(bindings[0].clone());
    assert_eq!(
        refused(&parent),
        refusal("rows.0.`Env.1.0", DecodeCause::DuplicateField("x".into()))
    );
}

#[test]
fn a_document_nested_past_the_limit_is_refused_before_it_is_decoded() {
    let nested = |levels: usize| [vec![b'['; levels], vec![b']'; levels]].concat();
    let too_deep = DecodeFailure::new(DecodeCause::TooDeep(NESTING_LIMIT.into()));
    assert_ne!(refused_bytes(nested(NESTING_LIMIT)), too_deep);
    assert_eq!(refused_bytes(nested(NESTING_LIMIT + 1)), too_deep);
}
