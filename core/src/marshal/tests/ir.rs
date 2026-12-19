use crate::fact::{DecodeCause, DecodeFailure, Projection, ProtocolData, ProtocolFailure, Reason};
use crate::ir::{
    CaseArm, CommandName, CommandWord, Comp, CompKind, Exec, Fields, Key, MapEntryV, Mentions,
    Module, Node, Phrase, Prim, Toplevel, Val, ValListElem,
};
use crate::marshal::{self, Marshalled};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{Binding, Env, Value, View};
use crate::source::{FileId, SourceFile, SourceOrigin, Span, Spanned};
use crate::syntax::{
    ArithOp, BinaryOp, NESTING_DEPTH_LIMIT, Pattern, Redirects, StderrTarget, StdinSource,
    WriteMode,
};
use crate::ty::{Binders, CompTy, RawGraph, RawSite, Scheme, Site, Ty, UnitId, ValIx, ValShape};
use serde_json::{Value as Json, json};
use std::sync::Arc;

fn field(name: &str) -> Projection {
    Projection::Field(name.into())
}

fn payload(name: &str) -> Projection {
    Projection::Payload(name.into())
}

fn index(n: usize) -> Projection {
    Projection::Index(n.into())
}

/// A valid two-field record whose pair array can be reversed in JSON to trigger
/// `DecodeCause::UnorderedField("a")` at any IR value position.
fn probe() -> Val {
    Val::Record(Node::new(Fields::from([
        ("a".into(), Spanned::synthetic(Val::Unit)),
        ("b".into(), Spanned::synthetic(Val::Unit)),
    ])))
}

fn comp(item: CompKind) -> Arc<Comp> {
    Arc::new(Spanned::synthetic(item))
}

fn ret(value: Val) -> Arc<Comp> {
    comp(CompKind::Return(value))
}

fn exec(redirects: Redirects<Val>) -> Exec {
    Exec {
        head: CommandWord::External(CommandName::Path("/bin/echo".into())),
        argv: Vec::new().into(),
        redirects,
        site: None,
    }
}

fn module(phrases: Vec<Spanned<Phrase>>) -> Arc<Module> {
    Arc::new(Module {
        top: Toplevel {
            phrases,
            admits: Vec::new(),
        },
        origin: SourceOrigin::named("<linked-ir>"),
    })
}

fn closed() -> Arc<Scheme> {
    Binders::close(|_| Ty::unit())
}

fn definition() -> Spanned<Phrase> {
    Spanned::synthetic(Phrase::Define {
        pattern: Arc::new(Pattern::Name("probe".into())),
        comp: ret(probe()),
        schemes: vec![("probe".into(), closed())],
    })
}

fn envelope(body: &Comp) -> Json {
    let parent = crate::test_helper::core_shell().marshal(&SpawnGrant::Inherit);
    let mut document: Json = serde_json::from_slice(&parent.0).unwrap();
    document["rows"] = json!([{"Env": [["ir", {
        "value": {"tags": [], "foot": {"Thunk": {"comp": body, "env": null}}},
        "scheme": null
    }]]}]);
    document["env"] = json!(0);
    document
}

fn comp_path() -> Vec<Projection> {
    vec![
        field("rows"),
        index(0),
        payload("Env"),
        index(0),
        index(1),
        field("value"),
        field("foot"),
        payload("Thunk"),
        field("comp"),
    ]
}

fn target_mut<'a>(document: &'a mut Json, path: &[Projection]) -> &'a mut Json {
    path.iter()
        .fold(document, |value, projection| match projection {
            Projection::Field(name) | Projection::Payload(name) => value.get_mut(name).unwrap(),
            Projection::Index(n) => value.get_mut(usize::try_from(n.to_u64()).unwrap()).unwrap(),
        })
}

fn replace(document: &mut Json, path: &[Projection], value: Json) {
    *target_mut(document, path) = value;
}

fn refused(document: &Json) -> DecodeFailure {
    let parent = Marshalled(serde_json::to_vec(document).unwrap().into());
    let Err(error) = marshal::read(&crate::test_helper::core_runtime(), &parent) else {
        panic!("malformed IR must be refused by the full reader")
    };
    let Reason::Protocol(protocol) = error.reason else {
        panic!("IR admission must return a protocol failure")
    };
    let ProtocolFailure::Decode {
        kind,
        operation,
        cause,
    } = *protocol
    else {
        panic!("IR admission must have exactly one protocol decode wrapper")
    };
    assert_eq!(kind, ProtocolData::Parent);
    assert_eq!(operation, "child");
    cause
}

fn refuses_comp_probe(item: CompKind, inside: Vec<Projection>) {
    let body = comp(item);
    let mut document = envelope(&body);
    assert_eq!(round_trip(body.clone()), body);
    let mut path = comp_path();
    path.push(field("item"));
    path.extend(inside);
    path.push(payload("Record"));
    target_mut(&mut document, &path)
        .as_array_mut()
        .unwrap()
        .reverse();
    path.extend([index(1), index(0)]);
    assert_eq!(
        refused(&document),
        DecodeFailure {
            path,
            cause: Box::new(DecodeCause::UnorderedField("a".into())),
        }
    );
}

fn refuses_val_probe(value: Val, inside: Vec<Projection>) {
    let mut path = vec![payload("Return")];
    path.extend(inside);
    refuses_comp_probe(CompKind::Return(value), path);
}

fn thunk_comp(value: &Value) -> &Arc<Comp> {
    let View::Thunk { comp, .. } = value.view() else {
        panic!("expected a thunk");
    };
    comp
}

#[test]
fn malformed_record_probes_are_typed_refusals_at_complete_value_paths() {
    refuses_val_probe(probe(), Vec::new());
    for (value, path) in [
        (
            Val::List(Box::new([Spanned::synthetic(probe())])),
            vec![payload("List"), index(0), field("item")],
        ),
        (
            Val::Record(Node::new(Fields::from([(
                "x".into(),
                Spanned::synthetic(probe()),
            )]))),
            vec![payload("Record"), index(0), index(1), field("item")],
        ),
        (
            Val::Map(Node::new(Fields::from([(
                "x".into(),
                Spanned::synthetic(probe()),
            )]))),
            vec![payload("Map"), index(0), index(1), field("item")],
        ),
        (
            Val::thunk(ret(probe())),
            vec![payload("Thunk"), field("item"), payload("Return")],
        ),
        (
            Val::Variant {
                label: "nested".into(),
                payload: Box::new(Val::List(Box::new([Spanned::synthetic(Val::Map(
                    Node::new(Fields::from([("x".into(), Spanned::synthetic(probe()))])),
                ))]))),
            },
            vec![
                payload("Variant"),
                field("payload"),
                payload("List"),
                index(0),
                field("item"),
                payload("Map"),
                index(0),
                index(1),
                field("item"),
            ],
        ),
    ] {
        refuses_val_probe(value, path);
    }
}

#[test]
fn computation_fields_admit_nested_probes_before_constructing_a_closure() {
    let p = || Spanned::synthetic(probe());
    let unit = || ret(Val::Unit);
    let cases = vec![
        (CompKind::Return(probe()), vec![payload("Return")]),
        (CompKind::Force(probe()), vec![payload("Force")]),
        (
            CompKind::Lam {
                param: "x".into(),
                body: ret(probe()),
            },
            vec![
                payload("Lam"),
                field("body"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::Bind {
                comp: ret(probe()),
                pattern: Arc::new(Pattern::Name("x".into())),
                rest: unit(),
            },
            vec![
                payload("Bind"),
                field("comp"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::Bind {
                comp: unit(),
                pattern: Arc::new(Pattern::Name("x".into())),
                rest: ret(probe()),
            },
            vec![
                payload("Bind"),
                field("rest"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::Seq {
                first: ret(probe()),
                rest: unit(),
            },
            vec![
                payload("Seq"),
                field("first"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::Seq {
                first: unit(),
                rest: ret(probe()),
            },
            vec![
                payload("Seq"),
                field("rest"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::App {
                head: ret(probe()),
                args: Box::new([]),
            },
            vec![
                payload("App"),
                field("head"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::App {
                head: unit(),
                args: Box::new([p()]),
            },
            vec![payload("App"), field("args"), index(0), field("item")],
        ),
        (
            CompKind::Capture(ret(probe())),
            vec![payload("Capture"), field("item"), payload("Return")],
        ),
        (
            CompKind::Pipeline {
                stages: vec![unit(), ret(probe())],
            },
            vec![
                payload("Pipeline"),
                field("stages"),
                index(1),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::Rec {
                group: Node::new(
                    vec![("a".into(), unit()), ("b".into(), ret(probe()))].into_boxed_slice(),
                ),
                index: 0,
            },
            vec![
                payload("Rec"),
                field("group"),
                index(1),
                index(1),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::If {
                cond: p(),
                then: unit(),
                else_: unit(),
            },
            vec![payload("If"), field("cond"), field("item")],
        ),
        (
            CompKind::If {
                cond: Spanned::synthetic(Val::Unit),
                then: ret(probe()),
                else_: unit(),
            },
            vec![
                payload("If"),
                field("then"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::If {
                cond: Spanned::synthetic(Val::Unit),
                then: unit(),
                else_: ret(probe()),
            },
            vec![
                payload("If"),
                field("else_"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::Case {
                scrutinee: p(),
                arms: Vec::new(),
            },
            vec![payload("Case"), field("scrutinee"), field("item")],
        ),
        (
            CompKind::Case {
                scrutinee: Spanned::synthetic(Val::Unit),
                arms: vec![CaseArm {
                    tag: Spanned::synthetic("a".into()),
                    body: ret(probe()),
                }],
            },
            vec![
                payload("Case"),
                field("arms"),
                index(0),
                field("body"),
                field("item"),
                payload("Return"),
            ],
        ),
        (
            CompKind::Try {
                body: probe(),
                handler: Val::Unit,
            },
            vec![payload("Try"), field("body")],
        ),
        (
            CompKind::Try {
                body: Val::Unit,
                handler: probe(),
            },
            vec![payload("Try"), field("handler")],
        ),
        (
            CompKind::Guard {
                acquire: probe(),
                body: Val::Unit,
                release: Val::Unit,
            },
            vec![payload("Guard"), field("acquire")],
        ),
        (
            CompKind::Guard {
                acquire: Val::Unit,
                body: probe(),
                release: Val::Unit,
            },
            vec![payload("Guard"), field("body")],
        ),
        (
            CompKind::Guard {
                acquire: Val::Unit,
                body: Val::Unit,
                release: probe(),
            },
            vec![payload("Guard"), field("release")],
        ),
        (
            CompKind::Within {
                opts: Node::new(Fields::from([("a".into(), p())])),
                body: Val::Unit,
            },
            vec![
                payload("Within"),
                field("opts"),
                index(0),
                index(1),
                field("item"),
            ],
        ),
        (
            CompKind::Within {
                opts: Node::new(Fields::new()),
                body: probe(),
            },
            vec![payload("Within"), field("body")],
        ),
        (
            CompKind::Grant {
                caps: Node::new(Fields::from([("a".into(), p())])),
                body: Val::Unit,
            },
            vec![
                payload("Grant"),
                field("caps"),
                index(0),
                index(1),
                field("item"),
            ],
        ),
        (
            CompKind::Grant {
                caps: Node::new(Fields::new()),
                body: probe(),
            },
            vec![payload("Grant"), field("body")],
        ),
        (
            CompKind::Spawn {
                title: Some(p()),
                body: Val::Unit,
            },
            vec![payload("Spawn"), field("title"), field("item")],
        ),
        (
            CompKind::Spawn {
                title: None,
                body: probe(),
            },
            vec![payload("Spawn"), field("body")],
        ),
        (
            CompKind::Audit { body: probe() },
            vec![payload("Audit"), field("body")],
        ),
        (
            CompKind::Gather { body: probe() },
            vec![payload("Gather"), field("body")],
        ),
        (
            CompKind::Redirect {
                body: ret(probe()),
                redirects: Redirects::default(),
            },
            vec![
                payload("Redirect"),
                field("body"),
                field("item"),
                payload("Return"),
            ],
        ),
    ];
    for (item, path) in cases {
        refuses_comp_probe(item, path);
    }
}

#[test]
fn primitives_keep_enum_payloads_and_real_operand_indices_in_refusal_paths() {
    let p = || Spanned::synthetic(probe());
    let cases = vec![
        (
            Prim::Binary(BinaryOp::Arith(ArithOp::Add), probe(), Val::Unit),
            vec![payload("Binary"), index(1)],
        ),
        (
            Prim::Binary(BinaryOp::Arith(ArithOp::Add), Val::Unit, probe()),
            vec![payload("Binary"), index(2)],
        ),
        (Prim::Negate(probe()), vec![payload("Negate")]),
        (Prim::Not(probe()), vec![payload("Not")]),
        (Prim::Render(probe()), vec![payload("Render")]),
        (Prim::Decode(probe()), vec![payload("Decode")]),
        (
            Prim::Concat(Box::new([Val::Unit, probe()])),
            vec![payload("Concat"), index(1)],
        ),
        (
            Prim::Index {
                target: probe(),
                key: Spanned::synthetic(Key::Position(0)),
            },
            vec![payload("Index"), field("target")],
        ),
        (
            Prim::Index {
                target: Val::Unit,
                key: Spanned::synthetic(Key::Data(probe())),
            },
            vec![
                payload("Index"),
                field("key"),
                field("item"),
                payload("Data"),
            ],
        ),
        (
            Prim::Update {
                base: p(),
                fields: Box::new([]),
            },
            vec![payload("Update"), field("base"), field("item")],
        ),
        (
            Prim::Update {
                base: Spanned::synthetic(Val::Unit),
                fields: Box::new([("a".into(), p())]),
            },
            vec![
                payload("Update"),
                field("fields"),
                index(0),
                index(1),
                field("item"),
            ],
        ),
        (
            Prim::List(Box::new([ValListElem::Single(p())])),
            vec![payload("List"), index(0), payload("Single"), field("item")],
        ),
        (
            Prim::List(Box::new([ValListElem::Spread(p())])),
            vec![payload("List"), index(0), payload("Spread"), field("item")],
        ),
        (
            Prim::Map(Box::new([MapEntryV::Entry(
                p(),
                Spanned::synthetic(Val::Unit),
            )])),
            vec![
                payload("Map"),
                index(0),
                payload("Entry"),
                index(0),
                field("item"),
            ],
        ),
        (
            Prim::Map(Box::new([MapEntryV::Entry(
                Spanned::synthetic(Val::Unit),
                p(),
            )])),
            vec![
                payload("Map"),
                index(0),
                payload("Entry"),
                index(1),
                field("item"),
            ],
        ),
        (
            Prim::Map(Box::new([MapEntryV::Spread(p())])),
            vec![payload("Map"), index(0), payload("Spread"), field("item")],
        ),
    ];
    for (prim, inside) in cases {
        let mut path = vec![payload("Prim")];
        path.extend(inside);
        refuses_comp_probe(CompKind::Prim(prim), path);
    }
    for (slot, tag) in [
        (ValListElem::Single(p()), "Single"),
        (ValListElem::Spread(p()), "Spread"),
    ] {
        let mut call = exec(Redirects::default());
        call.argv = vec![slot].into();
        refuses_comp_probe(
            CompKind::Exec(call),
            vec![
                payload("Exec"),
                field("argv"),
                index(0),
                payload(tag),
                field("item"),
            ],
        );
    }
}

#[test]
fn redirects_admit_both_owners_and_preserve_nested_enum_tuple_paths() {
    let cases = [
        (
            Redirects {
                stdin: Some(StdinSource::File(probe())),
                ..Redirects::default()
            },
            vec![field("stdin"), payload("File")],
        ),
        (
            Redirects {
                stdin: Some(StdinSource::Here(probe())),
                ..Redirects::default()
            },
            vec![field("stdin"), payload("Here")],
        ),
        (
            Redirects {
                stdout: Some((WriteMode::Write, probe())),
                ..Redirects::default()
            },
            vec![field("stdout"), index(1)],
        ),
        (
            Redirects {
                stderr: Some(StderrTarget::File(WriteMode::Append, probe())),
                ..Redirects::default()
            },
            vec![field("stderr"), payload("File"), index(1)],
        ),
    ];
    for (redirects, inside) in cases {
        for (tag, item) in [
            ("Exec", CompKind::Exec(exec(redirects.clone()))),
            (
                "Redirect",
                CompKind::Redirect {
                    body: ret(Val::Unit),
                    redirects,
                },
            ),
        ] {
            let mut path = vec![payload(tag), field("redirects")];
            path.extend(inside.clone());
            refuses_comp_probe(item, path);
        }
    }
}

fn use_path() -> Vec<Projection> {
    vec![
        payload("Use"),
        field("top"),
        field("phrases"),
        index(0),
        field("item"),
    ]
}

#[test]
fn malformed_schemes_in_linked_and_recursively_linked_modules_are_typed_refusals() {
    for scheme in super::malformed_schemes() {
        let expected = Scheme::new(scheme.clone()).unwrap_err();
        for nested in [false, true] {
            let linked = comp(CompKind::Use(module(vec![definition()])));
            let body = if nested {
                comp(CompKind::Use(module(vec![Spanned::synthetic(
                    Phrase::Run(linked),
                )])))
            } else {
                linked
            };
            let mut path = comp_path();
            path.push(field("item"));
            path.extend(use_path());
            if nested {
                path.extend([
                    payload("Run"),
                    field("item"),
                    payload("Use"),
                    field("top"),
                    field("phrases"),
                    index(0),
                    field("item"),
                ]);
            }
            path.extend([payload("Define"), field("schemes"), index(0), index(1)]);
            let mut document = envelope(&body);
            replace(&mut document, &path, serde_json::to_value(&scheme).unwrap());
            let mut expected = expected.clone();
            expected.path = path.into_iter().chain(expected.path).collect();
            assert_eq!(refused(&document), expected);
        }
    }
}

#[test]
fn malformed_sites_at_a_call_and_among_admits_are_typed_refusals() {
    let unit = UnitId::fresh();
    let site = Arc::new(
        Site::new(RawSite {
            graph: RawGraph {
                vals: vec![crate::ty::Node {
                    shape: ValShape::Bytes,
                    witness: None,
                }],
                comps: Vec::new(),
                root: ValIx(0),
            },
            unit,
        })
        .unwrap(),
    );
    let mut call = exec(Redirects::default());
    call.site = Some(Arc::clone(&site));
    let linked = Arc::new(Module {
        top: Toplevel {
            phrases: vec![Spanned::synthetic(Phrase::Run(comp(CompKind::Exec(call))))],
            admits: vec![("stored".into(), site)],
        },
        origin: SourceOrigin::named("<sites>"),
    });
    let body = comp(CompKind::Use(linked));
    let top = || {
        let mut path = comp_path();
        path.extend([field("item"), payload("Use"), field("top")]);
        path
    };
    let mut at_call = top();
    at_call.extend([
        field("phrases"),
        index(0),
        field("item"),
        payload("Run"),
        field("item"),
        payload("Exec"),
        field("site"),
    ]);
    let mut among_admits = top();
    among_admits.extend([field("admits"), index(0), index(1)]);
    for graph in super::malformed_schemes() {
        let raw = RawSite { graph, unit };
        let expected = Site::new(raw.clone()).unwrap_err();
        for path in [&at_call, &among_admits] {
            let mut document = envelope(&body);
            replace(&mut document, path, serde_json::to_value(&raw).unwrap());
            let mut expected = expected.clone();
            expected.path = path.iter().cloned().chain(expected.path).collect();
            assert_eq!(refused(&document), expected);
        }
    }
}

#[test]
fn linked_module_definition_and_nested_run_bodies_admit_probes_recursively() {
    let mut path = use_path();
    path.extend([
        payload("Define"),
        field("comp"),
        field("item"),
        payload("Return"),
    ]);
    refuses_comp_probe(CompKind::Use(module(vec![definition()])), path);

    let inner = comp(CompKind::Use(module(vec![Spanned::synthetic(
        Phrase::Run(ret(probe())),
    )])));
    let mut path = use_path();
    path.extend([
        payload("Run"),
        field("item"),
        payload("Use"),
        field("top"),
        field("phrases"),
        index(0),
        field("item"),
        payload("Run"),
        field("item"),
        payload("Return"),
    ]);
    refuses_comp_probe(
        CompKind::Use(module(vec![Spanned::synthetic(Phrase::Run(inner))])),
        path,
    );
}

fn round_trip(body: Arc<Comp>) -> Arc<Comp> {
    let mut names = Vec::new();
    body.mentions(&mut names);
    names.sort_unstable();
    names.dedup();
    let env = Env::from_bindings(
        names
            .into_iter()
            .map(|name| {
                (
                    name.clone(),
                    Binding {
                        value: Value::UNIT,
                        scheme: None,
                    },
                )
            })
            .collect(),
    )
    .unwrap();
    let mut shell = crate::test_helper::core_shell();
    shell.set_var("ir".into(), Value::thunk(body, &env), closed());
    let parent = shell.marshal(&SpawnGrant::Inherit);
    let (image, grant) = marshal::read(&shell.session.runtime, &parent).unwrap();
    assert!(matches!(grant, SpawnGrant::Inherit));
    let binding = image.env.binding("ir").unwrap();
    assert_eq!(binding.scheme, Some(closed()));
    Arc::clone(thunk_comp(&binding.value))
}

#[test]
fn every_serializable_ir_form_survives_runtime_write_raw_decode_and_admission() {
    for body in crate::ir::test_comps() {
        assert_eq!(round_trip(body.clone()), body);
    }
}

#[test]
fn closed_schemes_spans_sites_units_origins_and_module_admits_survive() {
    let span = Span::new(FileId(73), 11, 29);
    let graph = RawGraph {
        vals: vec![crate::ty::Node {
            shape: ValShape::Bytes,
            witness: Some(span),
        }],
        comps: Vec::new(),
        root: ValIx(0),
    };
    let site = Arc::new(Site {
        graph: Scheme::new(graph).unwrap(),
        unit: UnitId::fresh(),
    });
    let mut call = exec(Redirects {
        stdin: Some(StdinSource::Here(probe())),
        stdout: Some((WriteMode::Stream, probe())),
        stderr: Some(StderrTarget::Stdout),
    });
    call.argv = vec![ValListElem::Single(Spanned::new(span, probe()))].into();
    call.site = Some(site.clone());
    let linked = Arc::new(Module {
        top: Toplevel {
            phrases: vec![
                Spanned::new(
                    span,
                    Phrase::Define {
                        pattern: Arc::new(Pattern::Name("probe".into())),
                        comp: Arc::new(Spanned::new(
                            span,
                            CompKind::Return(Val::Record(Node::new(Fields::from([(
                                "payload".into(),
                                Spanned::new(span, probe()),
                            )])))),
                        )),
                        schemes: vec![("probe".into(), closed())],
                    },
                ),
                Spanned::new(
                    span,
                    Phrase::Run(Arc::new(Spanned::new(span, CompKind::Exec(call)))),
                ),
                Spanned::new(
                    span,
                    Phrase::Run(comp(CompKind::Use(module(vec![definition()])))),
                ),
            ],
            admits: vec![("stored".into(), site)],
        },
        origin: SourceOrigin::File(SourceFile::new("/linked/module.ral").unwrap()),
    });
    let before = Arc::new(Spanned::new(span, CompKind::Use(linked)));
    assert_eq!(round_trip(before.clone()), before);
}

#[test]
fn cyclic_and_shared_schemes_and_sites_survive() {
    // `[a: μα. [{Returns α}], b: μα. [{Returns α}]]`, both fields one node.
    let graph = || {
        let node = |shape| crate::ty::Node {
            shape,
            witness: None,
        };
        let record = ValShape::Record(crate::ty::Fields {
            labels: vec![("a".into(), ValIx(1)), ("b".into(), ValIx(1))],
            tail: crate::ty::Tail::Closed,
        });
        Scheme::new(RawGraph {
            vals: vec![
                node(record),
                node(ValShape::List(ValIx(2))),
                node(ValShape::Thunk(crate::ty::CompIx(0))),
            ],
            comps: vec![crate::ty::Node {
                shape: crate::ty::CompShape::Return(crate::ty::GradeShape::Value, ValIx(1)),
                witness: None,
            }],
            root: ValIx(0),
        })
        .unwrap()
    };
    let site = Arc::new(Site {
        graph: graph(),
        unit: UnitId::fresh(),
    });
    let mut call = exec(Redirects::default());
    call.site = Some(site.clone());
    let linked = Arc::new(Module {
        top: Toplevel {
            phrases: vec![
                Spanned::synthetic(Phrase::Define {
                    pattern: Arc::new(Pattern::Name("probe".into())),
                    comp: ret(probe()),
                    schemes: vec![("probe".into(), Arc::new(graph()))],
                }),
                Spanned::synthetic(Phrase::Run(comp(CompKind::Exec(call)))),
            ],
            admits: vec![("stored".into(), site)],
        },
        origin: SourceOrigin::named("<cyclic>"),
    });
    let before = comp(CompKind::Use(linked));
    assert_eq!(round_trip(before.clone()), before);
}

#[test]
fn recursive_ir_admission_grows_its_json_stack_at_bounded_depth() {
    // Raw IR drop is still recursive; this is not an arbitrary-depth drop test.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let mut body = ret(probe());
            for _ in 0..512 {
                body = comp(CompKind::Capture(body));
            }
            let mut shell = crate::test_helper::core_shell();
            shell.set_var(
                "ir".into(),
                Value::thunk(body, &Env::EMPTY),
                Binders::close(|_| Ty::thunk(CompTy::pure(Ty::unit()))),
            );
            let parent = shell.marshal(&SpawnGrant::Inherit);
            // Leave room for bounded raw-IR drop, independently of admission's guard.
            let (image, _) = stacker::grow(2 * 1024 * 1024, || {
                marshal::read(&shell.session.runtime, &parent).unwrap()
            });
            let mut after = thunk_comp(image.env.get("ir").unwrap()).as_ref();
            let mut depth = 0;
            while let CompKind::Capture(inner) = &after.item {
                depth += 1;
                after = inner;
            }
            assert_eq!(depth, 512);
            assert_eq!(after, ret(probe()).as_ref());
        })
        .unwrap()
        .join()
        .expect("bounded IR admission grows its stack and drops on an adequate stack");
}

#[test]
fn syntactic_value_nesting_is_bounded_at_the_parser_limit() {
    fn nested_variant(depth: usize) -> Val {
        (0..depth).fold(Val::Unit, |payload, _| Val::Variant {
            label: "a".into(),
            payload: Box::new(payload),
        })
    }
    fn nested_list(depth: usize) -> Val {
        (0..depth).fold(Val::Unit, |elem, _| {
            Val::List(Box::new([Spanned::synthetic(elem)]))
        })
    }
    fn nested_record(depth: usize) -> Val {
        (0..depth).fold(Val::Unit, |elem, _| {
            Val::Record(Node::new(Fields::from([(
                "x".into(),
                Spanned::synthetic(elem),
            )])))
        })
    }
    fn nested_map(depth: usize) -> Val {
        (0..depth).fold(Val::Unit, |elem, _| {
            Val::Map(Node::new(Fields::from([(
                "x".into(),
                Spanned::synthetic(elem),
            )])))
        })
    }

    type ValAt = fn(usize) -> Val;
    let cases: [(ValAt, Vec<Projection>, Projection); 4] = [
        (
            nested_variant,
            vec![payload("Variant"), field("payload")],
            payload("Variant"),
        ),
        (
            nested_list,
            vec![payload("List"), index(0), field("item")],
            payload("List"),
        ),
        (
            nested_record,
            vec![payload("Record"), index(0), index(1), field("item")],
            payload("Record"),
        ),
        (
            nested_map,
            vec![payload("Map"), index(0), index(1), field("item")],
            payload("Map"),
        ),
    ];
    for (build, projections, leaf) in cases {
        let at_limit = ret(build(NESTING_DEPTH_LIMIT));
        assert_eq!(round_trip(at_limit.clone()), at_limit);

        let too_deep = ret(build(NESTING_DEPTH_LIMIT + 1));
        let mut path = comp_path();
        path.extend([field("item"), payload("Return")]);
        for _ in 0..NESTING_DEPTH_LIMIT {
            path.extend(projections.iter().cloned());
        }
        path.push(leaf);
        assert_eq!(
            refused(&envelope(&too_deep)),
            DecodeFailure {
                path,
                cause: Box::new(DecodeCause::TooDeep(NESTING_DEPTH_LIMIT.into())),
            }
        );
    }

    // A nested thunk resets the syntactic value depth for its own body.
    let inside_thunk = |inner_depth| {
        (0..NESTING_DEPTH_LIMIT).fold(Val::thunk(ret(nested_variant(inner_depth))), |elem, _| {
            Val::List(Box::new([Spanned::synthetic(elem)]))
        })
    };
    let at_limit = ret(inside_thunk(NESTING_DEPTH_LIMIT));
    assert_eq!(round_trip(at_limit.clone()), at_limit);

    let too_deep = ret(inside_thunk(NESTING_DEPTH_LIMIT + 1));
    let mut path = comp_path();
    path.extend([field("item"), payload("Return")]);
    for _ in 0..NESTING_DEPTH_LIMIT {
        path.extend([payload("List"), index(0), field("item")]);
    }
    path.extend([payload("Thunk"), field("item"), payload("Return")]);
    for _ in 0..NESTING_DEPTH_LIMIT {
        path.extend([payload("Variant"), field("payload")]);
    }
    path.push(payload("Variant"));
    assert_eq!(
        refused(&envelope(&too_deep)),
        DecodeFailure {
            path,
            cause: Box::new(DecodeCause::TooDeep(NESTING_DEPTH_LIMIT.into())),
        }
    );
}
