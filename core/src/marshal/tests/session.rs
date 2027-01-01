use super::{
    image, parent, parent_over, refusal, refused, refused_bytes, synthetic, target,
    unexpected_profile,
};
use crate::authority::grant::freeze::PathBase;
use crate::authority::grant::value::{Grant, Item, Side, listed};
use crate::authority::policy::{Baseline, FsAllow, FsOp};
use crate::fact::{ActualValue, DecodeCause, Expected, ValueShape};
use crate::marshal;
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{
    BindingLease, DefaultPolicy, HandlerFrame, HookName, HookSignature, Runtime, Shell, Value,
};
use crate::source::SourceOrigin;
use crate::test_helper::{Tree, fresh_shell, process_cwd, steps, trace};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

const SCRATCH: &str = if cfg!(windows) {
    r"C:\the\session\scratch"
} else {
    "/the/session/scratch"
};

fn runtime() -> Runtime {
    crate::shell::boot::boot_runtime(
        crate::io::terminal::TerminalState::default(),
        crate::shell::boot::BakedPrelude::runtime(),
        &crate::shell::boot::Builtins::default(),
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

/// A session with something in every slot of the image.
fn full() -> Shell {
    let mut shell = fresh_shell();
    let source = "let kept = 7; let blk = { return $kept }; let id = { |x| return $x }";
    run(&mut shell, source);
    shell.set_env_var("MARSHAL_DYNAMIC_ENV", "value").unwrap();
    shell.session.args = vec!["first".into(), String::new()];
    shell.session.stack_limit = 12_345;
    shell.session.child_limits = crate::process::ChildLimits {
        open_files: Some(128),
        core_bytes: Some(0),
        stack_bytes: Some(8 << 20),
    };
    shell.set_exit_hints(crate::shell::runtime::ExitHints::from_text(
        "false 1 hinted\n",
    ));
    shell.set_scratch(SCRATCH).unwrap();
    shell.arm_binding_lease(BindingLease {
        idle_calls: 3,
        large_binding_bytes: 1 << 20,
    });
    shell.arm_worker_retention(5);
    let block = shell.env.get("blk").unwrap().clone();
    let arm = |name: &str| (name.to_owned(), block.clone());
    shell.ambient_mut().handlers = [
        HandlerFrame::Within {
            arms: vec![arm("one"), arm("two")],
            catch_all: Some(block.clone()),
        },
        HandlerFrame::Persistent(arm("persistent")),
    ]
    .map(Arc::new)
    .into_iter()
    .collect();
    shell
        .register_hook(
            HookName::session("prompt"),
            block,
            HookSignature::Block,
            DefaultPolicy::denied(),
        )
        .unwrap();
    shell.install_script_context(&SourceOrigin::named("<extra>"), "echo extra\n");
    shell
}

fn child_under(
    parent: &Shell,
    grant: &SpawnGrant,
    resolve: crate::shell::grant::NamedProfile,
) -> Shell {
    let image = parent.marshal(grant);
    let root = crate::process::SessionScope::default();
    let child = Shell::child_of(runtime().into(), &image, resolve, root).unwrap();
    let layers = parent.dynamic.ambient.grants.len();
    assert_eq!(child.dynamic.ambient.grants.len(), layers + 1);
    child
}

/// A child gets the texts of the blocks it gets, and keeps them.
#[test]
fn a_childs_inherited_block_still_shows_where_it_failed() {
    let mut parent = Shell::fresh(runtime().into(), process_cwd(), false);
    for n in 0..5 {
        run(&mut parent, format!("let n{n} = $[{n} + 1]"));
    }
    run(&mut parent, "let f = { fail [status: 1, message: 'boom'] }");
    let sent = parent.marshal(&SpawnGrant::Inherit).0;
    let sent = String::from_utf8_lossy(&sent);
    assert!(!sent.contains("let n0") && sent.contains("let f"));
    let mut child = child_under(&parent, &SpawnGrant::Inherit, unexpected_profile);
    run(&mut child, "return 1");
    let origin = SourceOrigin::named("<child>");
    let crate::shell::run::RunReport::Ran { ending, .. } =
        child.run(crate::protocol::Run::captured("!$f", origin))
    else {
        panic!("the call must run")
    };
    let report = crate::io::ansi::strip(&ending.render(None, child.exit_hints()));
    assert!(
        report.contains("here") && report.contains("let f ="),
        "{report}"
    );
}

fn cwd_grant() -> SpawnGrant {
    SpawnGrant::Restrict(Box::new(Grant {
        allow: Side {
            read: listed([PathBase::Cwd.path(".")]),
            ..Side::default()
        },
        ..Grant::default()
    }))
}

#[test]
fn an_image_and_its_unresolved_spawn_grant_reads_back_as_written() {
    for grant in [
        SpawnGrant::Inherit,
        SpawnGrant::Profile("not-resolved-by-the-codec".into()),
        cwd_grant(),
    ] {
        let sent = full().marshal(&grant);
        let (image, received) = marshal::read(&runtime(), &sent).unwrap();
        assert_eq!(received, grant);
        assert!(marshal::write(image, &received).0 == sent.0);
    }
}

#[test]
fn a_child_inherits_terms_but_no_host_local_authority() {
    let mut parent = full();
    parent.set_written_before().unwrap();
    assert!(parent.session.hooks.is_some());
    let child = child_under(&parent, &SpawnGrant::Inherit, unexpected_profile);
    let (session, sent) = (&child.session, &parent.session);
    assert!(session.hooks.is_none());
    assert!(session.terminal_lease.is_none());
    assert!(matches!(
        child.dynamic.control.io.stdin,
        crate::io::Source::Empty
    ));

    assert_eq!(session.stack_limit, 12_345);
    assert_eq!(session.child_limits, sent.child_limits);
    assert_eq!(session.workers.retention(), Some(5));
    let image = |db| serde_json::to_value(db).unwrap();
    assert_eq!(image(&session.sources), image(&sent.sources));
    assert!(session.exit_hints.lookup("false", 1).is_some());
    assert_eq!(child.scratch(), Some(SCRATCH));
    assert!(session.written_before.is_some());
    assert_eq!(session.written_before, sent.written_before);
    assert_eq!(child.session.args, ["first", ""]);
    let handlers: Vec<_> = child
        .dynamic
        .ambient
        .handlers
        .iter()
        .map(Arc::as_ref)
        .collect();
    assert!(matches!(
        handlers.as_slice(),
        [HandlerFrame::Within { arms, catch_all: Some(_) }, HandlerFrame::Persistent(_)]
            if arms.len() == 2
    ));

    assert!(session.bindings.armed());
    assert_eq!(session.bindings.lease(), sent.bindings.lease());
    assert_eq!(session.bindings.leased_count(), 0);
    for (name, _) in parent.bindings() {
        let exempt = session.bindings.exempts(&name);
        assert!(exempt, "inherited {name} is baseline");
    }
}

#[test]
fn a_profile_resolves_against_the_childs_cwd_and_scratch() {
    #[allow(clippy::unnecessary_wraps, reason = "NamedProfile signature")]
    fn confined(name: &str) -> Result<Grant, crate::Error> {
        assert_eq!(name, "confined");
        Ok(Grant {
            allow: Side {
                read: listed([PathBase::Cwd.path("."), PathBase::Scratch.path(".")]),
                ..Side::default()
            },
            deny: Side {
                net: Some(vec![Item::Any]),
                ..Side::default()
            },
        })
    }
    let child = child_under(&full(), &SpawnGrant::Profile("confined".into()), confined);
    let layer = child.dynamic.ambient.grants.layers().last().unwrap();
    assert!(layer.written().deny.net.is_some());
    let read = layer.files.allows(FsOp::Read).filter_map(FsAllow::stated);
    let cwd = process_cwd();
    assert_eq!(
        read.map(|at| at.written.as_str()).collect::<BTreeSet<_>>(),
        BTreeSet::from([cwd.as_path().to_str().unwrap(), SCRATCH])
    );
}

fn reads(grants: &crate::authority::policy::GrantStack, path: &Path) -> bool {
    grants.admits_fs(&Baseline::default(), FsOp::Read, &trace(path))
}

#[test]
fn a_restriction_resolves_against_the_childs_inherited_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), ["child/inside", "outside"]);
    let mut parent = full();
    let cwd = tree.path("child");
    parent.seed_cwd(crate::path::CwdPath::new(cwd.clone()).unwrap());
    let child = child_under(&parent, &cwd_grant(), unexpected_profile);
    assert_eq!(child.cwd(), cwd);
    let grants = &child.dynamic.ambient.grants;
    assert!(reads(grants, &tree.path("child/inside")));
    assert!(!reads(grants, &tree.path("outside")));
}

#[test]
fn a_linked_module_runs_in_the_child_without_loading_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("linked.ral");
    std::fs::write(&file, "let n = $[7]").unwrap();
    let mut parent = fresh_shell();
    let path = crate::syntax::quote_word(file.to_str().unwrap());
    run(&mut parent, format!("let linked = {{ use {path} }}"));
    std::fs::write(
        &file,
        "fail [status: 1, message: 'must not read this source']",
    )
    .unwrap();
    let mut child = child_under(&parent, &SpawnGrant::Inherit, unexpected_profile);
    let n = run(&mut child, "let m = linked; return $m[n]");
    assert_eq!(n, Value::int(7));
}

#[test]
fn a_malformed_parent_is_refused_at_its_path() {
    for bytes in ["", "{", "{}{}"] {
        let refused = refused_bytes(bytes.into());
        assert!(matches!(*refused.cause, DecodeCause::JsonSyntax(_)));
    }
    // Each part is refused beneath its own field.
    for path in ["context", "grant", "handlers", "terms.stack_limit"] {
        let mut misshapen = parent();
        *target(&mut misshapen, &steps(path)) = json!("unit");
        assert_eq!(refused(&misshapen).path, steps(path));
    }
    let mut headless = parent();
    headless.as_object_mut().unwrap().remove("terms");
    let missing = |field: &str| DecodeCause::MissingField(field.into());
    assert_eq!(refused(&headless), refusal("", missing("terms")));

    let mut overrun = parent();
    overrun["terms"]["ceiling_len"] = json!(2);
    let cause = DecodeCause::CeilingOverrun {
        ceiling_len: 2usize.into(),
        grants: 1usize.into(),
    };
    assert_eq!(refused(&overrun), refusal("terms.ceiling_len", cause));

    // Only the session's own bindings must carry schemes.
    let mut unschemed = parent_over(&json!("Unit"));
    marshal::read(
        &runtime(),
        &marshal::Marshalled(serde_json::to_vec(&unschemed).unwrap().into()),
    )
    .unwrap();
    unschemed["env"] = json!(0);
    let expected = refusal("rows.0.`Env.0.1", missing("scheme"));
    assert_eq!(refused(&unschemed), expected);
}

#[test]
fn a_handler_arm_is_a_block_under_a_name_of_its_own() {
    let value = |scalar| json!({"tags": [], "foot": scalar});
    let block =
        value(json!({"Thunk": {"comp": synthetic(&json!({"Return": "Unit"})), "env": null}}));
    let int = DecodeCause::Shape {
        expected: Expected::Shape(ValueShape::Block),
        found: ActualValue::Int(7),
    };
    for (arms, catch_all, path, cause) in [
        (
            json!([["a", value(json!({"Int": 7}))]]),
            json!(null),
            "handlers.0.`Within.arms.0.1",
            int.clone(),
        ),
        (
            json!([["a", block]]),
            value(json!({"Int": 7})),
            "handlers.0.`Within.catch_all",
            int,
        ),
        (
            json!([["a", block], ["a", block]]),
            json!(null),
            "handlers.0.`Within.arms.1.0",
            DecodeCause::DuplicateField("a".into()),
        ),
    ] {
        let mut parent = parent();
        parent["handlers"] = json!([{"Within": {"arms": arms, "catch_all": catch_all}}]);
        assert_eq!(refused(&parent), refusal(path, cause));
    }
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
    let mut parent = fresh_shell();
    parent.seed_cwd(crate::path::CwdPath::new(path.clone().into()).unwrap());
    let back = image(&parent.marshal(&SpawnGrant::Inherit));
    assert_eq!(back.context.cwd.as_path(), Path::new(&path));
}

/// Filesystem holds are the receiving process's own.
#[cfg(unix)]
mod holds {
    use super::*;
    use crate::data::json::{JsonDocument, decode_structural};
    use crate::marshal::flat::Flat;
    use crate::test_helper::{absolute, layer};

    /// A session under a layer that reads `read` but not `deny`.
    fn granted(read: &Path, deny: &[&Path]) -> Shell {
        let mut parent = fresh_shell();
        parent.ambient_mut().grants.push(layer(Grant {
            allow: Side {
                read: listed([absolute(read)]),
                ..Side::default()
            },
            deny: Side {
                read: listed(deny.iter().map(absolute)),
                ..Side::default()
            },
        }));
        parent
    }

    #[test]
    fn decoding_a_parent_reacquires_the_grant_stacks_exclusions() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = Tree::lay(tmp.path(), ["secret"]).path("secret");
        let parent = granted(Path::new("/"), &[&secret]);
        let held = parent.dynamic.ambient.grants.held_ids();
        assert_eq!(held, [Some(trace(&secret).last_id())]);
        let sent = parent.marshal(&SpawnGrant::Inherit);
        let document = JsonDocument::parse(&sent.0).unwrap();
        let flat: Flat = decode_structural(document.root()).unwrap();
        let unheld = flat.context.validate().unwrap();
        assert_eq!(unheld.grants.held_ids(), [None]);
        assert_eq!(image(&sent).context.grants.held_ids(), held);
    }

    #[test]
    fn a_replaced_exclusion_keeps_its_position_and_its_old_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["secret", "other"]);
        let [secret, kept, other] = ["secret", "kept", "other"].map(|name| tree.path(name));
        std::fs::hard_link(&secret, &kept).unwrap();
        let sent = granted(Path::new("/"), &[&secret]).marshal(&SpawnGrant::Inherit);
        std::fs::rename(&secret, tree.path("old-secret")).unwrap();
        std::fs::write(&secret, "new").unwrap();
        let grants = image(&sent).context.grants;
        assert_eq!(grants.held_ids(), [None]);
        assert!(!reads(&grants, &secret), "the position stays denied");
        assert!(
            !reads(&grants, &kept),
            "so does the old object, by any name"
        );
        assert!(reads(&grants, &other));
    }

    #[test]
    fn a_child_with_a_retargeted_allowance_link_admits_only_the_old_target() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["old/f", "new/f"]);
        let link = tree.path("alink");
        std::os::unix::fs::symlink("old", &link).unwrap();
        let sent = granted(&link, &[]).marshal(&SpawnGrant::Inherit);
        std::fs::rename(&link, tree.path("old-link")).unwrap();
        std::os::unix::fs::symlink("new", &link).unwrap();
        let grants = image(&sent).context.grants;
        assert!(reads(&grants, &tree.path("old/f")));
        assert!(!reads(&grants, &tree.path("new/f")));
    }
}
