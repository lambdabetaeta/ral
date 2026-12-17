use crate::data::Bytes;
use crate::data::json::{JsonDocument, JsonFormat, decode_structural, serialize_structural};
use crate::fact::{
    DataStep, DecodeCause, DecodeFailure, ErrorRecord, EvalFailure, ProtocolData, ProtocolFailure,
    Reason, RowDefect, RowDefectKind, RowKind, SaturatedBuiltin, UnresolvedRow,
};
use crate::ir::{Comp, CompKind, Name, Node, Prim, Val};
use crate::marshal::wire::{self, Foot, RawData, Row, Wire, WireValue};
use crate::marshal::{self, Marshalled};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{
    Break, Error, Mooring, Settled, Shell, Value, View, block_over, captured, outcome_value,
};
use crate::source::Spanned;
use crate::ty::{Binders, CompTy, Grade, Kind, Ty, Typed as _, closed_variant};
use crate::typecheck::builtins::outcome_ty;
use std::sync::Arc;

fn no_base(
    _: &str,
    _: &crate::authority::grant::freeze::FreezeCtx,
) -> Result<crate::authority::policy::GrantLayer, Error> {
    panic!("an inherited grant does not consult the narrower")
}

fn child(parent: &Shell) -> Shell {
    Shell::child_of(
        Arc::new(crate::test_helper::core_runtime()),
        &parent.marshal(&SpawnGrant::Inherit).unwrap(),
        no_base,
    )
    .unwrap()
}

fn builtin(shell: &Shell, name: &str) -> Value {
    Value::builtin(Arc::new(shell.lookup_builtin(name).unwrap()))
}

/// `has` holding its map: `String → F Bool`.
fn awaits_key() -> Ty {
    Ty::thunk(CompTy::fun(Ty::string(), CompTy::pure(Ty::bool())))
}

fn apply(shell: &mut Shell, value: &Value, args: Vec<Value>) -> Settled<Value> {
    crate::shell::evaluator::apply(value, args, &Mooring::adrift(), shell)
}

fn error(result: Settled<Value>) -> Error {
    let Break::Error(error) = result.unwrap_err() else {
        panic!("expected a typed error, not an escape")
    };
    error
}

fn raw() -> Wire {
    let parent = crate::test_helper::core_shell()
        .marshal(&SpawnGrant::Inherit)
        .unwrap();
    let document = JsonDocument::parse(&parent.0).unwrap();
    decode_structural(document.root()).unwrap()
}

fn encoded(wire: &Wire) -> Marshalled {
    Marshalled(serialize_structural(wire, JsonFormat::Compact).into())
}

fn refused(parent: &Marshalled) -> DecodeFailure {
    let Err(error) = marshal::read(&crate::test_helper::core_runtime(), parent) else {
        panic!("the malformed parent must be refused")
    };
    let Reason::Protocol(failure) = error.reason else {
        panic!("a refused parent must be a protocol failure")
    };
    let ProtocolFailure::Decode(failure) = *failure else {
        panic!("a refused parent must be wrapped exactly once as Decode")
    };
    assert_eq!(failure.kind, ProtocolData::Parent);
    assert_eq!(failure.operation, "child");
    failure.cause
}

fn binding(value: WireValue) -> wire::Binding {
    wire::Binding {
        value,
        scheme: None,
    }
}

fn wire_val(foot: Foot) -> WireValue {
    WireValue {
        tags: Vec::new(),
        foot,
    }
}

fn unit() -> WireValue {
    wire_val(Foot::Unit)
}

fn unit_comp() -> Comp<RawData> {
    Spanned::synthetic(CompKind::Return(Val::Unit))
}

fn binding_path(row: usize, entry: usize) -> Vec<DataStep> {
    vec![
        DataStep::Field("rows".into()),
        DataStep::Index(row.into()),
        DataStep::Payload("Env".into()),
        DataStep::Index(entry.into()),
        DataStep::Index(1usize.into()),
        DataStep::Field("value".into()),
    ]
}

#[test]
fn live_handles_cross_withheld_in_every_value_position() {
    use crate::shell::concurrency::{Handle, idle_handle};

    // Neither handle here ever succeeds, so each has every handle type.
    let handle = |b: &mut Binders| Ty::handle(Grade::Var(b.grade()), Ty::var(b.ty(Kind::Any)));
    let mut parent = crate::test_helper::core_shell();
    let live = idle_handle();
    assert!(matches!(live.view(), View::Handle(Handle::Live(_))));
    parent.set_var("live".into(), live.clone(), Binders::close(handle));
    // The session holds `live` alone, so the block returns `[$live]`.
    parent.set_var(
        "capture".into(),
        block_over(&parent.env),
        Binders::close(|b| Ty::thunk(CompTy::pure(Ty::list(handle(b))))),
    );
    let other = Value::withheld("other");
    parent.set_var("other".into(), other.clone(), Binders::close(handle));
    parent.set_var(
        "list".into(),
        Value::list(vec![live.clone(), other, live.clone()]),
        Binders::close(|b| Ty::list(handle(b))),
    );
    let map = Value::map(vec![("worker".into(), live.clone())]);
    parent.set_var(
        "map".into(),
        map.clone(),
        Binders::close(|b| Ty::map(handle(b))),
    );
    let has = builtin(&parent, "has");
    let partial = apply(&mut parent, &has, vec![map]).unwrap();
    parent.set_var("partial".into(), partial, Binders::close(|_| awaits_key()));
    parent.set_var(
        "tagged".into(),
        Value::variant("worker", Some(live)),
        Binders::close(|b| closed_variant(&[("worker", handle(b))])),
    );
    // An arm is a thunk, so a handle reaches a frame only through a capture:
    // `{ |args| return $live; return () }`, and its catch-all `{ |name args| … }`.
    let lam = |param: &str, body: Comp| {
        Comp::synthetic(CompKind::Lam {
            param: param.into(),
            body: Arc::new(body),
        })
    };
    let command = lam(
        "args",
        Comp::synthetic(CompKind::Seq {
            first: Arc::new(Comp::synthetic(CompKind::Return(Val::Variable(
                "live".into(),
            )))),
            rest: Arc::new(Comp::synthetic(CompKind::Return(Val::Unit))),
        }),
    );
    let arm = |comp: Comp| Value::thunk(Arc::new(comp), &parent.env);
    parent.context.handlers.push(
        vec![crate::shell::runtime::HandlerEntry::ral_per_name(
            "captured".into(),
            arm(command.clone()),
        )],
        Some(arm(lam("name", command))),
    );

    let worker = |map: &Value| {
        let View::Map(map) = map.view() else {
            panic!("the map remains a map")
        };
        map.get("worker").unwrap().clone()
    };
    let mut child = child(&parent);
    let View::Builtin { supplied, .. } = child.env.get("partial").unwrap().view() else {
        panic!("partial builtin remains a partial builtin");
    };
    assert_eq!(supplied.len(), 1);
    let mut handles = vec![
        child.env.get("live").unwrap().clone(),
        captured(child.env.get("capture"))
            .get("live")
            .unwrap()
            .clone(),
        worker(child.env.get("map").unwrap()),
        worker(&supplied[0]),
    ];
    let View::List(items) = child.env.get("list").unwrap().view() else {
        panic!("list remains a list")
    };
    assert_eq!(items.len(), 3);
    assert!(matches!(
        items.get(1).unwrap().view(),
        View::Handle(Handle::Withheld(title)) if title.as_ref() == "other"
    ));
    handles.extend([0, 2].map(|index| items.get(index).unwrap().clone()));
    let (tags, payload) = child.env.get("tagged").unwrap().peel_variants();
    assert_eq!(
        tags.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
        ["worker"]
    );
    handles.push(payload.clone());
    let frame = child.context.handlers.iter().last().unwrap();
    for arm in [&frame.entries[0].thunk, frame.catch_all.as_ref().unwrap()] {
        handles.push(captured(Some(arm)).get("live").unwrap().clone());
    }

    let await_builtin = builtin(&child, "await");
    for handle in handles {
        assert!(
            matches!(handle.view(), View::Handle(Handle::Withheld(title)) if title.as_ref() == "<test>")
        );
        let failure = error(apply(&mut child, &await_builtin, vec![handle]));
        assert_eq!(
            failure.reason,
            Reason::Evaluation(Box::new(EvalFailure::WithheldHandle("<test>".into())))
        );
        assert!(failure.describe().contains("<test>"));
    }
}

#[test]
fn bare_zero_supplied_and_partial_builtins_saturate_in_the_child() {
    let mut parent = crate::test_helper::core_shell();
    let has = builtin(&parent, "has");
    let has_scheme = parent.lookup_builtin("has").unwrap().decl.scheme().clone();
    let map = Value::map(vec![("present".into(), Value::int(7))]);
    let zero = apply(&mut parent, &has, Vec::new()).unwrap();
    let partial = apply(&mut parent, &has, vec![map.clone()]).unwrap();
    assert!(matches!(
        zero.view(),
        View::Builtin { supplied, .. } if supplied.is_empty()
    ));
    assert!(matches!(
        partial.view(),
        View::Builtin { supplied, .. } if supplied.len() == 1
    ));
    parent.set_var(
        "map".into(),
        map.clone(),
        Binders::close(|_| Ty::map(Ty::int())),
    );
    parent.set_var("bare".into(), has, has_scheme.clone());
    parent.set_var("zero".into(), zero, has_scheme);
    parent.set_var(
        "partial".into(),
        partial.clone(),
        Binders::close(|_| awaits_key()),
    );
    parent.set_var(
        "tagged".into(),
        outcome_value(Ok(partial)),
        Binders::close(|_| outcome_ty(awaits_key())),
    );

    let mut child = child(&parent);
    for name in ["bare", "zero"] {
        assert!(matches!(
            child.env.get(name).unwrap().view(),
            View::Builtin { supplied, .. } if supplied.is_empty()
        ));
    }
    let View::Map(root_map) = child.env.get("map").unwrap().view() else {
        panic!("map remains a map");
    };
    let View::Builtin { supplied, .. } = child.env.get("partial").unwrap().view() else {
        panic!("partial remains a partial builtin");
    };
    let View::Map(arg_map) = supplied[0].view() else {
        panic!("partial's supplied argument remains a map");
    };
    assert_ne!(root_map.alloc_addr(), 0);
    assert_eq!(
        arg_map.alloc_addr(),
        root_map.alloc_addr(),
        "a partial builtin's supplied arguments share their container rows"
    );

    for name in ["bare", "zero", "partial", "tagged"] {
        let value = child.env.get(name).unwrap().clone();
        let value = if name == "tagged" {
            let (tags, payload) = value.peel_variants();
            assert_eq!(tags.iter().map(AsRef::as_ref).collect::<Vec<_>>(), ["ok"]);
            payload.clone()
        } else {
            value
        };
        for (key, expected) in [("present", true), ("absent", false)] {
            let mut args = Vec::new();
            if matches!(name, "bare" | "zero") {
                args.push(map.clone());
            }
            args.push(Value::string(key));
            assert_eq!(
                apply(&mut child, &value, args).unwrap(),
                Value::bool(expected),
                "{name}"
            );
        }
    }
}

#[test]
fn unknown_builtins_are_refused_at_the_value_that_names_them() {
    let runtime = crate::test_helper::core_runtime();
    assert!(runtime.builtins.get("echo").is_some());
    assert!(runtime.sig.native("echo").is_none());
    for (name, supplied) in [
        ("not-installed", None),
        ("not-installed", Some(0)),
        ("echo", None),
        ("echo", Some(0)),
    ] {
        let mut wire = raw();
        wire.rows = vec![
            Row::List(vec![unit()]),
            Row::Env(vec![(
                "unknown".into(),
                binding(wire_val(Foot::Builtin {
                    name: name.into(),
                    supplied,
                })),
            )]),
        ];
        wire.env = Some(1);
        let mut path = binding_path(1, 0);
        path.extend([
            DataStep::Field("foot".into()),
            DataStep::Payload("Builtin".into()),
            DataStep::Field("name".into()),
        ]);
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path,
                cause: Box::new(DecodeCause::UnknownBuiltin(name.into()))
            }
        );
    }
}

#[test]
fn partial_builtins_require_between_one_and_arity_minus_one_arguments() {
    for count in [0usize, 2, 3] {
        let mut wire = raw();
        wire.rows = vec![
            Row::List((0..count).map(|_| unit()).collect()),
            Row::Env(vec![(
                "partial".into(),
                binding(wire_val(Foot::Builtin {
                    name: "has".into(),
                    supplied: Some(0),
                })),
            )]),
        ];
        wire.env = Some(1);
        let mut path = binding_path(1, 0);
        path.extend([
            DataStep::Field("foot".into()),
            DataStep::Payload("Builtin".into()),
        ]);
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path,
                cause: Box::new(DecodeCause::SaturatedBuiltin(SaturatedBuiltin {
                    name: "has".into(),
                    arity: 2usize.into(),
                    supplied: count.into(),
                })),
            },
            "supplied={count}"
        );
    }
}

#[test]
fn row_references_refuse_forward_and_out_of_range_rows_at_their_paths() {
    type FootAt = fn(u32) -> Foot;
    let cases: [(&str, FootAt, Vec<DataStep>); 4] = [
        (
            "thunk",
            |row| Foot::Thunk {
                comp: unit_comp(),
                env: Some(row),
            },
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("Thunk".into()),
                DataStep::Field("env".into()),
            ],
        ),
        (
            "list",
            Foot::List,
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("List".into()),
            ],
        ),
        (
            "map",
            Foot::Map,
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("Map".into()),
            ],
        ),
        (
            "builtin",
            |row| Foot::Builtin {
                name: "has".into(),
                supplied: Some(row),
            },
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("Builtin".into()),
                DataStep::Field("supplied".into()),
            ],
        ),
    ];
    for (label, make, suffix) in cases {
        for row in [1, 2, u32::MAX] {
            let mut wire = raw();
            wire.rows = vec![
                Row::Env(Vec::new()),
                Row::Env(vec![("reference".into(), binding(wire_val(make(row))))]),
                Row::Env(Vec::new()),
            ];
            wire.env = Some(1);
            let mut path = binding_path(1, 0);
            path.extend(suffix.clone());
            assert_eq!(
                refused(&encoded(&wire)),
                DecodeFailure {
                    path,
                    cause: Box::new(DecodeCause::UnresolvedRow(UnresolvedRow {
                        row: u64::from(row).into(),
                        defect: match row {
                            u32::MAX => RowDefect::Absent(3usize.into()),
                            _ => RowDefect::Forward(1usize.into()),
                        },
                    })),
                },
                "{label} row={row}"
            );
        }
    }
    for row in [1, u32::MAX] {
        let mut wire = raw();
        wire.rows = vec![Row::Env(Vec::new())];
        wire.env = Some(row);
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path: vec![DataStep::Field("env".into())],
                cause: Box::new(DecodeCause::UnresolvedRow(UnresolvedRow {
                    row: u64::from(row).into(),
                    defect: RowDefect::Absent(1usize.into()),
                })),
            }
        );
    }
}

#[test]
fn row_references_refuse_wrong_row_kind_at_their_paths() {
    let base_rows = || {
        vec![
            Row::Env(Vec::new()),
            Row::List(Vec::new()),
            Row::Map(Vec::new()),
        ]
    };
    let row_kind = |row| match row {
        0 => RowKind::Env,
        1 => RowKind::List,
        2 => RowKind::Map,
        _ => unreachable!(),
    };
    type FootAt = fn(u32) -> Foot;
    let cases: [(RowKind, FootAt, Vec<DataStep>, [u32; 2]); 4] = [
        (
            RowKind::Env,
            |row| Foot::Thunk {
                comp: unit_comp(),
                env: Some(row),
            },
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("Thunk".into()),
                DataStep::Field("env".into()),
            ],
            [1, 2],
        ),
        (
            RowKind::List,
            Foot::List,
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("List".into()),
            ],
            [0, 2],
        ),
        (
            RowKind::Map,
            Foot::Map,
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("Map".into()),
            ],
            [0, 1],
        ),
        (
            RowKind::List,
            |row| Foot::Builtin {
                name: "has".into(),
                supplied: Some(row),
            },
            vec![
                DataStep::Field("foot".into()),
                DataStep::Payload("Builtin".into()),
                DataStep::Field("supplied".into()),
            ],
            [0, 2],
        ),
    ];
    for (expected, make, suffix, wrong_rows) in cases {
        for row in wrong_rows {
            let mut wire = raw();
            let mut rows = base_rows();
            rows.push(Row::Env(vec![(
                "wrong".into(),
                binding(wire_val(make(row))),
            )]));
            wire.rows = rows;
            wire.env = Some(3);
            let mut path = binding_path(3, 0);
            path.extend(suffix.clone());
            assert_eq!(
                refused(&encoded(&wire)),
                DecodeFailure {
                    path,
                    cause: Box::new(DecodeCause::UnresolvedRow(UnresolvedRow {
                        row: u64::from(row).into(),
                        defect: RowDefect::Kind(RowDefectKind {
                            expected,
                            found: row_kind(row),
                        }),
                    })),
                }
            );
        }
    }
    for row in [1u32, 2] {
        let mut wire = raw();
        wire.rows = base_rows();
        wire.env = Some(row);
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path: vec![DataStep::Field("env".into())],
                cause: Box::new(DecodeCause::UnresolvedRow(UnresolvedRow {
                    row: u64::from(row).into(),
                    defect: RowDefect::Kind(RowDefectKind {
                        expected: RowKind::Env,
                        found: row_kind(row),
                    }),
                })),
            }
        );
    }
}

#[test]
fn map_rows_with_a_repeated_or_unordered_key_are_refused_at_the_offending_pair() {
    for (keys, pair, cause) in [
        (
            &["a", "a"][..],
            1usize,
            DecodeCause::DuplicateField("a".into()),
        ),
        (
            &["a", "b", "b", "c"],
            2,
            DecodeCause::DuplicateField("b".into()),
        ),
        (&["b", "a"], 1, DecodeCause::UnorderedField("a".into())),
        (&["a", "c", "b"], 2, DecodeCause::UnorderedField("b".into())),
    ] {
        let mut wire = raw();
        wire.rows = vec![Row::Map(
            keys.iter().map(|key| ((*key).into(), unit())).collect(),
        )];
        wire.env = None;
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path: vec![
                    DataStep::Field("rows".into()),
                    DataStep::Index(0usize.into()),
                    DataStep::Payload("Map".into()),
                    DataStep::Index(pair.into()),
                    DataStep::Index(0usize.into()),
                ],
                cause: Box::new(cause),
            },
            "{keys:?}"
        );
    }
}

#[test]
fn bytes_values_round_trip_and_refuse_malformed_base64_at_the_bytes_foot() {
    let mut parent = crate::test_helper::core_shell();
    let sample = Bytes::from(vec![0, 1, 127, 128, 255]);
    parent.set_var(
        "blob".into(),
        Value::bytes(sample.clone()),
        Binders::close(|_| Ty::bytes()),
    );
    let child = child(&parent);
    assert_eq!(child.env.get("blob"), Some(&Value::bytes(sample)));

    let mut wire = raw();
    wire.rows = vec![Row::Env(vec![(
        "blob".into(),
        binding(wire_val(Foot::Bytes("!".into()))),
    )])];
    wire.env = None;
    let mut expected = Bytes::from_base64("!").unwrap_err();
    assert!(matches!(*expected.cause, DecodeCause::Base64(_)));
    let mut path = binding_path(0, 0);
    path.extend([
        DataStep::Field("foot".into()),
        DataStep::Payload("Bytes".into()),
    ]);
    expected.path = path;
    assert_eq!(refused(&encoded(&wire)), expected);
}

#[test]
fn duplicate_environment_names_are_refused_at_the_duplicate() {
    let mut wire = raw();
    wire.rows = vec![Row::Env(vec![
        ("same".into(), binding(unit())),
        ("same".into(), binding(unit())),
    ])];
    wire.env = None;
    assert_eq!(
        refused(&encoded(&wire)),
        DecodeFailure {
            path: vec![
                DataStep::Field("rows".into()),
                DataStep::Index(0usize.into()),
                DataStep::Payload("Env".into()),
                DataStep::Index(1usize.into()),
                DataStep::Index(0usize.into()),
            ],
            cause: Box::new(DecodeCause::DuplicateField("same".into())),
        }
    );
}

type RawPairs = Vec<(Name, Spanned<Val<RawData>>)>;
/// A node's constructor and the path to its fields from `comp.item`.
type NodeCase = (fn(RawPairs) -> CompKind<RawData>, Vec<DataStep>);

/// A parent whose environment binds one thunk over `comp`, and the path to
/// `comp.item`.
fn parent_over(comp: CompKind<RawData>) -> (Marshalled, Vec<DataStep>) {
    let mut wire = raw();
    wire.rows = vec![Row::Env(vec![(
        "value".into(),
        binding(wire_val(Foot::Thunk {
            comp: Spanned::synthetic(comp),
            env: None,
        })),
    )])];
    wire.env = Some(0);
    let mut path = binding_path(0, 0);
    path.extend([
        DataStep::Field("foot".into()),
        DataStep::Payload("Thunk".into()),
        DataStep::Field("comp".into()),
        DataStep::Field("item".into()),
    ]);
    (encoded(&wire), path)
}

fn pairs(keys: &[&str]) -> RawPairs {
    keys.iter()
        .map(|key| ((*key).into(), Spanned::synthetic(Val::Unit)))
        .collect()
}

/// The wire keeps pairs as written; admission refuses a repeated or unordered key.
#[test]
fn nodes_with_a_repeated_or_unordered_key_are_refused_at_the_offending_pair() {
    let payload = |name: &str| DataStep::Payload(name.into());
    let field = |name: &str| DataStep::Field(name.into());
    let cases: [NodeCase; 4] = [
        (
            |fields| CompKind::Return(Val::Record(Node::new(fields))),
            vec![payload("Return"), payload("Record")],
        ),
        (
            |fields| CompKind::Return(Val::Map(Node::new(fields))),
            vec![payload("Return"), payload("Map")],
        ),
        (
            |opts| CompKind::Within {
                opts: Node::new(opts),
                body: Val::Unit,
            },
            vec![payload("Within"), field("opts")],
        ),
        (
            |caps| CompKind::Grant {
                caps: Node::new(caps),
                body: Val::Unit,
            },
            vec![payload("Grant"), field("caps")],
        ),
    ];
    for (build, prefix) in cases {
        for (keys, pair, cause) in [
            (
                &["a", "a"][..],
                1usize,
                DecodeCause::DuplicateField("a".into()),
            ),
            (
                &["a", "b", "b", "c"],
                2,
                DecodeCause::DuplicateField("b".into()),
            ),
            (&["b", "a"], 1, DecodeCause::UnorderedField("a".into())),
            (&["a", "c", "b"], 2, DecodeCause::UnorderedField("b".into())),
        ] {
            let (parent, mut path) = parent_over(build(pairs(keys)));
            path.extend(prefix.clone());
            path.extend([DataStep::Index(pair.into()), DataStep::Index(0usize.into())]);
            assert_eq!(
                refused(&parent),
                DecodeFailure {
                    path,
                    cause: Box::new(cause)
                },
                "{keys:?}"
            );
        }
    }
}

#[test]
fn record_update_fields_repeating_a_key_are_refused_at_the_repeat() {
    let field = |key: &str| (key.into(), Spanned::synthetic(Val::Unit));
    let update = CompKind::Prim(Prim::Update {
        base: Spanned::synthetic(Val::Unit),
        fields: Box::new([field("a"), field("b"), field("a")]),
    });
    let (parent, mut path) = parent_over(update);
    path.extend([
        DataStep::Payload("Prim".into()),
        DataStep::Payload("Update".into()),
        DataStep::Field("fields".into()),
        DataStep::Index(2usize.into()),
        DataStep::Index(0usize.into()),
    ]);
    assert_eq!(
        refused(&parent),
        DecodeFailure {
            path,
            cause: Box::new(DecodeCause::DuplicateField("a".into())),
        }
    );
}

#[test]
fn malformed_schemes_are_refused_at_their_binding_paths() {
    let mut wire = raw();
    wire.env = Some(0);
    for scheme in super::malformed_schemes() {
        let mut expected = crate::ty::Scheme::new(scheme.clone()).unwrap_err();
        wire.rows = vec![Row::Env(vec![(
            "malformed".into(),
            wire::Binding {
                value: unit(),
                scheme: Some(scheme),
            },
        )])];
        let mut path = binding_path(0, 0);
        *path.last_mut().unwrap() = DataStep::Field("scheme".into());
        expected.path = path.into_iter().chain(expected.path).collect();
        assert_eq!(refused(&encoded(&wire)), expected);
    }
}

#[test]
fn malformed_rows_are_structural_failures_at_the_row_payload() {
    use crate::fact::{JsonShape, JsonShapeFailure};

    for variant in ["Env", "List", "Map"] {
        let mut json: serde_json::Value = serde_json::from_slice(&encoded(&raw()).0).unwrap();
        json["rows"] = serde_json::json!([{variant: null}]);
        let failure = refused(&Marshalled(serde_json::to_vec(&json).unwrap().into()));
        assert_eq!(
            failure,
            DecodeFailure {
                path: vec![
                    DataStep::Field("rows".into()),
                    DataStep::Index(0usize.into()),
                    DataStep::Payload(variant.into())
                ],
                cause: Box::new(DecodeCause::JsonShape(JsonShapeFailure {
                    expected: vec![JsonShape::Array],
                    found: JsonShape::Null
                })),
            }
        );
    }
}

#[test]
fn a_caught_failure_crosses_as_closed_record_data_including_under_err() {
    let mut parent = crate::test_helper::core_shell();
    let await_builtin = builtin(&parent, "await");
    let caught = error(apply(
        &mut parent,
        &await_builtin,
        vec![Value::withheld("ancestor worker")],
    ));
    let fact = caught.fact(&parent);
    let record = Value::from_datum(fact.record());
    parent.set_var(
        "caught".into(),
        record.clone(),
        Binders::close(|_| ErrorRecord::ty()),
    );
    parent.set_var(
        "outcome".into(),
        outcome_value(Err(fact)),
        Binders::close(|b| outcome_ty(Ty::var(b.ty(Kind::Any)))),
    );
    let child = child(&parent);

    let sent = child.env.get("caught").unwrap();
    assert!(matches!(sent.view(), View::Map(_)));
    assert_eq!(sent, &record);
    let outcome = child.env.get("outcome").unwrap();
    let (tags, payload) = outcome.peel_variants();
    assert_eq!(tags.iter().map(AsRef::as_ref).collect::<Vec<_>>(), ["err"]);
    assert_eq!(payload, &record);
}

#[test]
fn a_document_nested_past_the_limit_is_refused_before_it_is_decoded() {
    let nested = |levels: usize| {
        Marshalled(
            format!("{}{}", "[".repeat(levels), "]".repeat(levels))
                .into_bytes()
                .into(),
        )
    };
    let limit = marshal::read::NESTING_LIMIT;
    assert_ne!(
        *refused(&nested(limit)).cause,
        DecodeCause::TooDeep(limit.into())
    );
    assert_eq!(
        refused(&nested(limit + 1)),
        DecodeFailure::new(DecodeCause::TooDeep(limit.into()))
    );
}
