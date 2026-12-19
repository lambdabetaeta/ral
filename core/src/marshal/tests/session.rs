use super::unexpected_profile;
use crate::authority::grant::freeze::{GrantResolver, PathBase};
use crate::authority::policy::{Grant, Resolved};
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::data::json::{
    self, JsonDocument, JsonFormat, RawDatum, decode_structural, serialize_structural,
};
use crate::fact::{
    Count, DecodeCause, DecodeFailure, Projection, ProtocolData, ProtocolFailure, Reason,
    ReservedVar,
};
use crate::ir::{Comp, CompKind, Module, Phrase, Toplevel, Val};
use crate::marshal::{self, Marshalled, wire};
use crate::shell::boot::BakedPrelude;
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{
    BindingLease, DefaultPolicy, DynamicEnv, Env, FrameKind, HandlerEntry, HandlerFrame, HookName,
    HookSig, Image, Runtime, Shell, Terms, Value, View,
};
use crate::source::{SourceFile, SourceOrigin, Spanned};
use crate::sync::LockExt as _;
use crate::test_helper::{dynamic_env_datum, with_field};
use crate::ty::{Binders, CompTy, Grade, Kind, Ty, closed_record};
use serde_json::json;
use std::sync::Arc;

fn runtime() -> Runtime {
    crate::shell::boot::boot_runtime(
        crate::io::terminal::TerminalState::default(),
        BakedPrelude::runtime(),
        &crate::shell::boot::HostSurface::default(),
    )
    .unwrap()
}

fn run(shell: &mut Shell, source: impl Into<String>) -> Value {
    shell
        .run(crate::protocol::Run::captured(
            source.into(),
            SourceOrigin::named("<marshal-session>"),
        ))
        .expect_ran()
        .into_settled()
        .unwrap()
}

fn thunk_comp(value: &Value) -> &Arc<Comp> {
    let View::Thunk { comp, .. } = value.view() else {
        panic!("expected a block");
    };
    comp
}

fn parent() -> Shell {
    let mut shell = crate::shell::boot::boot_shell(
        crate::io::terminal::TerminalState::default(),
        BakedPrelude::runtime(),
        &crate::shell::boot::HostSurface::default(),
        crate::test_helper::process_cwd(),
    )
    .unwrap();
    run(
        &mut shell,
        "let kept = 7; let blk = { return $kept }; let id = { |x| return $x }",
    );
    shell
        .dynamic_env
        .set_env_var("MARSHAL_DYNAMIC_ENV", "value")
        .unwrap();
    shell.dynamic_env.args = vec!["first".into(), String::new()];
    shell.session.stack_limit = 12_345;
    shell.session.child_limits = crate::process::ChildLimits {
        open_files: Some(128),
        core_bytes: Some(0),
        stack_bytes: Some(8 << 20),
    };
    shell.set_exit_hints(crate::shell::runtime::ExitHints::from_text(
        "false 1 hinted\n",
    ));
    shell.set_scratch("/the/session/scratch");
    shell.arm_binding_lease(BindingLease {
        idle_calls: 3,
        large_binding_bytes: 1 << 20,
    });
    shell.arm_worker_retention(5);
    shell
        .fixings()
        .fix(crate::ty::UnitId::fresh(), 0, crate::ty::Side::Number, "/n")
        .unwrap();
    let block = shell.env.get("blk").unwrap().clone();
    shell.dynamic_env.handlers.push(
        vec![
            HandlerEntry::ral_per_name("named".into(), block.clone()),
            HandlerEntry::ral_per_name("handler".into(), block.clone()),
        ],
        Some(block.clone()),
    );
    shell
        .dynamic_env
        .handlers
        .push_handler(vec![HandlerEntry::ral_per_name(
            "persistent".into(),
            block.clone(),
        )]);
    shell
        .register_hook(
            HookName::session("prompt"),
            block,
            HookSig::Block,
            DefaultPolicy::denied(),
        )
        .unwrap();
    shell.install_script_context(&SourceOrigin::named("<extra>"), "echo extra\n");
    shell
}

fn image(shell: &Shell) -> Image {
    Image {
        env: shell.env.clone(),
        dynamic_env: shell
            .dynamic_env
            .with_handlers(shell.dynamic_env.handlers.iter().cloned().collect()),
        sources: shell.session.sources.clone(),
        terms: Terms {
            stack_limit: shell.session.stack_limit,
            child_limits: shell.session.child_limits,
            exit_hints: (*shell.session.exit_hints).clone(),
            scratch: shell.session.scratch.clone(),
            lease: shell.session.bindings.lease(),
            retention: shell.session.workers.retention(),
            ceiling_len: shell.session.ceiling_len,
        },
        fixings: shell.fixings().snapshot(),
    }
}

fn assert_env(sent: &Env, received: &Env) {
    assert_eq!(
        sent.names().collect::<std::collections::BTreeSet<_>>(),
        received.names().collect::<std::collections::BTreeSet<_>>()
    );
    for (name, binding) in sent.iter() {
        let back = received.binding(name).unwrap();
        assert_eq!(binding.scheme, back.scheme, "scheme of {name}");
        assert_value(&binding.value, &back.value);
    }
}

fn assert_value(sent: &Value, received: &Value) {
    match (sent.view(), received.view()) {
        (View::Thunk { comp: a, env: ae }, View::Thunk { comp: b, env: be }) => {
            assert_eq!(a, b);
            assert_env(ae, be);
        }
        _ => assert_eq!(sent, received),
    }
}

fn assert_frames(sent: &[HandlerFrame], received: &[HandlerFrame]) {
    assert_eq!(sent.len(), received.len());
    for (a, b) in sent.iter().zip(received) {
        assert_eq!(a.kind, b.kind);
        assert_eq!(a.entries.len(), b.entries.len());
        for (a, b) in a.entries.iter().zip(&b.entries) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.arity, b.arity);
            assert_value(&a.thunk, &b.thunk);
        }
        match (&a.catch_all, &b.catch_all) {
            (Some(a), Some(b)) => assert_value(a, b),
            (None, None) => {}
            _ => panic!("catch-all presence changed"),
        }
    }
}

fn cwd_grant() -> SpawnGrant {
    SpawnGrant::Restrict(Grant {
        fs: Some(crate::authority::grant::value::FsTable {
            read: vec![PathBase::Cwd.path(".")],
            ..Default::default()
        }),
        ..Grant::default()
    })
}

#[test]
fn the_image_and_each_unresolved_spawn_grant_round_trip() {
    let parent = parent();
    let sent = image(&parent);
    assert_eq!(
        sent.dynamic_env
            .handlers
            .iter()
            .map(|frame| frame.kind)
            .collect::<Vec<_>>(),
        [FrameKind::Within, FrameKind::Handler]
    );
    assert_ne!(
        sent.env
            .binding("id")
            .unwrap()
            .scheme
            .as_ref()
            .unwrap()
            .quantified(),
        []
    );
    for grant in [
        SpawnGrant::Inherit,
        SpawnGrant::Profile("not-resolved-by-the-codec".into()),
        cwd_grant(),
    ] {
        let bytes = marshal::write(image(&parent), &grant);
        let (back, back_grant) = marshal::read(&runtime(), &bytes).unwrap();
        assert_env(&sent.env, &back.env);
        assert_frames(&sent.dynamic_env.handlers, &back.dynamic_env.handlers);
        assert_eq!(
            dynamic_env_datum(&sent.dynamic_env),
            dynamic_env_datum(&back.dynamic_env)
        );
        assert_eq!(sent.sources, back.sources);
        assert_eq!(sent.terms, back.terms);
        assert_eq!(
            *sent.fixings.0.lock_ignore_poison(),
            *back.fixings.0.lock_ignore_poison()
        );
        assert_eq!(grant, back_grant, "the spawn grant remains unresolved");
        let comp = thunk_comp(back.env.get("blk").unwrap());
        let span = comp.span.expect("the closure keeps its source span");
        assert_eq!(back.sources.get(span.file), sent.sources.get(span.file));
        assert!(back.sources.get(span.file).is_some());
    }
}

#[test]
fn a_child_inherits_terms_but_no_host_local_authority() {
    let parent = parent();
    assert!(parent.session.hooks.is_some());
    let bytes = parent.marshal(&SpawnGrant::Inherit);
    let child = Shell::child_of(runtime().into(), &bytes, unexpected_profile).unwrap();
    assert!(child.session.hooks.is_none());
    assert!(child.session.terminal_lease.is_none());
    assert!(matches!(child.io.stdin, crate::io::Source::Empty));
    assert!(child.session.exit_hints.lookup("false", 1).is_some());
    assert_eq!(child.scratch(), Some("/the/session/scratch"));
    assert!(child.session.bindings.armed());
    assert_eq!(
        child.session.bindings.lease(),
        parent.session.bindings.lease()
    );
    assert_eq!(child.session.bindings.leased_count(), 0);
    for (name, _) in parent.env.all_bindings(parent.sig()) {
        assert!(
            child.session.bindings.exempts(&name),
            "inherited {name} is baseline"
        );
    }
    assert_eq!(child.session.workers.retention(), Some(5));
    assert_eq!(child.session.stack_limit, 12_345);
    assert_eq!(child.session.child_limits, parent.session.child_limits);
    assert_eq!(child.session.sources, parent.session.sources);
    assert_eq!(
        child.dynamic_env.grants.len(),
        parent.dynamic_env.grants.len() + 1
    );
    let (unit, var) = *parent
        .fixings()
        .0
        .lock_ignore_poison()
        .keys()
        .next()
        .unwrap();
    assert!(
        child
            .fixings()
            .fix(unit, var, crate::ty::Side::Text, "/t")
            .is_err()
    );
    let fresh = crate::ty::UnitId::fresh();
    child
        .fixings()
        .fix(fresh, 0, crate::ty::Side::Text, "/t")
        .unwrap();
    assert!(
        !parent
            .fixings()
            .0
            .lock_ignore_poison()
            .contains_key(&(fresh, 0))
    );
}

#[test]
fn a_profile_resolves_against_the_childs_cwd_and_scratch() {
    #[allow(clippy::unnecessary_wraps, reason = "ProfileResolver signature")]
    fn resolve_profile(
        name: &str,
        resolver: &GrantResolver,
    ) -> Result<Grant<Resolved>, crate::Error> {
        assert_eq!(name, "confined");
        assert_eq!(resolver.cwd(), &crate::test_helper::process_cwd());
        assert_eq!(resolver.scratch(), Some("/the/session/scratch"));
        Ok(Grant::<Resolved> {
            net: Some(crate::authority::policy::Net::Offline),
            ..Grant::<Resolved>::root()
        })
    }
    let parent = parent();
    let bytes = parent.marshal(&SpawnGrant::Profile("confined".into()));
    let child = Shell::child_of(runtime().into(), &bytes, resolve_profile).unwrap();
    assert_eq!(
        child.dynamic_env.grants.len(),
        parent.dynamic_env.grants.len() + 1
    );
    assert_eq!(
        child.dynamic_env.grants.layers().last().unwrap().net,
        Some(crate::authority::policy::Net::Offline)
    );
}

#[test]
fn a_restriction_resolves_against_the_childs_inherited_cwd() {
    use crate::authority::policy::{Baseline, FsOp};
    let tmp = tempfile::tempdir().unwrap();
    let dir = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
    let cwd = dir.join("child");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::write(cwd.join("inside"), "").unwrap();
    std::fs::write(dir.join("outside"), "").unwrap();
    let mut parent = parent();
    parent.seed_cwd(crate::path::CwdPath::new(cwd.clone()).unwrap());
    let bytes = parent.marshal(&cwd_grant());
    let child = Shell::child_of(runtime().into(), &bytes, unexpected_profile).unwrap();
    assert_eq!(child.dynamic_env.cwd().as_path(), cwd);
    assert_eq!(
        child.dynamic_env.grants.len(),
        parent.dynamic_env.grants.len() + 1
    );
    let reads = |path: std::path::PathBuf| {
        child.dynamic_env.grants.admits_fs(
            &Baseline::default(),
            FsOp::Read,
            &crate::test_helper::trace(path),
        )
    };
    assert!(reads(cwd.join("inside")));
    assert!(!reads(dir.join("outside")));
}

#[test]
fn a_linked_module_keeps_its_checked_top_and_origin_without_loading_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("linked.ral");
    std::fs::write(&file, "let n = 7").unwrap();
    let mut parent = parent();
    run(
        &mut parent,
        format!(
            "let linked = {{ use {} }}",
            crate::syntax::quote_word(file.to_str().unwrap())
        ),
    );
    let bytes = parent.marshal(&SpawnGrant::Inherit);
    std::fs::write(&file, "fail 'must not read this source'").unwrap();
    let mut child = Shell::child_of(runtime().into(), &bytes, unexpected_profile).unwrap();
    let before = thunk_comp(parent.env.get("linked").unwrap());
    let after = thunk_comp(child.env.get("linked").unwrap());
    assert_eq!(
        before, after,
        "Use carries its checked module, including origin"
    );
    assert_eq!(
        run(&mut child, "let m = linked; return $m[n]"),
        Value::int(7)
    );
}

#[test]
fn nested_linked_modules_round_trip_as_ir() {
    let inner = Arc::new(Module {
        top: Toplevel {
            phrases: vec![Spanned::synthetic(Phrase::Run(Arc::new(
                Spanned::synthetic(CompKind::Return(Val::Int(42))),
            )))],
            admits: Vec::new(),
        },
        origin: SourceOrigin::File(SourceFile::new("/marshal/inner.ral").unwrap()),
    });
    let outer = Arc::new(Module {
        top: Toplevel {
            phrases: vec![Spanned::synthetic(Phrase::Run(Arc::new(
                Spanned::synthetic(CompKind::Use(inner)),
            )))],
            admits: Vec::new(),
        },
        origin: SourceOrigin::File(SourceFile::new("/marshal/outer.ral").unwrap()),
    });
    let comp = Arc::new(Spanned::synthetic(CompKind::Lam {
        param: "unused".into(),
        body: Arc::new(Spanned::synthetic(CompKind::Use(outer))),
    }));
    let mut parent = parent();
    let scheme = Binders::close(|b| {
        let param = Ty::var(b.ty(Kind::Any));
        let exports = closed_record(&[]);
        Ty::thunk(CompTy::fun(
            param,
            CompTy::ret(Grade::Var(b.grade()), exports),
        ))
    });
    parent.set_var(
        "nested".into(),
        Value::thunk(comp.clone(), &Env::EMPTY),
        scheme,
    );
    let (back, _) = marshal::read(&runtime(), &parent.marshal(&SpawnGrant::Inherit)).unwrap();
    assert_eq!(thunk_comp(back.env.get("nested").unwrap()), &comp);
}

fn walk_comp(comp: &Comp, visit: &mut impl FnMut(&Comp)) {
    visit(comp);
    match &comp.item {
        CompKind::Lam { body, .. } | CompKind::Capture(body) => walk_comp(body, visit),
        CompKind::Bind { comp, rest, .. } | CompKind::Seq { first: comp, rest } => {
            walk_comp(comp, visit);
            walk_comp(rest, visit);
        }
        CompKind::If { then, else_, .. } => {
            walk_comp(then, visit);
            walk_comp(else_, visit);
        }
        CompKind::Case { arms, .. } => {
            for arm in arms {
                walk_comp(&arm.body, visit);
            }
        }
        CompKind::Pipeline { stages } => {
            for stage in stages {
                walk_comp(stage, visit);
            }
        }
        CompKind::App { head, .. } => walk_comp(head, visit),
        CompKind::Force(Val::Thunk(node)) | CompKind::Return(Val::Thunk(node)) => {
            walk_comp(node.shape(), visit);
        }
        CompKind::Prim(prim) => {
            for value in prim.operands() {
                if let Val::Thunk(node) = value {
                    walk_comp(node.shape(), visit);
                }
            }
        }
        _ => {}
    }
}

#[test]
fn checker_written_capture_and_boundary_sites_keep_their_unit() {
    for source in [
        "let f = { |x| let y = /bin/echo $x; /bin/cat | /bin/cat }",
        "let f = { |p| let a = from-json < $p; let b = from-json < $p; return $[$a[x] < $b[x]] }",
    ] {
        let mut parent = parent();
        run(&mut parent, source);
        let before = thunk_comp(parent.env.get("f").unwrap());
        let bytes = parent.marshal(&SpawnGrant::Inherit);
        let (back, _) = marshal::read(&runtime(), &bytes).unwrap();
        let after = thunk_comp(back.env.get("f").unwrap());
        assert_eq!(before, after);
        let mut capture = false;
        let mut sites = Vec::new();
        walk_comp(after, &mut |comp| match &comp.item {
            CompKind::Capture(_) => capture = true,
            CompKind::Exec(exec) => {
                if let Some(site) = &exec.site {
                    sites.push(site.clone());
                }
            }
            _ => {}
        });
        if source.contains("from-json") {
            assert_eq!(sites.len(), 2);
            assert!(sites[0].same_unit(&sites[1]));
        } else {
            assert!(capture, "the checker inserted Capture");
        }
    }
}

fn envelope() -> serde_json::Value {
    let bytes = crate::test_helper::core_shell().marshal(&SpawnGrant::Inherit);
    serde_json::from_slice(&bytes.0).unwrap()
}

fn failure(bytes: &[u8]) -> DecodeFailure {
    let Err(error) = marshal::read(
        &crate::test_helper::core_runtime(),
        &Marshalled(bytes.to_vec().into()),
    ) else {
        panic!("invalid parent accepted")
    };
    let Reason::Protocol(protocol) = error.reason else {
        panic!("protocol failure")
    };
    let ProtocolFailure::Decode {
        kind,
        operation,
        cause,
    } = *protocol
    else {
        panic!("expected a protocol decode failure")
    };
    assert_eq!(kind, ProtocolData::Parent);
    assert_eq!(operation, "child");
    cause
}

fn value_failure(value: &serde_json::Value) -> DecodeFailure {
    failure(&serde_json::to_vec(value).unwrap())
}

fn dynamic_env_record() -> FOValue {
    json::from_slice(&serde_json::to_vec(&envelope()["context"]).unwrap()).unwrap()
}

/// The parent as a wire, its leaves unvalidated and its rows unresolved.
fn wire_of(value: &serde_json::Value) -> Result<wire::Wire, DecodeFailure> {
    let bytes = serde_json::to_vec(value).unwrap();
    let document = JsonDocument::parse(&bytes).unwrap();
    decode_structural(document.root())
}

#[test]
fn a_parent_is_one_json_document_with_typed_syntax_and_shape_failures() {
    for bytes in [b"".as_slice(), b"{", b"not JSON", b"{}{}"] {
        assert!(matches!(*failure(bytes).cause, DecodeCause::JsonSyntax(_)));
    }
    assert!(matches!(
        *failure(b"false").cause,
        DecodeCause::JsonShape { .. }
    ));
    let mut value = envelope();
    value["terms"]["stack_limit"] = json!(false);
    let error = value_failure(&value);
    assert_eq!(
        error.path,
        [
            Projection::Field("terms".into()),
            Projection::Field("stack_limit".into())
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::JsonShape { .. }));
    let mut value = envelope();
    value["handlers"] = json!([{
        "entries": [["bad", {"tags": [], "foot": {"not-a-foot": null}}]],
        "kind": "Within"
    }]);
    let error = value_failure(&value);
    assert_eq!(
        error.path,
        [
            Projection::Field("handlers".into()),
            Projection::Index(0usize.into()),
            Projection::Field("entries".into()),
            Projection::Index(0usize.into()),
            Projection::Index(1usize.into()),
            Projection::Field("foot".into()),
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::UnknownTag { .. }));
    let not_a_layer = FOValue::Map {
        entries: vec![("not-a-grant-field".into(), FOValue::Unit)].into(),
    };
    let stack = FOValue::List {
        items: vec![FOValue::List {
            items: vec![not_a_layer].into(),
        }]
        .into(),
    };
    let mut parent = envelope();
    let dynamic_env = with_field(dynamic_env_record(), "grants", stack);
    parent["context"] = serde_json::to_value(&dynamic_env).unwrap();
    let error = value_failure(&parent);
    assert_eq!(
        error.path,
        [
            Projection::Field("context".into()),
            Projection::Field("grants".into()),
            Projection::Index(0usize.into()),
            Projection::Index(0usize.into()),
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::UnknownField { .. }));
}

#[test]
fn parent_structs_keep_positional_optional_duplicate_and_unknown_field_rules() {
    let value = envelope();
    let sequence = [
        "rows", "env", "context", "handlers", "sources", "terms", "fixings", "grant",
    ]
    .map(|key| value[key].clone());
    marshal::read(
        &crate::test_helper::core_runtime(),
        &Marshalled(serde_json::to_vec(&sequence).unwrap().into()),
    )
    .unwrap();
    let bytes = serde_json::to_string(&value).unwrap();
    let duplicate = bytes.replacen('{', r#"{"env":null,"#, 1);
    assert_eq!(
        failure(duplicate.as_bytes()),
        DecodeFailure::new(DecodeCause::DuplicateField("env".into()))
    );
    let unknown = bytes.replacen('{', r#"{"ignored":[false],"ignored":null,"#, 1);
    marshal::read(
        &crate::test_helper::core_runtime(),
        &Marshalled(unknown.into_bytes().into()),
    )
    .unwrap();
    // Only the session root's bindings must carry schemes.
    let mut optional = value.clone();
    optional["rows"] = json!([{"Env": [["bound", {"value": {"tags": [], "foot": "Unit"}}]]}]);
    optional["env"] = json!(null);
    marshal::read(
        &crate::test_helper::core_runtime(),
        &Marshalled(serde_json::to_vec(&optional).unwrap().into()),
    )
    .unwrap();
    optional["env"] = json!(0);
    assert_eq!(
        value_failure(&optional),
        DecodeFailure {
            path: vec![
                Projection::Field("rows".into()),
                Projection::Index(0usize.into()),
                Projection::Payload("Env".into()),
                Projection::Index(0usize.into()),
                Projection::Index(1usize.into()),
            ],
            cause: Box::new(DecodeCause::MissingField("scheme".into())),
        }
    );
    let mut value = value;
    value["terms"]["ceiling_len"] = json!(2);
    assert_eq!(
        value_failure(&value),
        DecodeFailure {
            path: vec![
                Projection::Field("terms".into()),
                Projection::Field("ceiling_len".into()),
            ],
            cause: Box::new(DecodeCause::CeilingOverrun {
                ceiling_len: 2usize.into(),
                grants: 1usize.into(),
            }),
        }
    );
    value.as_object_mut().unwrap().remove("terms");
    assert_eq!(
        value_failure(&value),
        DecodeFailure::new(DecodeCause::MissingField("terms".into()))
    );
}

#[test]
fn a_dynamic_env_round_trips_in_either_format_and_names_a_missing_field() {
    let record = dynamic_env_record();
    let dynamic_env = DynamicEnv::<()>::decode(&record).unwrap();
    for format in [JsonFormat::Compact, JsonFormat::Pretty] {
        let bytes = serialize_structural(&RawDatum::from_datum(dynamic_env.clone()), format);
        let document = JsonDocument::parse(&bytes).unwrap();
        let back = decode_structural::<RawDatum<DynamicEnv<()>>>(document.root())
            .unwrap()
            .validate()
            .unwrap();
        assert_eq!(dynamic_env_datum(&dynamic_env), dynamic_env_datum(&back));
    }
    let FOValue::Map { entries } = &record else {
        panic!("a record")
    };
    let missing = FOValue::Map {
        entries: (entries.iter())
            .filter(|(key, _)| key != "args")
            .cloned()
            .collect(),
    };
    assert_eq!(
        DynamicEnv::<()>::decode(&missing).unwrap_err(),
        DecodeFailure::new(DecodeCause::MissingField("args".into()))
    );
}

#[test]
fn a_dynamic_env_refuses_duplicate_and_unknown_fields_and_replaces_duplicate_variables() {
    let mut record = dynamic_env_record();
    let FOValue::Map { entries } = &mut record else {
        panic!("a record")
    };
    entries.push(("ignored".into(), FOValue::Unit));
    assert!(matches!(
        *DynamicEnv::<()>::decode(&record).unwrap_err().cause,
        DecodeCause::UnknownField { ref field, .. } if field == "ignored"
    ));
    let mut record = dynamic_env_record();
    let FOValue::Map { entries } = &mut record else {
        panic!("a record")
    };
    entries.push(("args".into(), Vec::<String>::new().encode()));
    assert_eq!(
        DynamicEnv::<()>::decode(&record).unwrap_err(),
        DecodeFailure::new(DecodeCause::DuplicateField("args".into()))
    );
    let env = |pairs: &[(&str, &str)]| FOValue::Map {
        entries: (pairs.iter())
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned().encode()))
            .collect(),
    };
    let back = DynamicEnv::<()>::decode(&with_field(
        dynamic_env_record(),
        "env-overrides",
        env(&[("A", "first"), ("A", "last")]),
    ))
    .unwrap();
    assert_eq!(
        back.env_overrides.get("A").map(String::as_str),
        Some("last")
    );
    for (name, reserved) in [("PWD", ReservedVar::Pwd), ("OLDPWD", ReservedVar::Oldpwd)] {
        let error = DynamicEnv::<()>::decode(&with_field(
            dynamic_env_record(),
            "env-overrides",
            env(&[(name, "value")]),
        ))
        .unwrap_err();
        assert_eq!(
            error.path,
            [
                Projection::Field("env-overrides".into()),
                Projection::Field(name.into())
            ]
        );
        assert!(
            matches!(*error.cause, DecodeCause::ReservedEnvironment { name: actual, reserved: actual_reserved } if actual == name && actual_reserved == reserved)
        );
    }
    let lower = with_field(
        dynamic_env_record(),
        "env-overrides",
        env(&[("pwd", "value")]),
    );
    assert_eq!(DynamicEnv::<()>::decode(&lower).is_err(), cfg!(windows));
}

#[test]
fn a_dynamic_env_validates_its_working_directory() {
    let error = DynamicEnv::<()>::decode(&with_field(
        dynamic_env_record(),
        "cwd",
        std::ffi::OsString::from("relative").encode(),
    ))
    .unwrap_err();
    assert_eq!(error.path, [Projection::Field("cwd".into())]);
    assert!(matches!(*error.cause, DecodeCause::Path { .. }));
    let cwd: crate::path::CwdPath =
        crate::data::datum::field(&dynamic_env_record(), "cwd").unwrap();
    let unwalked = format!("{}/../unwalked", crate::path::utf8(cwd.as_path()).unwrap());
    let back = DynamicEnv::<()>::decode(&with_field(
        dynamic_env_record(),
        "cwd",
        std::ffi::OsString::from(&unwalked).encode(),
    ))
    .unwrap();
    assert_eq!(crate::path::utf8(back.cwd().as_path()).unwrap(), unwalked);
}

#[test]
fn handlers_keep_tuple_payload_optional_and_containing_record_paths() {
    let mut value = envelope();
    value["handlers"] = json!([{"entries": []}]);
    let error = wire_of(&value).unwrap_err();
    assert_eq!(
        error.path,
        [
            Projection::Field("handlers".into()),
            Projection::Index(0usize.into())
        ]
    );
    assert_eq!(*error.cause, DecodeCause::MissingField("kind".into()));
    value["handlers"] = json!([[[], null, "Handler"]]);
    wire_of(&value).unwrap();
    value["handlers"] = json!([{"entries": [], "kind": "Within"}]);
    wire_of(&value).unwrap();
    for catch_all in [json!({"tags": [], "foot": "Unit"}), json!(null)] {
        value["handlers"][0]["catch_all"] = catch_all;
        wire_of(&value).unwrap();
    }
    value["handlers"][0]["catch_all"] = json!({"tags": [], "foot": {"Float": f64::NAN.to_bits()}});
    let error = wire_of(&value).unwrap_err();
    assert_eq!(
        error.path,
        [
            Projection::Field("handlers".into()),
            Projection::Index(0usize.into()),
            Projection::Field("catch_all".into()),
            Projection::Field("foot".into()),
            Projection::Payload("Float".into()),
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::FiniteBits(_)));
    value["handlers"][0]["catch_all"] = json!(null);
    value["handlers"][0]["entries"] =
        json!([["handler", {"tags": [], "foot": {"Float": f64::INFINITY.to_bits()}}]]);
    let error = wire_of(&value).unwrap_err();
    assert_eq!(
        error.path,
        [
            Projection::Field("handlers".into()),
            Projection::Index(0usize.into()),
            Projection::Field("entries".into()),
            Projection::Index(0usize.into()),
            Projection::Index(1usize.into()),
            Projection::Field("foot".into()),
            Projection::Payload("Float".into()),
        ]
    );
    assert!(
        matches!(*error.cause, DecodeCause::FiniteBits(bits) if bits == Count::from_u64(f64::INFINITY.to_bits()))
    );
    value["handlers"][0]["entries"][0][1]["foot"] = json!({"Float": (-0.0f64).to_bits()});
    wire_of(&value).unwrap();
    value["handlers"][0]["entries"][0][1]["foot"] = json!({"List": u32::MAX});
    wire_of(&value).unwrap();
    assert!(
        matches!(
            *value_failure(&value).cause,
            DecodeCause::UnresolvedRow { .. }
        ),
        "the handler reader, not the wire, resolves rows"
    );
}

#[test]
fn handler_and_spawn_grant_validation_keep_first_order_payload_paths() {
    for slot in ["entries", "catch_all"] {
        let mut value = envelope();
        let invalid = json!({"tags": [], "foot": {"Bytes": "!"}});
        value["handlers"] = json!([{"entries": [], "kind": "Within"}]);
        let mut path = vec![
            Projection::Field("handlers".into()),
            Projection::Index(0usize.into()),
            Projection::Field(slot.into()),
        ];
        if slot == "entries" {
            value["handlers"][0][slot] = json!([["handler", invalid]]);
            path.extend([
                Projection::Index(0usize.into()),
                Projection::Index(1usize.into()),
            ]);
        } else {
            value["handlers"][0][slot] = invalid;
        }
        path.extend([
            Projection::Field("foot".into()),
            Projection::Payload("Bytes".into()),
        ]);
        let error = value_failure(&value);
        assert_eq!(error.path, path);
        assert!(matches!(*error.cause, DecodeCause::Base64(_)));
    }
    let mut value = envelope();
    value["grant"] = json!({"variant": {
        "label": "restrict",
        "payload": {"bytes": {"value": "!"}}
    }});
    let error = value_failure(&value);
    assert_eq!(
        error.path,
        [
            Projection::Field("grant".into()),
            Projection::Payload("variant".into()),
            Projection::Field("payload".into()),
            Projection::Payload("bytes".into()),
            Projection::Field("value".into()),
        ]
    );
    assert!(matches!(*error.cause, DecodeCause::Base64(_)));
}

#[test]
fn a_nonunicode_cwd_crosses_losslessly() {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(b"/invalid-\xff".to_vec())
    };
    #[cfg(windows)]
    let path = {
        use std::os::windows::ffi::OsStringExt;
        let units: Vec<_> = r"C:\invalid-".encode_utf16().chain([0xd800]).collect();
        std::ffi::OsString::from_wide(&units)
    };
    let mut parent = parent();
    parent.seed_cwd(crate::path::CwdPath::new(path.clone().into()).unwrap());
    let bytes = parent.marshal(&SpawnGrant::Inherit);
    let (back, _) = marshal::read(&runtime(), &bytes).unwrap();
    assert_eq!(
        back.dynamic_env.cwd().as_path(),
        std::path::Path::new(&path)
    );
}

#[cfg(unix)]
fn denying(deny: &std::path::Path) -> Grant<Resolved> {
    use crate::authority::grant::value::{FsTable, Grant};
    use crate::test_helper::absolute;
    crate::test_helper::layer(Grant {
        fs: Some(FsTable {
            read: vec![absolute("/")],
            deny: vec![absolute(crate::path::utf8(deny).unwrap())],
            ..FsTable::default()
        }),
        ..Grant::default()
    })
}

#[cfg(unix)]
#[test]
fn decoding_a_parent_reacquires_the_grant_stacks_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let secret = crate::test_helper::real(dir.path())
        .as_path()
        .join("secret");
    std::fs::write(&secret, "s").unwrap();
    let mut parent = parent();
    parent.dynamic_env.grants.push(denying(&secret));
    let held = parent.dynamic_env.grants.held_ids();
    assert_eq!(held, [Some(crate::test_helper::trace(&secret).last_id())]);
    let bytes = parent.marshal(&SpawnGrant::Inherit);
    let document = JsonDocument::parse(&bytes.0).unwrap();
    let wire: wire::Wire = decode_structural(document.root()).unwrap();
    let raw_dynamic_env = wire.context.validate().unwrap();
    assert_eq!(raw_dynamic_env.grants.held_ids(), [None]);
    let (back, _) = marshal::read(&runtime(), &bytes).unwrap();
    assert_eq!(back.dynamic_env.grants.held_ids(), held);
}

#[cfg(unix)]
#[test]
fn a_replaced_exclusion_keeps_its_position_and_its_old_identity() {
    use crate::authority::policy::{Baseline, FsOp};
    let tmp = tempfile::tempdir().unwrap();
    let dir = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
    let (secret, kept, other) = (dir.join("secret"), dir.join("kept"), dir.join("other"));
    std::fs::write(&secret, "s").unwrap();
    std::fs::write(&other, "o").unwrap();
    std::fs::hard_link(&secret, &kept).unwrap();
    let mut parent = parent();
    parent.dynamic_env.grants.push(denying(&secret));
    let bytes = parent.marshal(&SpawnGrant::Inherit);
    std::fs::rename(&secret, dir.join("old-secret")).unwrap();
    std::fs::write(&secret, "new").unwrap();
    let (back, _) = marshal::read(&runtime(), &bytes).unwrap();
    assert_eq!(back.dynamic_env.grants.held_ids(), [None]);
    let reads = |path: &std::path::Path| {
        back.dynamic_env.grants.admits_fs(
            &Baseline::default(),
            FsOp::Read,
            &crate::test_helper::trace(path),
        )
    };
    assert!(!reads(&secret), "the position stays denied");
    assert!(
        !reads(&kept),
        "the old object stays denied through a hard link"
    );
    assert!(reads(&other));
}

#[cfg(unix)]
#[test]
fn a_child_with_a_retargeted_allowance_link_admits_only_the_old_target() {
    use crate::authority::grant::value::{FsTable, Grant};
    use crate::authority::policy::{Baseline, FsOp};
    let tmp = tempfile::tempdir().unwrap();
    let dir = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
    for target in ["old", "new"] {
        std::fs::create_dir(dir.join(target)).unwrap();
        std::fs::write(dir.join(target).join("f"), "").unwrap();
    }
    std::os::unix::fs::symlink("old", dir.join("alink")).unwrap();
    let mut parent = parent();
    parent
        .dynamic_env
        .grants
        .push(crate::test_helper::layer(Grant {
            fs: Some(FsTable {
                read: vec![crate::test_helper::absolute(
                    crate::path::utf8(&dir.join("alink")).unwrap(),
                )],
                ..FsTable::default()
            }),
            ..Grant::default()
        }));
    let bytes = parent.marshal(&SpawnGrant::Inherit);
    std::fs::rename(dir.join("alink"), dir.join("old-link")).unwrap();
    std::os::unix::fs::symlink("new", dir.join("alink")).unwrap();
    let child = Shell::child_of(runtime().into(), &bytes, unexpected_profile).unwrap();
    let reads = |path: std::path::PathBuf| {
        child.dynamic_env.grants.admits_fs(
            &Baseline::default(),
            FsOp::Read,
            &crate::test_helper::trace(path),
        )
    };
    assert!(reads(dir.join("old/f")));
    assert!(!reads(dir.join("new/f")));
}
