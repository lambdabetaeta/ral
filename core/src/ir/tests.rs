use super::*;
use crate::path::{Abbrev, Base};
use crate::syntax::{ArithOp, BinaryOp, Redirects, StderrTarget, StdinSource, WriteMode};

#[test]
fn synthetic_names_are_outside_the_identifier_alphabet() {
    let name = synthetic("eta", 1);
    assert!(is_synthetic(&name));
    assert!(!crate::syntax::lexer::is_ident(&name));
    assert!(!is_synthetic("_variant"));
}

fn var(name: &str) -> Val {
    Val::Variable(name.into())
}

fn svar(name: &str) -> Spanned<Val> {
    Spanned::synthetic(var(name))
}

fn comp(item: CompKind) -> Arc<Comp> {
    Arc::new(Spanned::synthetic(item))
}

fn ret(name: &str) -> Arc<Comp> {
    comp(CompKind::Return(var(name)))
}

fn exec(head: CommandWord, argv: Vec<ValListElem>, redirects: Redirects<Val>) -> CompKind {
    CompKind::Exec(Exec {
        head,
        argv: argv.into(),
        redirects,
        site: None,
    })
}

/// A module that defines `x` and runs `phrase`.
fn module(phrase: Arc<Comp>) -> Module {
    let define = Phrase::Define {
        pattern: Arc::new(Pattern::Name("x".into())),
        comp: ret("module_definition"),
        schemes: vec![(
            "x".into(),
            crate::ty::Binders::close(|_| crate::ty::Ty::unit()),
        )],
    };
    Module {
        top: Toplevel {
            phrases: vec![
                Spanned::synthetic(define),
                Spanned::synthetic(Phrase::Run(phrase)),
            ],
            admits: vec![],
        },
        origin: SourceOrigin::named("linked module"),
    }
}

/// Every IR form, with a value in each place that takes one: `r_*` labels a
/// reference, `*_bound` a mere binder, `module_*` a linked module's own.
pub(crate) fn every_variant() -> Vec<Arc<Comp>> {
    let bare = |name: &str| CommandName::Bare(name.into());
    let fields = |entries: Vec<(&str, Spanned<Val>)>| {
        FieldsNode::from_entries(entries.into_iter().map(|(key, value)| (key.into(), value)))
    };
    let scalars = [
        Val::Unit,
        Val::String("s".into()),
        Val::Int(1),
        Val::Float(Finite::new(1.0).expect("finite")),
        Val::Bool(true),
    ];
    let label = || Name::from("lbl");
    let index = |key| Prim::Index {
        target: var("r_index_target"),
        key: Spanned::synthetic(key),
    };
    let prims = [
        Prim::Binary(
            BinaryOp::Arith(ArithOp::Add),
            var("r_binary_a"),
            var("r_binary_b"),
        ),
        Prim::Negate(var("r_negate")),
        Prim::Not(var("r_not")),
        Prim::Render(var("r_render")),
        Prim::Decode(var("r_decode")),
        Prim::Concat([var("r_concat_a"), var("r_concat_b")].into()),
        index(Key::Data(var("r_index_key"))),
        index(Key::Label("lbl".into())),
        index(Key::Position(0)),
        Prim::List(
            [
                ValListElem::Single(svar("r_list_single")),
                ValListElem::Spread(svar("r_list_spread")),
            ]
            .into(),
        ),
        Prim::Update {
            base: svar("r_update_base"),
            fields: [(label(), svar("r_update_field"))].into(),
        },
        Prim::Map(
            [
                MapEntryV::Entry(svar("r_map_key"), svar("r_map_value")),
                MapEntryV::Spread(svar("r_map_spread")),
            ]
            .into(),
        ),
    ];
    let vals = [
        Val::list(
            scalars
                .map(Spanned::synthetic)
                .into_iter()
                .chain([svar("r_val_list")]),
        ),
        Val::record([(label(), svar("r_val_record"))]),
        Val::map([(label(), svar("r_val_map"))]),
        Val::Variant {
            label: label(),
            payload: Box::new(var("r_val_variant")),
        },
        Val::thunk(ret("r_val_thunk")),
        var("r_return"),
    ];
    let kinds = [
        CompKind::Force(var("r_force")),
        CompKind::Lam {
            param: "param_bound".into(),
            body: ret("r_lam"),
        },
        CompKind::Bind {
            comp: ret("r_bind_comp"),
            pattern: Arc::new(Pattern::List {
                elems: vec![Pattern::Name("elem_bound".into())],
                rest: Some("rest_bound".into()),
            }),
            rest: ret("r_bind_rest"),
        },
        CompKind::Seq {
            first: ret("r_seq_first"),
            rest: ret("r_seq_rest"),
        },
        CompKind::App {
            head: ret("r_app_head"),
            args: [svar("r_app_arg"), svar("r_app_arg_second")].into(),
        },
        exec(
            CommandWord::Name(bare("r_exec_name")),
            vec![
                ValListElem::Single(svar("r_exec_arg")),
                ValListElem::Spread(svar("r_exec_spread")),
            ],
            Redirects {
                stdin: Some(StdinSource::File(var("r_exec_stdin"))),
                stdout: Some((WriteMode::Write, var("r_exec_stdout"))),
                stderr: Some(StderrTarget::Stdout),
            },
        ),
        exec(
            CommandWord::External(bare("r_exec_external")),
            vec![],
            Redirects::default(),
        ),
        CompKind::Pipeline {
            stages: vec![ret("r_stage"), ret("r_stage_second")],
        },
        CompKind::Rec {
            group: Node::new([("member_bound".into(), ret("r_rec_member"))].into()),
            index: 0,
        },
        CompKind::Abbrev(Abbrev {
            base: Base::Home,
            suffix: None,
        }),
        CompKind::If {
            cond: svar("r_if_cond"),
            then: ret("r_if_then"),
            else_: ret("r_if_else"),
        },
        CompKind::Case {
            scrutinee: svar("r_case_scrutinee"),
            arms: vec![CaseArm {
                tag: Spanned::synthetic("some".into()),
                body: ret("r_case_arm"),
            }],
            rest: Some(ret("r_case_rest")),
        },
        CompKind::Try {
            body: Spanned::synthetic(var("r_try_body")),
            handler: Spanned::synthetic(var("r_try_handler")),
        },
        CompKind::Guard {
            acquire: Spanned::synthetic(var("r_guard_acquire")),
            body: Spanned::synthetic(var("r_guard_body")),
            release: Spanned::synthetic(var("r_guard_release")),
        },
        CompKind::Within {
            opts: fields(vec![("dir", svar("r_within_opts"))]),
            body: Spanned::synthetic(var("r_within_body")),
        },
        CompKind::Grant {
            caps: fields(vec![("net", svar("r_grant_caps"))]),
            body: Spanned::synthetic(var("r_grant_body")),
        },
        CompKind::Audit {
            body: Spanned::synthetic(var("r_audit")),
        },
        CompKind::Spawn {
            title: Some(svar("r_spawn_title")),
            body: Spanned::synthetic(var("r_spawn_body")),
        },
        CompKind::Gather {
            body: Spanned::synthetic(var("r_gather")),
        },
        CompKind::Redirect {
            body: ret("r_redirect_body"),
            redirects: Redirects {
                stdin: Some(StdinSource::Here(var("r_redirect_stdin"))),
                stdout: None,
                stderr: Some(StderrTarget::File(
                    WriteMode::Append,
                    var("r_redirect_stderr"),
                )),
            },
        },
        CompKind::Capture(ret("r_capture")),
        CompKind::Use(Arc::new(module(ret("module_reference")))),
    ];
    (kinds.into_iter())
        .chain(vals.map(CompKind::Return))
        .chain(prims.map(CompKind::Prim))
        .map(comp)
        .collect()
}

#[test]
fn every_form_survives_the_baked_encoding() {
    for form in &every_variant() {
        let bytes = postcard::to_allocvec(form).unwrap();
        assert_eq!(&postcard::from_bytes::<Arc<Comp>>(&bytes).unwrap(), form);
    }
}

#[test]
fn a_form_mentions_exactly_the_names_it_references() {
    for form in every_variant() {
        let mut found = Vec::new();
        form.mentions(&mut found);
        found.sort_unstable();
        let text = serde_json::to_string(&form).unwrap();
        let mut written: Vec<Name> = (text.split('"'))
            .filter(|word| word.starts_with("r_"))
            .map(Name::from)
            .collect();
        written.sort_unstable();
        assert!(found.into_iter().eq(&written), "{text}");
    }
}

/// A thunk's names are its nested thunks' too, and are found again once decoded.
#[test]
fn occ_is_sorted_distinct_and_includes_nested_nodes() {
    let concat = |parts: Vec<Val>| comp(CompKind::Prim(Prim::Concat(parts.into())));
    let inner = Val::thunk(concat(vec![var("c"), var("a")]));
    let outer = ThunkNode::new(concat(vec![var("b"), var("a"), var("b"), inner]));
    let decoded = serde_json::from_str(&serde_json::to_string(&outer).unwrap()).unwrap();
    for node in [outer, decoded] {
        let occ: Vec<&str> = node.occ().names().map(|n| &**n).collect();
        assert_eq!(occ, ["a", "b", "c"]);
    }
}

#[test]
fn try_map_visits_operands_in_opening_order_and_stops_at_the_first_error() {
    let redirects = |[stdin, stdout, stderr]: [u8; 3]| Redirects {
        stdin: Some(StdinSource::Here(stdin)),
        stdout: Some((WriteMode::Write, stdout)),
        stderr: Some(StderrTarget::File(WriteMode::Append, stderr)),
    };
    let mut seen = Vec::new();
    let doubled = redirects([1, 2, 3]).try_map(|&t| {
        seen.push(t);
        Ok::<_, u8>(t * 2)
    });
    assert_eq!(doubled, Ok(redirects([2, 4, 6])));
    let failed = redirects([1, 2, 3]).try_map(|&t| {
        seen.push(t);
        if t == 2 { Err(t) } else { Ok(t) }
    });
    assert_eq!(failed, Err(2));
    assert_eq!(seen, [1, 2, 3, 1, 2]);
}

#[test]
fn site_map_preserves_every_variant() {
    let mut identity = SiteMap::new(Arc::clone);
    for form in every_variant() {
        assert_eq!(identity.comp(&form), *form);
    }
}

#[test]
fn site_map_replaces_each_site_and_shares_rec_groups() {
    let (placeholder, sealed) = (Site::placeholder(), Site::placeholder());
    let boundary = comp(CompKind::Exec(Exec {
        head: CommandWord::Name(CommandName::Bare("from-json".into())),
        argv: Box::default(),
        redirects: Redirects::default(),
        site: Some(Arc::clone(&placeholder)),
    }));
    let group = GroupNode::new([("f".into(), boundary)].into());
    let projection = comp(CompKind::Rec { group, index: 0 });
    let mut map = SiteMap::new(|site: &Arc<Site>| {
        assert!(Arc::ptr_eq(site, &placeholder));
        Arc::clone(&sealed)
    });
    let [a, b] = [(); 2].map(|()| match map.comp(&projection).item {
        CompKind::Rec { group, .. } => group,
        other => panic!("expected a projection, got {other:?}"),
    });
    assert!(Arc::ptr_eq(&a, &b));
    let CompKind::Exec(Exec { site, .. }) = &a.shape()[0].1.item else {
        panic!("expected a sealed boundary")
    };
    assert!(Arc::ptr_eq(site.as_ref().unwrap(), &sealed));
}
