use crate::data::json::{JsonDocument, JsonFormat, decode_structural, serialize_structural};
use crate::fact::{
    DataStep, DecodeCause, DecodeFailure, ErrorRecord, EvalFailure, InvalidResidual, ProtocolData,
    ProtocolFailure, Reason, ResidualDefect, RowDefect, UnresolvedRow,
};
use crate::ir::{
    Comp, CompKind, Element, Name, Node, Prim, VClosRef, Val, ValClos, View, block_over, captured,
};
use crate::marshal::wire::{self, RawData, Row, Value, Wire};
use crate::marshal::{self, Marshalled};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{Break, Error, Mooring, Settled, Shell, outcome_value};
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

fn builtin(shell: &Shell, name: &str) -> ValClos {
    ValClos::builtin(Arc::new(shell.lookup_builtin(name).unwrap()))
}

/// `has` holding its map: `String → F Bool`.
fn awaits_key() -> Ty {
    Ty::thunk(CompTy::fun(Ty::string(), CompTy::pure(Ty::bool())))
}

fn apply(shell: &mut Shell, value: &ValClos, args: Vec<ValClos>) -> Settled<ValClos> {
    crate::shell::evaluator::apply(value, args, &Mooring::adrift(), shell)
}

fn error(result: Settled<ValClos>) -> Error {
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

fn binding(value: Value) -> wire::Binding {
    wire::Binding {
        value,
        scheme: None,
    }
}

fn unit() -> Value {
    Value::Closure {
        tags: Vec::new(),
        val: Val::Unit,
        env: None,
    }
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
    let other = ValClos::withheld("other");
    parent.set_var("other".into(), other.clone(), Binders::close(handle));
    let variable = |name: &str| Spanned::synthetic(Val::Variable(name.into()));
    for (name, list) in [
        (
            "literal",
            ValClos::closure(
                Vec::new(),
                Val::list(vec![variable("live"), variable("other"), variable("live")]),
                parent.env.clone(),
            )
            .unwrap(),
        ),
        (
            "built",
            ValClos::list(vec![live.clone(), other, live.clone()]),
        ),
    ] {
        parent.set_var(name.into(), list, Binders::close(|b| Ty::list(handle(b))));
    }
    let map = ValClos::map(vec![("worker".into(), live.clone())]);
    parent.set_var(
        "map".into(),
        map.clone(),
        Binders::close(|b| Ty::map(handle(b))),
    );
    let has = builtin(&parent, "has");
    let residual = apply(&mut parent, &has, vec![map]).unwrap();
    parent.set_var(
        "residual".into(),
        residual,
        Binders::close(|_| awaits_key()),
    );
    parent.set_var(
        "tagged".into(),
        ValClos::variant("worker", Some(live)),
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
    let arm = |comp: Comp| ValClos::thunk(Arc::new(comp), &parent.env);
    parent.context.handlers.push(
        vec![crate::shell::runtime::HandlerEntry::ral_per_name(
            "captured".into(),
            arm(command.clone()),
        )],
        Some(arm(lam("name", command))),
    );

    let worker = |map: &ValClos| {
        let View::Map(map) = map.view() else {
            panic!("the map remains a map")
        };
        map.get("worker").unwrap().into_owned()
    };
    let mut child = child(&parent);
    let mut handles = vec![
        child.env.get("live").unwrap().clone(),
        captured(child.env.get("capture"))
            .get("live")
            .unwrap()
            .clone(),
        worker(child.env.get("map").unwrap()),
        worker(captured(child.env.get("residual")).get("%arg0").unwrap()),
    ];
    for name in ["literal", "built"] {
        let View::List(items) = child.env.get(name).unwrap().view() else {
            panic!("{name} remains a list")
        };
        assert_eq!(items.len(), 3);
        assert!(matches!(
            items.get(1).unwrap().into_owned().view(),
            View::Handle(Handle::Withheld(title)) if title.as_ref() == "other"
        ));
        handles.extend([0, 2].map(|index| items.get(index).unwrap().into_owned()));
    }
    let (tags, payload) = VClosRef::from(child.env.get("tagged").unwrap()).peel_variants();
    assert_eq!(
        tags.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
        ["worker"]
    );
    handles.push(payload.into_owned());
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
    let map = ValClos::map(vec![("present".into(), ValClos::int(7))]);
    let zero = apply(&mut parent, &has, Vec::new()).unwrap();
    let partial = apply(&mut parent, &has, vec![map.clone()]).unwrap();
    assert!(matches!(zero.view(), View::Thunk { .. }));
    assert_eq!(zero.residual().unwrap().1, 2);
    assert_eq!(partial.residual().unwrap().1, 1);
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
    assert!(matches!(
        child.env.get("bare").unwrap().view(),
        View::Builtin(_)
    ));
    for name in ["bare", "zero", "partial", "tagged"] {
        let value = child.env.get(name).unwrap().clone();
        let value = if name == "tagged" {
            let (tags, payload) = VClosRef::from(&value).peel_variants();
            assert_eq!(tags.iter().map(AsRef::as_ref).collect::<Vec<_>>(), ["ok"]);
            payload.into_owned()
        } else {
            value
        };
        for (key, expected) in [("present", true), ("absent", false)] {
            let mut args = Vec::new();
            if matches!(name, "bare" | "zero") {
                args.push(map.clone());
            }
            args.push(ValClos::string(key));
            assert_eq!(
                apply(&mut child, &value, args).unwrap(),
                ValClos::bool(expected),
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
    for (name, residual) in [
        ("not-installed", false),
        ("not-installed", true),
        ("echo", false),
        ("echo", true),
    ] {
        let mut wire = raw();
        wire.rows = vec![
            Row::Env(Vec::new()),
            Row::Env(vec![(
                "unknown".into(),
                binding(if residual {
                    Value::Residual {
                        builtin: name.into(),
                        env: 0,
                        supplied: 0,
                    }
                } else {
                    Value::Builtin(name.into())
                }),
            )]),
        ];
        wire.env = Some(1);
        let mut path = binding_path(1, 0);
        path.push(DataStep::Payload(
            if residual { "Residual" } else { "Builtin" }.into(),
        ));
        if residual {
            path.push(DataStep::Field("builtin".into()));
        }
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
fn residuals_require_fewer_than_arity_arguments_and_the_exact_eta_environment() {
    let entries = |supplied: usize| {
        let mut entries = vec![("%builtin".into(), binding(Value::Builtin("has".into())))];
        entries.extend((0..supplied).map(|index| (format!("%arg{index}"), binding(unit()))));
        entries
    };
    let mut extra = entries(1);
    extra.push(("extra".into(), binding(unit())));
    let cases = [
        (
            0,
            Vec::new(),
            ResidualDefect::EnvironmentSize(0usize.into()),
        ),
        (
            0,
            vec![("%builtin".into(), binding(unit()))],
            ResidualDefect::BuiltinForeign,
        ),
        (
            0,
            vec![("%builtin".into(), binding(Value::Builtin("keys".into())))],
            ResidualDefect::BuiltinForeign,
        ),
        (
            0,
            vec![("other".into(), binding(unit()))],
            ResidualDefect::BuiltinUnbound,
        ),
        (
            0,
            vec![
                ("%builtin".into(), binding(Value::Builtin("has".into()))),
                ("%arg0".into(), binding(unit())),
            ],
            ResidualDefect::EnvironmentSize(2usize.into()),
        ),
        (
            1,
            entries(0),
            ResidualDefect::EnvironmentSize(1usize.into()),
        ),
        (
            1,
            vec![
                ("%builtin".into(), binding(Value::Builtin("has".into()))),
                ("%arg1".into(), binding(unit())),
            ],
            ResidualDefect::ArgumentUnbound("%arg0".into()),
        ),
        (1, extra, ResidualDefect::EnvironmentSize(3usize.into())),
        (2, entries(2), ResidualDefect::Saturated),
        (3, entries(3), ResidualDefect::Saturated),
    ];
    for (supplied, env, defect) in cases {
        let mut wire = raw();
        wire.rows = vec![
            Row::Env(env),
            Row::Env(vec![(
                "residual".into(),
                binding(Value::Residual {
                    builtin: "has".into(),
                    env: 0,
                    supplied,
                }),
            )]),
        ];
        wire.env = Some(1);
        let mut path = binding_path(1, 0);
        path.push(DataStep::Payload("Residual".into()));
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path,
                cause: Box::new(DecodeCause::InvalidResidual(InvalidResidual {
                    name: "has".into(),
                    arity: 2usize.into(),
                    supplied: u64::from(supplied).into(),
                    defect,
                })),
            },
            "supplied={supplied}"
        );
    }
}

#[test]
fn row_references_refuse_forward_and_out_of_range_rows_at_their_paths() {
    for row in [1, 2, u32::MAX] {
        let mut wire = raw();
        wire.rows = vec![
            Row::Env(Vec::new()),
            Row::Env(vec![(
                "reference".into(),
                binding(Value::Closure {
                    tags: Vec::new(),
                    val: Val::Unit,
                    env: Some(row),
                }),
            )]),
            Row::Env(Vec::new()),
        ];
        wire.env = Some(1);
        let mut path = binding_path(1, 0);
        path.extend([
            DataStep::Payload("Closure".into()),
            DataStep::Field("env".into()),
        ]);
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
            }
        );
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
fn residual_environment_references_obey_the_same_reference_law() {
    for row in [1, 2, u32::MAX] {
        let mut wire = raw();
        wire.rows = vec![
            Row::Env(Vec::new()),
            Row::Env(vec![(
                "residual".into(),
                binding(Value::Residual {
                    builtin: "has".into(),
                    env: row,
                    supplied: 0,
                }),
            )]),
        ];
        wire.env = Some(1);
        let mut path = binding_path(1, 0);
        path.extend([
            DataStep::Payload("Residual".into()),
            DataStep::Field("env".into()),
        ]);
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path,
                cause: Box::new(DecodeCause::UnresolvedRow(UnresolvedRow {
                    row: u64::from(row).into(),
                    defect: match row {
                        1 => RowDefect::Forward(1usize.into()),
                        _ => RowDefect::Absent(2usize.into()),
                    },
                })),
            }
        );
    }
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

type RawVal = Val<RawData>;
type RawPairs = Vec<(Name, Element<RawData>)>;
/// A node's constructor and the path to its fields.
type NodeCase = (fn(RawPairs) -> RawVal, Vec<DataStep>);

/// A parent whose environment binds one closure over `val`, and the path to
/// that `val`.
fn parent_over(val: RawVal) -> (Marshalled, Vec<DataStep>) {
    let mut wire = raw();
    wire.rows = vec![Row::Env(vec![(
        "value".into(),
        binding(Value::Closure {
            tags: Vec::new(),
            val,
            env: None,
        }),
    )])];
    wire.env = Some(0);
    let mut path = binding_path(0, 0);
    path.extend([
        DataStep::Payload("Closure".into()),
        DataStep::Field("val".into()),
    ]);
    (encoded(&wire), path)
}

fn pairs(keys: &[&str]) -> RawPairs {
    keys.iter()
        .map(|key| ((*key).into(), Spanned::synthetic(Val::Unit).into()))
        .collect()
}

fn thunk_of(comp: CompKind<RawData>) -> RawVal {
    Val::thunk(Arc::new(Spanned::synthetic(comp)))
}

/// The wire keeps pairs as written; admission refuses a repeated or unordered key.
#[test]
fn nodes_with_a_repeated_or_unordered_key_are_refused_at_the_offending_pair() {
    let payload = |name: &str| DataStep::Payload(name.into());
    let field = |name: &str| DataStep::Field(name.into());
    let comp_at = |kind: &str, label: &str| {
        vec![payload("Thunk"), field("item"), payload(kind), field(label)]
    };
    let cases: [NodeCase; 4] = [
        (
            |fields| Val::Record(Node::new(fields)),
            vec![payload("Record")],
        ),
        (|fields| Val::Map(Node::new(fields)), vec![payload("Map")]),
        (
            |opts| {
                thunk_of(CompKind::Within {
                    opts: Node::new(opts),
                    body: Val::Unit,
                })
            },
            comp_at("Within", "opts"),
        ),
        (
            |caps| {
                thunk_of(CompKind::Grant {
                    caps: Node::new(caps),
                    body: Val::Unit,
                })
            },
            comp_at("Grant", "caps"),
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
    let update = thunk_of(CompKind::Prim(Prim::Update {
        base: Spanned::synthetic(Val::Unit),
        fields: Box::new([field("a"), field("b"), field("a")]),
    }));
    let (parent, mut path) = parent_over(update);
    path.extend([
        DataStep::Payload("Thunk".into()),
        DataStep::Field("item".into()),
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
fn open_closures_and_schemes_are_refused_at_their_binding_paths() {
    let mut wire = raw();
    wire.env = Some(0);
    for (tags, val) in [
        (Vec::new(), Val::Variable("missing".into())),
        (vec!["tagged".into()], Val::Variable("missing".into())),
        (
            Vec::new(),
            Val::list(vec![Spanned::synthetic(Val::Variable("missing".into()))]),
        ),
    ] {
        wire.rows = vec![Row::Env(vec![(
            "open".into(),
            binding(Value::Closure {
                tags,
                val,
                env: None,
            }),
        )])];
        let mut path = binding_path(0, 0);
        path.push(DataStep::Payload("Closure".into()));
        assert_eq!(
            refused(&encoded(&wire)),
            DecodeFailure {
                path,
                cause: Box::new(DecodeCause::OpenClosure("missing".into()))
            }
        );
    }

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
fn malformed_environment_rows_are_structural_failures_at_the_row_payload() {
    use crate::fact::{JsonShape, JsonShapeFailure};

    let mut json: serde_json::Value = serde_json::from_slice(&encoded(&raw()).0).unwrap();
    json["rows"] = serde_json::json!([{"Env": null}]);
    let failure = refused(&Marshalled(serde_json::to_vec(&json).unwrap().into()));
    assert_eq!(
        failure,
        DecodeFailure {
            path: vec![
                DataStep::Field("rows".into()),
                DataStep::Index(0usize.into()),
                DataStep::Payload("Env".into())
            ],
            cause: Box::new(DecodeCause::JsonShape(JsonShapeFailure {
                expected: vec![JsonShape::Array],
                found: JsonShape::Null
            })),
        }
    );
}

#[test]
fn a_caught_failure_crosses_as_closed_record_data_including_under_err() {
    let mut parent = crate::test_helper::core_shell();
    let await_builtin = builtin(&parent, "await");
    let caught = error(apply(
        &mut parent,
        &await_builtin,
        vec![ValClos::withheld("ancestor worker")],
    ));
    let fact = caught.fact(&parent);
    let record = ValClos::from_datum(fact.record());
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
    assert!(sent.parts().1.is_empty(), "a record is closed syntax");
    assert_eq!(sent, &record);
    let outcome = child.env.get("outcome").unwrap();
    let (tags, payload) = VClosRef::from(outcome).peel_variants();
    assert_eq!(tags.iter().map(AsRef::as_ref).collect::<Vec<_>>(), ["err"]);
    assert_eq!(payload.into_owned(), record);
}

#[test]
fn builtin_delta_is_skipped_by_serde_in_both_directions() {
    let comp: Comp = Spanned::synthetic(CompKind::Builtin {
        builtin: "%builtin".into(),
        args: vec!["%arg0".into()].into_boxed_slice(),
    });
    assert!(serde_json::to_vec(&comp).is_err());
    let bytes = br#"{"span":null,"item":{"Builtin":{"builtin":"%builtin","args":["%arg0"]}}}"#;
    assert!(serde_json::from_slice::<Comp>(bytes).is_err());
    let document = JsonDocument::parse(bytes).unwrap();
    let failure = decode_structural::<Comp>(document.root()).unwrap_err();
    assert_eq!(failure.path, [DataStep::Field("item".into())]);
    assert!(
        matches!(*failure.cause, DecodeCause::UnknownTag(ref unknown) if unknown.tag == "Builtin")
    );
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
