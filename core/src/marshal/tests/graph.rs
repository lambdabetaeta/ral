use crate::builtin::BuiltinEntry;
use crate::data::json::{JsonDocument, decode_structural};
use crate::ir::{Comp, CompKind, Val};
use crate::marshal::wire::{self, Foot, Row, Wire, WireValue};
use crate::marshal::{Marshalled, read};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{Binding, Env, Mooring, Value, View, deep_block_chain};
use crate::source::Spanned;
use crate::ty::{Binders, CompTy, Grade, Kind, Scheme, Ty};
use crate::{Shell, test_helper};
use std::sync::{Arc, Barrier, Weak};

/// A withheld handle never succeeds, so it has every handle type.
fn handle(b: &mut Binders) -> Ty {
    Ty::handle(Grade::Var(b.grade()), Ty::var(b.ty(Kind::Any)))
}

fn mono(ty: Ty) -> Arc<Scheme> {
    Binders::close(|_| ty)
}

/// `{ return $n₁; …; return $nₖ; return () }` over `env`: a `U(F Unit)`
/// capturing all of `env`, whatever it holds.
fn discarding(env: &Env) -> Value {
    let body = env.names().fold(
        Comp::synthetic(CompKind::Return(Val::Unit)),
        |rest, name| {
            Comp::synthetic(CompKind::Seq {
                first: Arc::new(Comp::synthetic(CompKind::Return(Val::Variable(
                    name.clone(),
                )))),
                rest: Arc::new(rest),
            })
        },
    );
    Value::thunk(Arc::new(body), env)
}

/// Bind `held`, a typed session block whose capture row holds `value`
/// unschemed: the graph under test need not be typable.
fn hold(shell: &mut Shell, value: Value) {
    shell.set_var(
        "held".into(),
        discarding(&environment("value", value)),
        mono(Ty::thunk(CompTy::pure(Ty::unit()))),
    );
}

fn held(env: &Env) -> &Value {
    captured(env.get("held").expect("held"))
        .get("value")
        .expect("the holder keeps its value")
}

fn environment(name: &str, value: Value) -> Env {
    Env::from_bindings(vec![(
        name.into(),
        Binding {
            value,
            scheme: None,
        },
    )])
    .expect("one distinct binding")
}

fn capture(name: &str, env: &Env) -> Value {
    Value::thunk(
        Arc::new(Spanned::synthetic(CompKind::Return(Val::Variable(
            name.into(),
        )))),
        env,
    )
}

fn list_addr(value: &Value) -> usize {
    let View::List(list) = value.view() else {
        panic!("expected a list");
    };
    list.alloc_addr()
}

fn map_addr(value: &Value) -> usize {
    let View::Map(map) = value.view() else {
        panic!("expected a map");
    };
    map.alloc_addr()
}

fn captured(value: &Value) -> &Env {
    let View::Thunk { env, .. } = value.view() else {
        panic!("expected a captured block");
    };
    env
}

fn supplied_slice(value: &Value) -> &[Value] {
    let View::Builtin { supplied, .. } = value.view() else {
        panic!("expected a partial builtin");
    };
    assert!(!supplied.is_empty(), "expected a partial builtin");
    supplied
}

fn check_wire_value(value: &WireValue, before: usize) {
    match &value.foot {
        Foot::List(id)
        | Foot::Map(id)
        | Foot::Thunk { env: Some(id), .. }
        | Foot::Builtin {
            supplied: Some(id), ..
        } => {
            assert!(
                usize::try_from(*id).expect("RowId fits in usize") < before,
                "a row names only earlier rows"
            );
        }
        Foot::Unit
        | Foot::Bool(_)
        | Foot::Int(_)
        | Foot::Float(_)
        | Foot::String(_)
        | Foot::Bytes(_)
        | Foot::Thunk { env: None, .. }
        | Foot::Builtin { supplied: None, .. }
        | Foot::Handle(_) => {}
    }
}

fn wire(parent: &Marshalled) -> Wire {
    let document = JsonDocument::parse(&parent.0).expect("marshalled JSON");
    let wire: Wire = decode_structural(document.root()).expect("marshalled structure");
    for (before, row) in wire.rows.iter().enumerate() {
        match row {
            Row::Env(entries) => {
                for (_, binding) in entries {
                    check_wire_value(&binding.value, before);
                }
            }
            Row::List(items) => {
                for item in items {
                    check_wire_value(item, before);
                }
            }
            Row::Map(entries) => {
                for (_, value) in entries {
                    check_wire_value(value, before);
                }
            }
        }
    }
    wire
}

fn round_trip(value: &Value) -> Value {
    let mut shell = test_helper::core_shell();
    hold(&mut shell, value.clone());
    let parent = shell.marshal(&SpawnGrant::Inherit).expect("marshal graph");
    let (image, _) = read(&shell.session.runtime, &parent).expect("read graph");
    held(&image.env).clone()
}

fn small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(f)
        .expect("spawn small-stack thread")
        .join()
        .expect("marshal, read and runtime drop fit on a 256 KiB stack");
}

fn release_concurrently(value: Value) {
    let aliases = [value.clone(), value.clone(), value.clone(), value];
    let barrier = Arc::new(Barrier::new(aliases.len()));
    let threads: Vec<_> = aliases
        .into_iter()
        .map(|value| {
            let barrier = Arc::clone(&barrier);
            std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(move || {
                    barrier.wait();
                    drop(value);
                })
                .expect("spawn concurrent runtime drop")
        })
        .collect();
    for thread in threads {
        thread.join().expect("concurrent runtime drop completes");
    }
}

fn marker() -> (Value, Weak<BuiltinEntry>) {
    let entry = Arc::new(
        test_helper::core_runtime()
            .builtins
            .get("has")
            .expect("has builtin"),
    );
    let weak = Arc::downgrade(&entry);
    (Value::builtin(entry), weak)
}

fn builtin_owner(value: &Value) -> Weak<BuiltinEntry> {
    let View::Builtin { entry, .. } = value.view() else {
        panic!("the chain's builtin foot survives");
    };
    Arc::downgrade(entry)
}

#[test]
fn environments_are_interned_by_allocation_not_contents() {
    let mut shell = test_helper::core_shell();
    let shared = environment("x", Value::int(7));
    let distinct = environment("x", Value::int(7));
    assert!(!shared.ptr_eq(&distinct));
    for (name, env) in [("a", &shared), ("b", &shared), ("c", &distinct)] {
        shell.set_var(
            name.into(),
            capture("x", env),
            mono(Ty::thunk(CompTy::pure(Ty::int()))),
        );
    }

    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    assert_eq!(encoded.rows.len(), 3, "two captures and the session");
    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    let a = captured(image.env.get("a").unwrap());
    let b = captured(image.env.get("b").unwrap());
    let c = captured(image.env.get("c").unwrap());
    assert!(a.ptr_eq(b), "aliases still share their capture");
    assert!(!a.ptr_eq(c), "equal but distinct captures stay distinct");
}

#[test]
fn built_collections_share_a_row_by_allocation_not_contents() {
    let mut shell = test_helper::core_shell();
    let withheld = Value::withheld("h");
    let list = Value::list(vec![withheld.clone()]);
    let map = Value::map(vec![("x".into(), list.clone())]);
    let other_map = Value::map(vec![("x".into(), list.clone())]);
    let lists = Binders::close(|b| Ty::list(handle(b)));
    let maps = Binders::close(|b| Ty::map(Ty::list(handle(b))));
    for (name, value, scheme) in [
        ("list", list.clone(), &lists),
        ("list_alias", list, &lists),
        ("other_list", Value::list(vec![withheld]), &lists),
        ("map", map.clone(), &maps),
        ("map_alias", map, &maps),
        ("other_map", other_map, &maps),
    ] {
        shell.set_var(name.into(), value, scheme.clone());
    }
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    assert_eq!(encoded.rows.len(), 5, "two lists, two maps and the session");

    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    let list_id = |name| list_addr(image.env.get(name).unwrap());
    let map_id = |name| map_addr(image.env.get(name).unwrap());
    assert_ne!(list_id("list"), 0);
    assert_eq!(list_id("list"), list_id("list_alias"));
    assert_ne!(list_id("list"), list_id("other_list"));
    assert_ne!(map_id("map"), 0);
    assert_eq!(map_id("map"), map_id("map_alias"));
    assert_ne!(map_id("map"), map_id("other_map"));
    for name in ["map", "map_alias", "other_map"] {
        let View::Map(entries) = image.env.get(name).unwrap().view() else {
            panic!("{name} stays a map");
        };
        let element = entries.get("x").unwrap();
        assert_eq!(list_addr(element), list_id("list"));
    }
}

#[test]
fn empty_containers_intern_to_one_row_per_kind() {
    let mut shell = test_helper::core_shell();
    let lists = Binders::close(|b| Ty::list(Ty::var(b.ty(Kind::Any))));
    let maps = Binders::close(|b| Ty::map(Ty::var(b.ty(Kind::Any))));
    shell.set_var("l1".into(), Value::EMPTY_LIST, lists.clone());
    shell.set_var("l2".into(), Value::list(Vec::new()), lists);
    shell.set_var("m1".into(), Value::EMPTY_MAP, maps.clone());
    shell.set_var("m2".into(), Value::map(Vec::new()), maps);
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    assert_eq!(
        encoded.rows.len(),
        3,
        "one empty list, one empty map, and the session"
    );
    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    assert_eq!(list_addr(image.env.get("l1").unwrap()), 0);
    assert_eq!(list_addr(image.env.get("l2").unwrap()), 0);
    assert_eq!(map_addr(image.env.get("m1").unwrap()), 0);
    assert_eq!(map_addr(image.env.get("m2").unwrap()), 0);
}

#[test]
fn partial_builtins_share_supplied_slice_by_allocation_across_round_trip() {
    let mut shell = test_helper::core_shell();
    let ran = shell
        .run(crate::protocol::Run::captured(
            "let m = [:, x: 1]; let p = has $m; let a = $p; let b = $p; let c = has $m",
            crate::source::SourceOrigin::named("<partial-alias>"),
        ))
        .expect_ran()
        .into_settled()
        .unwrap();
    assert_eq!(ran, Value::UNIT);

    let before_p = supplied_slice(shell.env.get("p").unwrap()).as_ptr();
    assert_eq!(
        before_p,
        supplied_slice(shell.env.get("a").unwrap()).as_ptr()
    );
    assert_eq!(
        before_p,
        supplied_slice(shell.env.get("b").unwrap()).as_ptr()
    );
    assert_ne!(
        before_p,
        supplied_slice(shell.env.get("c").unwrap()).as_ptr()
    );

    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    assert_eq!(
        encoded.rows.len(),
        4,
        "one map, two supplied slices and the session"
    );

    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    let p = supplied_slice(image.env.get("p").unwrap());
    let a = supplied_slice(image.env.get("a").unwrap());
    let b = supplied_slice(image.env.get("b").unwrap());
    let c = supplied_slice(image.env.get("c").unwrap());
    assert_eq!(p.as_ptr(), a.as_ptr());
    assert_eq!(a.as_ptr(), b.as_ptr());
    assert_ne!(a.as_ptr(), c.as_ptr());
    let m_addr = map_addr(image.env.get("m").unwrap());
    assert_ne!(m_addr, 0);
    assert_eq!(map_addr(&a[0]), m_addr);
    assert_eq!(map_addr(&c[0]), m_addr);
}

#[test]
fn a_built_list_crosses_as_a_list_row() {
    let mut shell = test_helper::core_shell();
    hold(
        &mut shell,
        Value::list(vec![Value::withheld("h"), Value::int(7)]),
    );
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    let [Row::List(items), Row::Env(holder), Row::Env(_)] = encoded.rows.as_slice() else {
        panic!("the list's row, its holder's and the session's");
    };
    assert!(matches!(
        items.as_slice(),
        [
            WireValue {
                tags: t0,
                foot: Foot::Handle(title),
            },
            WireValue {
                tags: t1,
                foot: Foot::Int(7),
            },
        ] if t0.is_empty() && title == "h" && t1.is_empty()
    ));
    let [(_, binding)] = holder.as_slice() else {
        panic!("the holder captures the list alone");
    };
    assert!(matches!(
        binding,
        wire::Binding {
            value: WireValue {
                tags,
                foot: Foot::List(0),
            },
            ..
        } if tags.is_empty()
    ));

    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    let View::List(items) = held(&image.env).view() else {
        panic!("the list stays a list");
    };
    assert!(matches!(items.get(0).unwrap().view(), View::Handle(_)));
    assert_eq!(items.get(1).unwrap().as_int(), Some(7));
}

#[test]
fn forty_definitions_write_forty_rows_not_exponentially_many() {
    let mut shell = test_helper::core_shell();
    for i in 0..40 {
        let block = discarding(&shell.env);
        shell.set_var(
            format!("d{i}"),
            block,
            mono(Ty::thunk(CompTy::pure(Ty::unit()))),
        );
    }
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    assert_eq!(wire(&parent).rows.len(), 40);
    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    assert_eq!(image.env.len(), 40);
    for i in 0..40 {
        assert_eq!(captured(image.env.get(&format!("d{i}")).unwrap()).len(), i);
    }
}

#[test]
fn one_built_list_captured_by_three_closures_is_written_once() {
    let mut shell = test_helper::core_shell();
    let list = Value::list(vec![Value::withheld("h")]);
    let env = environment("list", list.clone());
    shell.set_var("list".into(), list, Binders::close(|b| Ty::list(handle(b))));
    for name in ["a", "b", "c"] {
        shell.set_var(
            name.into(),
            capture("list", &env),
            Binders::close(|b| Ty::thunk(CompTy::pure(Ty::list(handle(b))))),
        );
    }
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    assert_eq!(
        wire(&parent).rows.len(),
        3,
        "one list, one capture and the session"
    );
    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    let root = list_addr(image.env.get("list").unwrap());
    assert_ne!(root, 0);
    for name in ["a", "b", "c"] {
        let captured_list = captured(image.env.get(name).unwrap()).get("list").unwrap();
        assert_eq!(list_addr(captured_list), root);
    }
}

#[test]
fn an_empty_capture_names_no_row() {
    let mut shell = test_helper::core_shell();
    shell.set_var("unused".into(), Value::int(7), mono(Ty::int()));
    let block = Value::thunk(
        Arc::new(Spanned::synthetic(CompKind::Return(Val::Unit))),
        &shell.env,
    );
    assert!(captured(&block).is_empty());
    shell.set_var(
        "block".into(),
        block,
        mono(Ty::thunk(CompTy::pure(Ty::unit()))),
    );
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    let [Row::Env(entries)] = encoded.rows.as_slice() else {
        panic!("only the session has a row");
    };
    let (_, binding) = entries.iter().find(|(name, _)| name == "block").unwrap();
    assert!(matches!(binding.value.foot, Foot::Thunk { env: None, .. }));
}

#[test]
fn the_session_row_carries_no_prelude_binding() {
    let mut shell = crate::shell::boot::boot_shell(
        crate::io::terminal::TerminalState::default(),
        crate::shell::boot::BakedPrelude::runtime(),
        &crate::shell::boot::HostSurface::default(),
        test_helper::process_cwd(),
    )
    .expect("boot with the prelude");
    shell.set_var("only_mine".into(), Value::int(1), mono(Ty::int()));
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    let [Row::Env(entries)] = encoded.rows.as_slice() else {
        panic!("only the session has a row");
    };
    assert_eq!(
        entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["only_mine"]
    );
}

#[test]
fn marshalling_a_projected_closure_ships_no_sibling_fields() {
    let mut shell = test_helper::core_shell();
    let ran = shell
        .run(crate::protocol::Run::captured(
            "let f = !{ let tiny = 1; let part = 'sibling-blob'; let huge = \"$part$part\"; let r = [f: { return $tiny }, blob: $huge]; return $r[f] }",
            crate::source::SourceOrigin::named("<projected-closure>"),
        ))
        .expect_ran()
        .into_settled()
        .unwrap();
    assert_eq!(ran, Value::UNIT);
    let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
    let encoded = wire(&parent);
    assert_eq!(encoded.rows.len(), 2, "f's capture and the session");
    let rows_json = serde_json::to_string(&encoded.rows).unwrap();
    assert!(!rows_json.contains("huge"));
    assert!(!rows_json.contains("sibling-blob"));
    let doc_text = std::str::from_utf8(parent.0.as_slice()).unwrap();
    assert!(!doc_text.contains("sibling-blobsibling-blob"));
    let (image, _) = read(&shell.session.runtime, &parent).unwrap();
    let env = captured(image.env.get("f").unwrap());
    assert_eq!(env.len(), 1);
    assert_eq!(env.get("tiny"), Some(&Value::int(1)));
    assert!(env.get("huge").is_none());
}

#[test]
fn a_hundred_thousand_blocks_round_trip_and_drop_on_small_stacks() {
    small_stack(|| {
        let (foot, original_owner) = marker();
        let chain = deep_block_chain(100_000, foot);
        let back = round_trip(&chain);
        let mut cursor = &back;
        for _ in 0..100_000 {
            cursor = captured(cursor)
                .get("tail")
                .expect("each block keeps its tail");
        }
        let decoded_owner = builtin_owner(cursor);
        release_concurrently(chain);
        release_concurrently(back);
        assert!(original_owner.upgrade().is_none());
        assert!(decoded_owner.upgrade().is_none());
    });
}

#[test]
fn thirty_thousand_partial_builtins_round_trip_and_drop_on_small_stacks() {
    small_stack(|| {
        let mut shell = test_helper::core_shell();
        let entry = Arc::new(shell.lookup_builtin("has").expect("has builtin"));
        let (mut value, original_owner) = marker();
        for _ in 0..30_000 {
            value = crate::shell::evaluator::apply(
                &Value::builtin(Arc::clone(&entry)),
                vec![value],
                &Mooring::adrift(),
                &mut shell,
            )
            .expect("partial has");
        }
        let back = round_trip(&value);
        let mut cursor = &back;
        for _ in 0..30_000 {
            let View::Builtin { supplied, .. } = cursor.view() else {
                panic!("partial builtin stays a partial builtin");
            };
            assert_eq!(supplied.len(), 1);
            cursor = &supplied[0];
        }
        let decoded_owner = builtin_owner(cursor);
        release_concurrently(value);
        release_concurrently(back);
        assert!(original_owner.upgrade().is_none());
        assert!(decoded_owner.upgrade().is_none());
    });
}

#[test]
fn a_hundred_thousand_built_lists_round_trip_and_drop_on_small_stacks() {
    small_stack(|| {
        let (mut value, original_owner) = marker();
        for _ in 0..100_000 {
            value = Value::list(vec![value]);
        }
        let back = round_trip(&value);
        let mut cursor = &back;
        for _ in 0..100_000 {
            let View::List(items) = cursor.view() else {
                panic!("every list stays a list");
            };
            assert_eq!(items.len(), 1);
            cursor = items.get(0).unwrap();
        }
        let decoded_owner = builtin_owner(cursor);
        release_concurrently(value);
        release_concurrently(back);
        assert!(original_owner.upgrade().is_none());
        assert!(decoded_owner.upgrade().is_none());
    });
}

#[test]
fn ten_thousand_tags_round_trip_flat_on_small_stacks() {
    small_stack(|| {
        for foot in [
            Value::UNIT,
            Value::int(7),
            Value::list(vec![Value::int(7)]),
            Value::withheld("deep tags"),
            capture("x", &environment("x", Value::int(7))),
        ] {
            let shape = foot.shape();
            let mut value = foot;
            for _ in 0..10_000 {
                value = Value::variant("deep", Some(value));
            }
            let mut shell = test_helper::core_shell();
            hold(&mut shell, value.clone());
            let parent = shell.marshal(&SpawnGrant::Inherit).unwrap();
            let encoded = wire(&parent);
            let Row::Env(root) = &encoded.rows[encoded.env.unwrap() as usize] else {
                panic!("the session root is an env row");
            };
            let Foot::Thunk { env: Some(row), .. } = &root[0].1.value.foot else {
                panic!("the holder captures a row");
            };
            let Row::Env(holder) = &encoded.rows[*row as usize] else {
                panic!("the holder's capture is an env row");
            };
            assert_eq!(holder[0].1.value.tags.len(), 10_000);
            drop(encoded);
            let (image, _) = read(&shell.session.runtime, &parent).unwrap();
            let back = held(&image.env).clone();
            drop(image);
            drop(shell);
            let (labels, terminal) = back.peel_variants();
            assert_eq!(labels.len(), 10_000);
            assert!(labels.iter().all(|label| label.as_ref() == "deep"));
            assert_eq!(terminal.shape(), shape);
            drop(labels);
            release_concurrently(value);
            release_concurrently(back);
        }
    });
}

#[test]
fn shared_captures_inside_built_containers_drop_on_small_stacks() {
    small_stack(|| {
        let (mut value, original_owner) = marker();
        for _ in 0..30_000 {
            value = Value::list(vec![Value::map(vec![(
                "closure".into(),
                capture("tail", &environment("tail", value)),
            )])]);
        }
        let back = round_trip(&value);
        let mut cursor = &back;
        for _ in 0..30_000 {
            let View::List(items) = cursor.view() else {
                panic!("outer container stays a list");
            };
            let View::Map(entries) = items.get(0).unwrap().view() else {
                panic!("inner container stays a map");
            };
            let View::Thunk { env, .. } = entries.get("closure").unwrap().view() else {
                panic!("the entry stays a capture");
            };
            cursor = env.get("tail").unwrap();
        }
        let decoded_owner = builtin_owner(cursor);
        release_concurrently(value);
        release_concurrently(back);
        assert!(original_owner.upgrade().is_none());
        assert!(decoded_owner.upgrade().is_none());
    });
}
