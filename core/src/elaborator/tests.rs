use super::*;
use crate::compile::no_modules;
use crate::ir::Prim;
use crate::path::TildePath;
use crate::syntax::parser::parse;
use std::path::PathBuf;

fn linked_module() -> Arc<Module> {
    Arc::new(Module {
        top: crate::ir::Toplevel {
            phrases: Vec::new(),
            admits: Vec::new(),
        },
        origin: crate::source::SourceOrigin::named("linked module"),
    })
}

#[test]
fn use_links_written_paths_at_their_own_spans() {
    let script = PathBuf::from("/repo/main.ral");
    for (written, expected) in [
        ("lib.ral", "lib.ral"),
        ("./lib.ral", "./lib.ral"),
        ("007", "007"),
        ("'lib with spaces.ral'", "lib with spaces.ral"),
        ("\"lib.ral\"", "lib.ral"),
        ("~/lib.ral", "~/lib.ral"),
        ("'~/lib.ral'", "~/lib.ral"),
        ("xdg:config/ral/lib.ral", "xdg:config/ral/lib.ral"),
    ] {
        for script in [None, Some(script.as_path())] {
            let src = format!("use {written}");
            let ast = parse(&src).expect("parse");
            let module = linked_module();
            let mut calls = Vec::new();
            let top = elaborate(&ast, [], script, &mut |at, path, anchor| {
                calls.push((at, path.to_owned(), anchor.map(Path::to_path_buf)));
                Ok(module.clone())
            })
            .expect("elaborate");
            let [(at, path, anchor)] = &calls[..] else {
                panic!("expected exactly one load: {calls:?}");
            };
            assert_eq!(&src[at.range()], written);
            assert_eq!(path, expected);
            assert_eq!(anchor.as_deref(), script);
            let [phrase] = &top[..] else {
                panic!("expected one phrase: {top:?}");
            };
            let Phrase::Run(comp) = &phrase.item else {
                panic!("expected a run: {phrase:?}");
            };
            let CompKind::Use(linked) = &comp.item else {
                panic!("expected linked use: {comp:?}");
            };
            assert!(Arc::ptr_eq(linked, &module));
        }
    }
}

#[test]
fn use_in_a_block_is_linked_during_elaboration() {
    let ast = parse("let f = { use 'lib.ral' }").expect("parse");
    let module = linked_module();
    let mut calls = 0;
    let top = elaborate(&ast, [], None, &mut |_, path, _| {
        assert_eq!(path, "lib.ral");
        calls += 1;
        Ok(module.clone())
    })
    .expect("elaborate");
    assert_eq!(calls, 1);
    let Phrase::Define { comp, .. } = &top[0].item else {
        panic!("expected a definition: {top:?}");
    };
    let CompKind::Return(Val::Thunk(body)) = &comp.item else {
        panic!("expected a block: {comp:?}");
    };
    assert!(matches!(&body.shape().item, CompKind::Use(linked) if Arc::ptr_eq(linked, &module)));
}

#[test]
fn computed_use_operands_are_refused_without_loading() {
    for written in ["$path", "\"lib/$name.ral\"", "!{return 'lib.ral'}", "[]"] {
        let src = format!("use {written}");
        let ast = parse(&src).expect("parse");
        let mut calls = 0;
        let error = elaborate(&ast, [], None, &mut |at, path, script| {
            calls += 1;
            no_modules(at, path, script)
        })
        .expect_err(&src);
        assert_eq!(calls, 0, "{src}");
        let CompileError::Parse(error) = error else {
            panic!("expected an operand refusal: {error:?}");
        };
        assert_eq!(&src[error.span.expect("operand span").range()], written);
        assert_eq!(
            error.message,
            "`use` takes a written path: the module is read when this script is checked, \
             before it runs. Write the path out: relative to this file, or headed by `~` or `xdg:`."
        );
    }
}

#[test]
fn expression_use_is_refused_before_compilation_can_load_a_module() {
    for written in ["$['lib.ral']", "$[1]", "$[1 + 1]"] {
        let src = format!("use {written}");
        let mut calls = 0;
        let error = crate::compile::compile_and_typecheck(
            &src,
            crate::test_helper::core_schemes(),
            crate::source::FileId::DUMMY,
            None,
            crate::typecheck::Unit::Script,
            &mut |at, path, script| {
                calls += 1;
                no_modules(at, path, script)
            },
        )
        .expect_err(&src);
        assert_eq!(calls, 0, "{src}");
        let CompileError::Parse(error) = error else {
            panic!("expected a syntax refusal: {error:?}");
        };
        assert_eq!(error.message, crate::syntax::USE_WRITTEN_PATH);
    }
}

#[test]
fn the_first_elaboration_error_stands_and_stops_further_loads() {
    let ast = parse("use 'first.ral'; use 'second.ral'; let SCRIPT = 1").expect("parse");
    let mut calls = 0;
    let error = elaborate(&ast, [], None, &mut |_, path, _| {
        calls += 1;
        assert_eq!(path, "first.ral");
        Err(UseRefusal::Unavailable {
            reason: "this elaborator test has no module loader".into(),
        })
    })
    .expect_err("loader refusal");
    assert_eq!(calls, 1);
    let CompileError::Use {
        at,
        refusal: UseRefusal::Unavailable { reason },
    } = error
    else {
        panic!("expected the first loader refusal: {error:?}");
    };
    assert_eq!(at.range(), 4..15);
    assert_eq!(reason, "this elaborator test has no module loader");

    let ast = parse("return $SCRIPT; use 'later.ral'").expect("parse");
    let error = elaborate(&ast, [], None, &mut |_, _, _| {
        panic!("no module should be loaded after an elaboration failure")
    })
    .expect_err("missing script");
    assert!(matches!(error, CompileError::Parse(_)));
}

#[cfg(unix)]
#[test]
fn the_loader_receives_the_native_script_while_script_is_shown() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let script = PathBuf::from(OsStr::from_bytes(b"/repo/\xff/main.ral"));
    let script = script.as_path();
    let ast = parse("use 'lib.ral'; return $SCRIPT").expect("parse");
    let top = elaborate(&ast, [], Some(script), &mut |_, _, anchor| {
        assert_eq!(anchor, Some(script));
        Ok(linked_module())
    })
    .expect("elaborate");
    let Phrase::Run(comp) = &top[1].item else {
        panic!("expected a run: {top:?}");
    };
    assert_eq!(
        comp.item,
        CompKind::Return(Val::String(crate::path::shown(script).into()))
    );
}

/// Head name, argv, and whether the head was written `^name`.
fn expect_exec_name(comp: &Comp) -> (&CommandName, &Argv, bool) {
    let CompKind::Exec(e) = &comp.item else {
        panic!("expected exec, got {:?}", comp.item);
    };
    let caret = matches!(e.head, CommandWord::External(_));
    (e.head.name(), &e.argv, caret)
}

/// Strip spans so assertions match on shape alone.  Only lists and maps
/// hold one; a thunk's inner `Comp` spans are out of reach, so no fixture
/// here compares a thunk.
fn strip_slot(elem: &ValListElem) -> ValListElem {
    match elem {
        ValListElem::Single(v) => ValListElem::Single(Spanned::synthetic(strip_val(&v.item))),
        ValListElem::Spread(v) => ValListElem::Spread(Spanned::synthetic(strip_val(&v.item))),
    }
}

fn strip_val(val: &Val) -> Val {
    match val {
        Val::List(elems) => Val::list(elems.iter().map(|v| Spanned::synthetic(strip_val(&v.item)))),
        Val::Record(entries) => Val::record(
            entries
                .shape()
                .iter()
                .map(|(k, v)| (k.clone(), Spanned::synthetic(strip_val(&v.item)))),
        ),
        Val::Map(entries) => Val::map(
            entries
                .shape()
                .iter()
                .map(|(k, v)| (k.clone(), Spanned::synthetic(strip_val(&v.item)))),
        ),
        other => other.clone(),
    }
}

fn arg_items(argv: &Argv) -> Vec<ValListElem> {
    argv.iter().map(strip_slot).collect()
}

/// Elaborate one statement, unwrapped from its sole `Run` phrase — for
/// tests over a single non-`let` statement.
fn elaborate_one(
    ast: &[Stmt],
    bindings: impl IntoIterator<Item = Name>,
    script: Option<&Path>,
) -> Arc<Comp> {
    let top = elaborate(ast, bindings, script, &mut no_modules).expect("elaborate");
    let [phrase] = top.as_slice() else {
        panic!("expected one phrase, got {top:?}");
    };
    let Phrase::Run(comp) = &phrase.item else {
        panic!("expected a Run phrase, got {:?}", phrase.item);
    };
    comp.clone()
}

#[test]
fn lambda_parameter_binds_preserve_written_shadowing() {
    fn check(written: &str, expected_names: &[&str], expected_binds: &[(usize, &str)]) {
        let src = format!("{{ |{written}| return $x }}");
        let ast = parse(&src).expect("parse");
        let comp = elaborate_one(&ast, [], None);
        let CompKind::Return(Val::Thunk(node)) = &comp.item else {
            panic!("expected a lambda thunk: {comp:?}");
        };
        let mut body = node.shape().as_ref();
        let mut names = Vec::new();
        while let CompKind::Lam { param, body: rest } = &body.item {
            names.push(param);
            body = rest;
        }
        let shown: Vec<_> = names
            .iter()
            .map(|name| {
                if crate::ir::is_synthetic(name) {
                    "_"
                } else {
                    name
                }
            })
            .collect();
        assert_eq!(shown, expected_names, "{written}");
        for (index, expected_pattern) in expected_binds {
            let CompKind::Bind {
                comp: rhs,
                pattern,
                rest,
                ..
            } = &body.item
            else {
                panic!("expected a parameter bind: {body:?}");
            };
            assert_eq!(pattern.to_string(), *expected_pattern, "{written}");
            assert_eq!(
                rhs.item,
                CompKind::Return(Val::Variable(names[*index].clone()))
            );
            assert_eq!(rhs.span, body.span);
            let span = body.span.expect("parameter span");
            assert_eq!(
                &src[span.start as usize..span.end as usize],
                *expected_pattern
            );
            body = rest;
        }
        assert_eq!(body.item, CompKind::Return(Val::Variable("x".into())));
    }

    check("x x", &["x", "x"], &[]);
    check("x [x]", &["x", "_"], &[(1, "[x]")]);
    check("[x] x", &["_", "_"], &[(0, "[x]"), (1, "x")]);
    check("[...x] x", &["_", "_"], &[(0, "[...x]"), (1, "x")]);
    check("[a: x] x", &["_", "_"], &[(0, "[a: x]"), (1, "x")]);
    check("[x] y", &["_", "y"], &[(0, "[x]")]);
    check(
        "[x] x x",
        &["_", "_", "_"],
        &[(0, "[x]"), (1, "x"), (2, "x")],
    );
    check("_ x", &["_", "x"], &[]);
    check(
        "[a, [b, c], ...d] x",
        &["_", "x"],
        &[(0, "[a, [b, c], ...d]")],
    );
    check("[x: x, y: [z]] w", &["_", "w"], &[(0, "[x: x, y: [z]]")]);
    check("['k k': v] w", &["_", "w"], &[(0, "['k k': v]")]);
}

#[test]
fn explicitly_returned_lambda_keeps_the_existing_lambda_chain() {
    let ast = parse("{ |x| return { |y| return $y } }").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::Return(Val::Thunk(node)) = &comp.item else {
        panic!("expected a lambda thunk: {comp:?}");
    };
    let CompKind::Lam { param: x, body } = &node.shape().item else {
        panic!("expected the outer lambda: {node:?}");
    };
    let CompKind::Lam { param: y, body } = &body.item else {
        panic!("expected the inner lambda: {body:?}");
    };
    assert_eq!(x.as_ref(), "x");
    assert_eq!(y.as_ref(), "y");
    assert_eq!(body.item, CompKind::Return(Val::Variable("y".into())));
}

#[test]
fn tilde_path_command_head_elaborates_to_exec() {
    let ast = parse("~/.local/bin/claude update").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let (name, args, _) = expect_exec_name(&comp);
    assert_eq!(
        name,
        &CommandName::TildePath(TildePath {
            suffix: Some("/.local/bin/claude".into()),
        })
    );
    assert_eq!(
        arg_items(args),
        vec![ValListElem::Single(Spanned::synthetic(Val::String(
            "update".into()
        )))]
    );
}

#[test]
fn literal_path_head_elaborates_to_direct_exec() {
    let ast = parse("./script").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let (name, args, _) = expect_exec_name(&comp);
    assert_eq!(name, &CommandName::Path("./script".into()));
    assert!(args.is_empty());
}

#[test]
fn external_name_head_elaborates_to_external_exec() {
    let ast = parse("^git status").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let (name, args, caret) = expect_exec_name(&comp);
    assert_eq!(name, &CommandName::Bare("git".into()));
    assert_eq!(
        arg_items(args),
        vec![ValListElem::Single(Spanned::synthetic(Val::String(
            "status".into()
        )))]
    );
    assert!(caret);
}

#[test]
fn explicit_value_head_elaborates_to_app() {
    // A value head is forced, as a bound name is: nothing forces implicitly.
    let ast = parse("$map $upper ['a']").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::App { head, args, .. } = &comp.item else {
        panic!("expected app, got {:?}", comp.item);
    };
    let CompKind::Force(Val::Variable(name)) = &head.item else {
        panic!("expected a forced variable head, got {:?}", head.item);
    };
    assert_eq!(name.as_ref(), "map");
    assert_eq!(
        args.iter()
            .map(|arg| strip_val(&arg.item))
            .collect::<Vec<_>>(),
        vec![
            Val::Variable("upper".into()),
            Val::list(vec![Spanned::synthetic(Val::String("a".into()))]),
        ]
    );
}

/// Only a stretch is bound ahead of its own statements, so a command use
/// before a non-thunk `let` of the same name stays an `Exec`, not a `Force`
/// of an unbound variable.
#[test]
fn command_use_before_non_thunk_let_is_exec() {
    let ast = parse("date\nlet date = 5").expect("parse");
    let top = elaborate(&ast, [], None, &mut no_modules).expect("elaborate");
    assert_eq!(top.len(), 2);
    let Phrase::Run(comp) = &top[0].item else {
        panic!("expected a Run phrase, got {:?}", top[0].item);
    };
    let (name, _, _) = expect_exec_name(comp);
    assert_eq!(name, &CommandName::Bare("date".into()));
}

/// `let f = { return 1 }` after a use of `f` begins a stretch the use
/// precedes, so that use must be an `Exec`.
#[test]
fn command_use_before_acyclic_thunk_let_is_exec() {
    let ast = parse("f\nlet f = { return 1 }").expect("parse");
    let top = elaborate(&ast, [], None, &mut no_modules).expect("elaborate");
    assert_eq!(top.len(), 2);
    let Phrase::Run(comp) = &top[0].item else {
        panic!("expected a Run phrase, got {:?}", top[0].item);
    };
    let (name, _, _) = expect_exec_name(comp);
    assert_eq!(name, &CommandName::Bare("f".into()));
}

/// A use of `g` ahead of its self-recursive definition still lowers to
/// `Exec`, while the self-reference inside the group resolves to the
/// forward-declared binding.
#[test]
fn command_use_before_recursive_thunk_let_is_exec() {
    let ast = parse("g 3\nlet g = { |n| g $[$n - 1] }").expect("parse");
    let top = elaborate(&ast, [], None, &mut no_modules).expect("elaborate");
    assert_eq!(top.len(), 2);
    let Phrase::Run(comp) = &top[0].item else {
        panic!("expected a Run phrase, got {:?}", top[0].item);
    };
    let (name, _, _) = expect_exec_name(comp);
    assert_eq!(name, &CommandName::Bare("g".into()));
    let Phrase::Define {
        pattern, comp: rhs, ..
    } = &top[1].item
    else {
        panic!("expected a self-recursive Define, got {:?}", top[1].item);
    };
    assert!(matches!(pattern.as_ref(), Pattern::Name(n) if n.as_ref() == "g"));
    let CompKind::Return(Val::Thunk(rec)) = &rhs.item else {
        panic!("expected Return(Thunk(Rec)), got {:?}", rhs.item);
    };
    assert!(
        matches!(rec.shape().item, CompKind::Rec { index: 0, .. }),
        "expected the self-recursive binding to emit a Rec{{index: 0}}, got {:?}",
        rec.shape().item
    );
}

/// The self-reference inside `f`'s body forces the forward-declared
/// variable rather than shelling out to a command named `f`.
#[test]
fn intra_group_recursion_resolves_to_binding() {
    let ast = parse("let f = { |n| f $n }\nf 5").expect("parse");
    let top = elaborate(&ast, [], None, &mut no_modules).expect("elaborate");
    assert_eq!(top.len(), 2);
    let Phrase::Define { comp: rhs, .. } = &top[0].item else {
        panic!("expected a Define, got {:?}", top[0].item);
    };
    let CompKind::Return(Val::Thunk(rec)) = &rhs.item else {
        panic!("expected Return(Thunk(Rec)), got {:?}", rhs.item);
    };
    let CompKind::Rec { group, index } = &rec.shape().item else {
        panic!("expected a Rec node, got {:?}", rec.shape().item);
    };
    let (_, member) = &group.shape()[*index];
    let CompKind::Lam { body, .. } = &member.item else {
        panic!("expected a lambda RHS, got {:?}", member.item);
    };
    assert!(
        matches!(body.item, CompKind::App { .. }),
        "expected the self-reference to force the bound variable, got {:?}",
        body.item
    );
}

/// A `?`-chain arm is guarded, so the interpolation's `!{…}` hoist must
/// live inside the arm: the statement elaborates to a bare `Try`, never
/// to a `Bind` that would run the hoist before the chain.
#[test]
fn chain_arm_hoist_stays_inside_the_arm() {
    let ast = parse(r#"return ok ? echo "fallback: !{hostname}""#).expect("parse");
    let comp = elaborate_one(&ast, [], None);
    assert!(
        matches!(comp.item, CompKind::Try { .. }),
        "chain arm hoist leaked into the caller: expected a bare Try, got {:?}",
        comp.item
    );
}

/// A sub-expression hoisted out of a command argument is emitted under
/// that argument's span, not the enclosing call's, so a runtime error in
/// it underlines the argument.
#[test]
fn a_hoisted_argument_keeps_its_own_span() {
    let src = "echo $xs[9]";
    let ast = parse(src).expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::Bind { comp: rhs, .. } = &comp.item else {
        panic!(
            "expected the index to hoist into a Bind, got {:?}",
            comp.item
        );
    };
    let span = rhs.span.expect("a hoisted argument must carry a span");
    assert_eq!(
        &src[span.start as usize..span.end as usize],
        "$xs[9]",
        "the hoist carried the whole call's span"
    );
}

/// `$SCRIPT` resolves to a string literal, not a runtime lookup.
#[test]
fn script_bakes_to_a_string_literal() {
    let ast = parse("return $SCRIPT").expect("parse");
    let comp = elaborate_one(&ast, [], Some("/repo/lib.ral".as_ref()));
    assert_eq!(
        comp.item,
        CompKind::Return(Val::String("/repo/lib.ral".into()))
    );
}

/// A virtual source — the REPL, `-c`, a preloaded source — has no script
/// file, so `$SCRIPT` is refused at elaboration time.
#[test]
fn script_with_no_identity_is_an_elaboration_error() {
    let ast = parse("return $SCRIPT").expect("parse");
    assert!(matches!(
        elaborate(&ast, [], None, &mut no_modules),
        Err(CompileError::Parse(_))
    ));
}

// ── phrases and right-nested binders ─────────────────────────────────

#[test]
fn script_cannot_be_bound_through_a_rest_pattern() {
    let ast = parse("let [a, ...SCRIPT] = [1, 2]").expect("parse");
    assert!(matches!(
        elaborate(&ast, [], Some("main.ral".as_ref()), &mut no_modules),
        Err(CompileError::Parse(_))
    ));
}

#[test]
fn script_cannot_be_bound_by_a_block_definition() {
    for src in [
        "let SCRIPT = { return 1 }",
        "let SCRIPT = { echo $SCRIPT }",
        "let f = { SCRIPT }\nlet SCRIPT = { f }",
    ] {
        let ast = parse(src).expect("parse");
        let err = elaborate(&ast, [], Some("main.ral".as_ref()), &mut no_modules).expect_err(src);
        let CompileError::Parse(err) = err else {
            panic!("expected an elaboration refusal: {err:?}");
        };
        let span = err.span.expect("the refusal carries the binder's span");
        let (start, end) = (span.start as usize, span.end as usize);
        assert_eq!(&src[start..end], "SCRIPT", "{src}");
        assert!(src[..start].ends_with("let "), "{src}");
    }
}

#[test]
fn nested_block_ending_in_let_has_unit_tail() {
    let stmts = parse("let x = 1").expect("parse");
    let mut loader = no_modules;
    let mut elaborator = Elaborator::new_with_bindings([], None, &mut loader);
    let seq = elaborator.stmts_nested(&stmts);
    let CompKind::Bind { rest, .. } = &seq.item else {
        panic!("expected a Bind, got {:?}", seq.item);
    };
    assert_eq!(rest.item, CompKind::Return(Val::Unit));
}

#[test]
fn toplevel_mutual_recursion_shares_one_group_arc() {
    let ast = parse("let f = { |x| g $x }\nlet g = { |y| f $y }").expect("parse");
    let top = elaborate(&ast, [], None, &mut no_modules).expect("elaborate");
    assert_eq!(top.len(), 2);
    fn group_arc(phrase: &Phrase<()>) -> Arc<GroupNode> {
        let Phrase::Define { comp, .. } = phrase else {
            panic!("expected a Define, got {phrase:?}");
        };
        let CompKind::Return(Val::Thunk(rec)) = &comp.item else {
            panic!("expected Return(Thunk(Rec)), got {:?}", comp.item);
        };
        let CompKind::Rec { group, .. } = &rec.shape().item else {
            panic!("expected a Rec node, got {:?}", rec.shape().item);
        };
        Arc::clone(group)
    }
    let g1 = group_arc(&top[0].item);
    let g2 = group_arc(&top[1].item);
    assert!(
        Arc::ptr_eq(&g1, &g2),
        "both binders must share one group Arc"
    );
    assert_eq!(g1.shape()[0].0.as_ref(), "f");
    assert_eq!(g1.shape()[1].0.as_ref(), "g");
}

/// One descriptor per top-level phrase: `run`, `let NAME`, or
/// `rec NAME of [..]` naming its `Rec` group's members.
fn phrases_in(session: &[&str], src: &str) -> Vec<String> {
    let ast = parse(src).expect("parse");
    let session = session.iter().map(|&name| Name::from(name));
    let top = elaborate(&ast, session, None, &mut no_modules).expect("elaborate");
    top.iter()
        .map(|phrase| match &phrase.item {
            Phrase::Run(_) => "run".to_string(),
            Phrase::Define { pattern, comp, .. } => {
                let Pattern::Name(name) = pattern.as_ref() else {
                    return "let <pattern>".to_string();
                };
                if let CompKind::Return(Val::Thunk(node)) = &comp.item
                    && let CompKind::Rec { group, .. } = &node.shape().item
                {
                    let members: Vec<&str> =
                        group.shape().iter().map(|(m, _)| m.as_ref()).collect();
                    return format!("rec {name} of [{}]", members.join(", "));
                }
                format!("let {name}")
            }
        })
        .collect()
}

fn phrases_of(src: &str) -> Vec<String> {
    phrases_in(&[], src)
}

#[test]
fn a_stretch_splits_into_its_recursive_groups() {
    assert_eq!(
        phrases_of("let f = { |x| g $x }\nlet g = { |y| f $y }\nlet h = { |z| h $z }\nreturn ()"),
        ["rec f of [f, g]", "rec g of [f, g]", "rec h of [h]", "run"]
    );
}

#[test]
fn a_forward_reference_places_its_target_first() {
    assert_eq!(
        phrases_of("let g = { f }\nlet f = { |x| f $x }\nreturn ()"),
        ["rec f of [f]", "let g", "run"]
    );
}

#[test]
fn independent_dependencies_keep_source_order() {
    let src = "let a = { b; c; d; e }\nlet b = { return 1 }\nlet c = { return 2 }\n\
               let d = { return 3 }\nlet e = { return 4 }\na";
    assert_eq!(
        phrases_of(src),
        ["let b", "let c", "let d", "let e", "let a", "run"]
    );
}

#[test]
fn a_value_binding_never_joins_a_group() {
    assert_eq!(
        phrases_of("let f = { |x| f $x }\nlet n = f 5\nreturn $n"),
        ["rec f of [f]", "let n", "run"]
    );
}

/// No definition moves across `let x = f`; a block naming one past it is
/// refused (see below).
#[test]
fn no_definition_moves_across_a_statement() {
    assert_eq!(
        phrases_of(
            "let f = { return 0 }\nlet x = f\nlet f = { return 'hello' }\n\
             let h = { f }\necho $x"
        ),
        ["let f", "let x", "let f", "let h", "run"]
    );
}

/// The inner `g` is the inner block's own, so `idf` does not depend on the
/// outer `g` and generalises before it.
#[test]
fn an_inner_definition_is_no_reference_to_the_stretch() {
    assert_eq!(
        phrases_of(
            "let idf = { |x|\n  let a = { g }\n  let g = { return 1 }\n  return $x\n}\n\
             let g = { idf 1 }"
        ),
        ["let idf", "let g"]
    );
}

/// Edges are the elaborator's own resolution: a parameter hides a member,
/// a use before an inner rebinding still reaches it, and so does a use
/// under a branch.
#[test]
fn edges_follow_resolution() {
    assert_eq!(
        phrases_of("let a = { |b| b }\nlet b = { a 1 }"),
        ["let a", "let b"]
    );
    assert_eq!(
        phrases_of("let a = { let r = !{ b }; let b = 1; return $r }\nlet b = { return 2 }"),
        ["let b", "let a"]
    );
    assert_eq!(
        phrases_of("let a = { if $[1 == 1] { b } else { return 1 } }\nlet b = { return 2 }"),
        ["let b", "let a"]
    );
}

/// A stretch shadows the session's `f` across the whole stretch, so `g`'s
/// `f` is the stretch's own.
#[test]
fn a_stretch_shadows_a_session_binding() {
    assert_eq!(
        phrases_in(&["f"], "let g = { f }\nlet f = { return 1 }"),
        ["let f", "let g"]
    );
}

/// A block that names a block defined past its stretch is refused at the
/// reference: an otherwise unbound head or `$name`, a prelude name, and a
/// name bound by an enclosing body alike.
#[test]
fn a_block_naming_a_block_past_its_stretch_is_refused() {
    for (src, at) in [
        (
            "let main = { helper }\necho ready\nlet helper = { echo help }",
            "helper }",
        ),
        (
            "let main = { return $helper }\necho ready\nlet helper = { echo help }",
            "$helper",
        ),
        (
            "let main = { last [1] }\necho ready\nlet last = { |xs| return 0 }",
            "last [",
        ),
        (
            "let f = { return 1 }\nlet g = {\n  let a = { f }\n  echo x\n  let f = { return 2 }\n  a\n}",
            "f }\n  echo",
        ),
    ] {
        let ast = parse(src).expect("parse");
        let err = elaborate(&ast, [], None, &mut no_modules).expect_err(src);
        let CompileError::Parse(err) = err else {
            panic!("expected an elaboration refusal: {err:?}");
        };
        let span = err.span.expect("the refusal carries the reference's span");
        assert!(src[span.start as usize..].starts_with(at), "{src}");
    }
}

/// An earlier top-level run's binding is outside the list too.
#[test]
fn a_session_binding_does_not_lift_the_refusal() {
    let src = "let main = { helper }\necho ready\nlet helper = { echo help }";
    let ast = parse(src).expect("parse");
    assert!(elaborate(&ast, [Name::from("helper")], None, &mut no_modules).is_err());
}

/// Bound above in the same body, the name is that binding: a `let` of the
/// list, or the parameter of the block the list is the body of.  A plain
/// statement's reference is no block's, so it stays what it was.
#[test]
fn a_name_bound_above_in_the_same_body_is_not_refused() {
    assert_eq!(
        phrases_of("let limit = 10\nlet check = { return $limit }\nlet limit = { return 20 }"),
        ["let limit", "let check", "let limit"]
    );
    assert_eq!(
        phrases_of(
            "let f = { |helper| let main = { helper }; echo x; let helper = { return 1 }; main }"
        ),
        ["let f"]
    );
    assert_eq!(
        phrases_of("echo $b\nlet b = { return 1 }"),
        ["run", "let b"]
    );
}

fn is_home_tilde(comp: &Comp) -> bool {
    comp.item == CompKind::Tilde(TildePath { suffix: None })
}

/// The hoisted read and what follows it, from `comp`'s outermost bind.
fn hoisted(comp: &Comp) -> (&Comp, &Pattern, &Comp) {
    let CompKind::Bind {
        comp: rhs,
        pattern,
        rest,
        ..
    } = &comp.item
    else {
        panic!("expected a Bind over a hoisted read, got {:?}", comp.item);
    };
    (rhs, pattern, rest)
}

#[test]
fn scope_options_are_record_fields_with_written_order_hoists() {
    for form in ["within", "grant"] {
        let src = format!("{form} [z: !$first, a: !$second] {{ return () }}");
        let ast = parse(&src).expect("parse");
        let comp = elaborate_one(&ast, [], None);
        let mut rest = comp.as_ref();
        let mut values = Vec::new();
        for name in ["first", "second"] {
            let (rhs, pattern, next) = hoisted(rest);
            assert_eq!(rhs.item, CompKind::Force(Val::Variable(name.into())));
            let Pattern::Name(tmp) = pattern else {
                panic!("expected a named temporary, got {pattern:?}");
            };
            values.push(Val::Variable(tmp.clone()));
            rest = next;
        }
        let fields = match &rest.item {
            CompKind::Within { opts, .. } => opts,
            CompKind::Grant { caps, .. } => caps,
            other => panic!("expected a scope form, got {other:?}"),
        };
        let fields = fields.shape();
        assert_eq!(fields.len(), 2);
        for ((key, value), (label, operand, expected)) in fields
            .iter()
            .zip([("a", "!$second", &values[1]), ("z", "!$first", &values[0])])
        {
            assert_eq!(key.as_ref(), label);
            assert_eq!(&value.item, expected);
            assert_eq!(&src[value.span.expect("value span").range()], operand);
        }
    }
}

#[test]
fn empty_scope_options_are_empty_records() {
    for src in ["within [] { return () }", "grant [] { return () }"] {
        let ast = parse(src).expect("parse");
        let comp = elaborate_one(&ast, [], None);
        let fields = match &comp.item {
            CompKind::Within { opts, .. } => opts,
            CompKind::Grant { caps, .. } => caps,
            other => panic!("expected a scope form, got {other:?}"),
        };
        assert!(fields.shape().is_empty());
    }
}

#[test]
fn a_literal_writing_a_key_twice_is_refused_at_each_later_value() {
    use crate::typecheck::TypeErrorKind;
    for (src, key, later) in [
        (
            "return [x: 1, x: 'two', x: 3]",
            "x",
            ["'two'", "3"].as_slice(),
        ),
        ("return [:, a: 1, a: 2]", "a", ["2"].as_slice()),
    ] {
        let ast = parse(src).expect("parse");
        let error = elaborate(&ast, [], None, &mut no_modules).expect_err(src);
        let CompileError::Types(errors) = error else {
            panic!("expected duplicate-field refusals: {error:?}");
        };
        let found: Vec<_> = errors
            .iter()
            .map(|error| {
                assert!(
                    matches!(&error.kind, TypeErrorKind::DuplicateField { label } if label == key),
                    "{error:?}"
                );
                &src[error.pos.expect("a span").range()]
            })
            .collect();
        assert_eq!(found, later, "{src}");
    }
}

#[test]
fn an_empty_handler_map_is_preserved_as_an_option() {
    let ast = parse("within [handlers: [:]] { return () }").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::Within { opts, .. } = &comp.item else {
        panic!("expected Within, got {:?}", comp.item);
    };
    let [(key, value)] = opts.shape().iter().collect::<Vec<_>>()[..] else {
        panic!("expected one option, got {opts:?}");
    };
    assert_eq!(key.as_ref(), "handlers");
    let Val::Map(entries) = &value.item else {
        panic!("expected handler map, got {:?}", value.item);
    };
    assert!(entries.shape().is_empty());
}

#[test]
fn tilde_path_hoists_one_tilde() {
    let ast = parse("echo ~/x").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let (rhs, _, rest) = hoisted(&comp);
    assert_eq!(
        rhs.item,
        CompKind::Tilde(TildePath {
            suffix: Some("/x".into())
        })
    );
    assert!(matches!(rest.item, CompKind::Exec(_)));
}

#[test]
fn leading_tilde_in_a_string_interpolates_the_home_tilde() {
    let ast = parse(r#""~/x""#).expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let (rhs, pattern, rest) = hoisted(&comp);
    assert!(is_home_tilde(rhs), "got {:?}", rhs.item);
    let Pattern::Name(tmp) = pattern else {
        panic!("expected a named temporary, got {pattern:?}");
    };
    let (render, pattern, rest) = hoisted(rest);
    assert_eq!(
        render.item,
        CompKind::Prim(crate::ir::Prim::Render(Val::Variable(tmp.clone())))
    );
    assert_eq!(render.span, comp.span);
    let Pattern::Name(rendered) = pattern else {
        panic!("expected a named temporary, got {pattern:?}");
    };
    let CompKind::Prim(crate::ir::Prim::Concat(parts)) = &rest.item else {
        panic!("expected Prim(Concat(_)), got {:?}", rest.item);
    };
    assert_eq!(rest.span, comp.span);
    assert_eq!(
        parts.as_ref(),
        [Val::Variable(rendered.clone()), Val::String("/x".into())]
    );
}

#[test]
fn interpolation_hoists_all_parts_before_rendering() {
    let ast = parse(r#""!$a!$b""#).expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let mut rest = comp.as_ref();
    let mut operands = Vec::new();
    for name in ["a", "b"] {
        let (rhs, pattern, next) = hoisted(rest);
        assert_eq!(rhs.item, CompKind::Force(Val::Variable(name.into())));
        let Pattern::Name(tmp) = pattern else {
            panic!("expected a named temporary, got {pattern:?}");
        };
        operands.push(Val::Variable(tmp.clone()));
        rest = next;
    }
    let mut rendered = Vec::new();
    for operand in operands {
        let (rhs, pattern, next) = hoisted(rest);
        assert_eq!(rhs.item, CompKind::Prim(crate::ir::Prim::Render(operand)));
        assert_eq!(rhs.span, comp.span);
        let Pattern::Name(tmp) = pattern else {
            panic!("expected a named temporary, got {pattern:?}");
        };
        rendered.push(Val::Variable(tmp.clone()));
        rest = next;
    }
    assert_eq!(
        rest.item,
        CompKind::Prim(crate::ir::Prim::Concat(rendered.into()))
    );
    assert_eq!(rest.span, comp.span);
}

#[test]
fn a_single_interpolation_part_still_concatenates() {
    let ast = parse(r#""$x""#).expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let (rhs, pattern, rest) = hoisted(&comp);
    assert_eq!(
        rhs.item,
        CompKind::Prim(crate::ir::Prim::Render(Val::Variable("x".into())))
    );
    let Pattern::Name(tmp) = pattern else {
        panic!("expected a named temporary, got {pattern:?}");
    };
    assert_eq!(
        rest.item,
        CompKind::Prim(crate::ir::Prim::Concat(
            vec![Val::Variable(tmp.clone())].into()
        ))
    );
    assert_eq!([rhs.span, rest.span], [comp.span; 2]);
}

#[test]
fn let_of_lone_tilde_reads_rather_than_runs() {
    let ast = parse("let h = ~").expect("parse");
    let top = elaborate(&ast, [], None, &mut no_modules).expect("elaborate");
    let Phrase::Define { comp, .. } = &top[0].item else {
        panic!("expected a Define, got {:?}", top[0].item);
    };
    let (rhs, _, rest) = hoisted(comp);
    assert!(is_home_tilde(rhs), "got {:?}", rhs.item);
    assert!(matches!(rest.item, CompKind::Return(Val::Variable(_))));
}

/// A literal with no spread stays value syntax; one with a spread is a
/// computation, hoisted like any other under `to_val`.
#[test]
fn a_spread_literal_is_a_prim_and_a_plain_one_a_value() {
    let ast = parse("return [1, $x]").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    assert!(
        matches!(&comp.item, CompKind::Return(Val::List(_))),
        "expected Return(Val::List(_)), got {:?}",
        comp.item
    );

    let ast = parse("return [1, ...$xs]").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::Bind {
        comp: rhs, rest, ..
    } = &comp.item
    else {
        panic!(
            "expected a Bind over the hoisted assembly, got {:?}",
            comp.item
        );
    };
    assert!(
        matches!(rhs.item, CompKind::Prim(Prim::List(_))),
        "expected Prim(List(_)), got {:?}",
        rhs.item
    );
    assert!(
        matches!(&rest.item, CompKind::Return(Val::Variable(_))),
        "expected the rest to return the hoisted temporary, got {:?}",
        rest.item
    );
}

/// An arm is a literal block or a name holding one: anything else would be
/// hoisted, and so run before the form chose.
#[test]
fn an_arm_that_would_hoist_is_refused() {
    for src in [
        "if true \"a$[1 + 1]\" else { return () }",
        "case `a () [`a: !{mk}]",
    ] {
        let ast = parse(src).expect("parse");
        let err = elaborate(&ast, [], None, &mut no_modules).expect_err(src);
        let CompileError::Parse(err) = err else {
            panic!("expected an elaboration refusal: {err:?}");
        };
        assert!(
            err.message.contains("an arm is a block"),
            "{src}: {}",
            err.message
        );
    }
    let ast = parse("let h = { return 1 }; if true $h else { return 2 }").expect("parse");
    assert!(
        elaborate(&ast, [], None, &mut no_modules).is_ok(),
        "a name holding a block is an arm"
    );
}

/// Literal arms unwrap to their computations, held values wrap in `Force`,
/// and an `else`-less `if` discards its lone arm's result.
#[test]
fn arms_are_computations_and_a_lone_arm_returns_unit() {
    let ast = parse("if true { echo hi }").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::If { then, else_, .. } = &comp.item else {
        panic!("expected an if, got {:?}", comp.item);
    };
    assert!(
        matches!(&then.item, CompKind::Seq { rest, .. } if rest.item == CompKind::Return(Val::Unit)),
        "the lone arm is wrapped to discard its result, got {:?}",
        then.item
    );
    assert_eq!(else_.item, CompKind::Return(Val::Unit));

    let ast = parse("if true $h else { return 2 }").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::If { then, else_, .. } = &comp.item else {
        panic!("expected an if, got {:?}", comp.item);
    };
    assert_eq!(then.item, CompKind::Force(Val::Variable("h".into())));
    assert_eq!(else_.item, CompKind::Return(Val::Int(2)));

    let ast = parse("case `a () [`a: { |p| return $p }]").expect("parse");
    let comp = elaborate_one(&ast, [], None);
    let CompKind::Case { arms, .. } = &comp.item else {
        panic!("expected a case, got {:?}", comp.item);
    };
    assert!(
        matches!(&arms[0].body.item, CompKind::Lam { param, .. } if param.as_ref() == "p"),
        "expected an unwrapped lambda arm, got {:?}",
        arms[0].body.item
    );
}
