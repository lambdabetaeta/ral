use super::{bind_block, handle, image};
use crate::builtin::BuiltinEntry;
use crate::data::json::{JsonDocument, decode_structural};
use crate::ir::{Comp, CompKind, Val};
use crate::marshal::Marshalled;
use crate::marshal::flat::{Flat, FlatScalar, Row};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{Binding, Env, Value, View, captured};
use crate::test_helper::{self, core_shell};
use crate::ty::{Binders, CompTy, Kind, Ty};
use std::sync::{Arc, Barrier, Weak};

fn environment(name: &str, value: Value) -> Env {
    let binding = Binding {
        value,
        scheme: None,
    };
    Env::from_bindings(vec![(name.into(), binding)]).unwrap()
}

/// `{ return $name }` over `env`.
fn capture(name: &str, env: &Env) -> Value {
    let body = CompKind::Return(Val::Variable(name.into()));
    Value::thunk(Arc::new(Comp::synthetic(body)), env)
}

/// `{ return $n₁; …; return $nₖ; return () }` over `env`, capturing all of it.
fn discarding(env: &Env) -> Value {
    let unit = Comp::synthetic(CompKind::Return(Val::Unit));
    let body = env.names().fold(unit, |rest, name| {
        let first = CompKind::Return(Val::Variable(name.clone()));
        Comp::synthetic(CompKind::Seq {
            first: Arc::new(Comp::synthetic(first)),
            rest: Arc::new(rest),
        })
    });
    Value::thunk(Arc::new(body), env)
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

fn flat(parent: &Marshalled) -> Flat {
    decode_structural(JsonDocument::parse(&parent.0).unwrap().root()).unwrap()
}

/// `value` as a child receives it, inside a capture.
fn crossed(value: Value) -> Value {
    let mut shell = core_shell();
    let holder = discarding(&environment("value", value));
    bind_block(&mut shell, "held", holder);
    let image = image(&shell.marshal(&SpawnGrant::Inherit));
    let held = captured(image.env.get("held")).get("value").unwrap();
    held.clone()
}

#[test]
fn rows_are_shared_by_allocation_not_contents() {
    let mut shell = core_shell();
    let list = Value::list(vec![Value::withheld("h")]);
    let twin = Value::list(vec![Value::withheld("h")]);
    let map = Value::map(vec![("x".into(), list.clone())]);
    let map_twin = Value::map(vec![("x".into(), list.clone())]);
    let env = environment("list", list.clone());
    let env_twin = environment("list", list.clone());
    let lists = Binders::close(|b| Ty::list(handle(b)));
    let maps = Binders::close(|b| Ty::map(Ty::list(handle(b))));
    let blocks = Binders::close(|b| Ty::thunk(CompTy::pure(Ty::list(handle(b)))));
    for (name, value, scheme) in [
        ("list", list.clone(), &lists),
        ("list_alias", list, &lists),
        ("list_twin", twin, &lists),
        ("map", map.clone(), &maps),
        ("map_alias", map, &maps),
        ("map_twin", map_twin, &maps),
        ("block", capture("list", &env), &blocks),
        ("block_alias", capture("list", &env), &blocks),
        ("block_twin", capture("list", &env_twin), &blocks),
    ] {
        shell.set_var(name.into(), value, scheme.clone());
    }
    let parent = shell.marshal(&SpawnGrant::Inherit);
    let rows = flat(&parent).rows.len();
    assert_eq!(rows, 7, "two of each kind, and the session");

    let image = image(&parent);
    let get = |name| image.env.get(name).unwrap();
    let list = list_addr(get("list"));
    assert_eq!(list, list_addr(get("list_alias")));
    assert_ne!(list, list_addr(get("list_twin")));
    assert_eq!(map_addr(get("map")), map_addr(get("map_alias")));
    assert_ne!(map_addr(get("map")), map_addr(get("map_twin")));
    let env = |name| captured(Some(get(name)));
    assert!(env("block").ptr_eq(env("block_alias")));
    assert!(!env("block").ptr_eq(env("block_twin")));
    for name in ["block", "block_twin"] {
        assert_eq!(list, list_addr(env(name).get("list").unwrap()));
    }
    let View::Map(entries) = get("map_twin").view() else {
        panic!("the map stays a map");
    };
    assert_eq!(list, list_addr(entries.get("x").unwrap()));
}

#[test]
fn empty_containers_intern_to_one_row_per_kind() {
    let mut shell = core_shell();
    let lists = Binders::close(|b| Ty::list(Ty::var(b.ty(Kind::Any))));
    let maps = Binders::close(|b| Ty::map(Ty::var(b.ty(Kind::Any))));
    shell.set_var("l1".into(), Value::EMPTY_LIST, lists.clone());
    shell.set_var("l2".into(), Value::list(Vec::new()), lists);
    shell.set_var("m1".into(), Value::EMPTY_MAP, maps.clone());
    shell.set_var("m2".into(), Value::map(Vec::new()), maps);
    let parent = shell.marshal(&SpawnGrant::Inherit);
    let rows = flat(&parent).rows.len();
    assert_eq!(rows, 3, "one empty list, one empty map, and the session");
    let image = image(&parent);
    assert_eq!(list_addr(image.env.get("l2").unwrap()), 0);
    assert_eq!(map_addr(image.env.get("m2").unwrap()), 0);
}

#[test]
fn definitions_that_capture_all_before_them_cost_a_row_each() {
    let mut shell = core_shell();
    for i in 0..20 {
        let block = discarding(&shell.env);
        bind_block(&mut shell, &format!("d{i}"), block);
    }
    let parent = shell.marshal(&SpawnGrant::Inherit);
    assert_eq!(flat(&parent).rows.len(), 20);
    let image = image(&parent);
    for i in 0..20 {
        assert_eq!(captured(image.env.get(&format!("d{i}"))).len(), i);
    }
}

#[test]
fn the_session_row_holds_no_prelude_binding_and_an_empty_capture_no_row() {
    let mut shell = test_helper::fresh_shell();
    let unit = Comp::synthetic(CompKind::Return(Val::Unit));
    let block = Value::thunk(Arc::new(unit), &shell.env);
    bind_block(&mut shell, "mine", block);
    let flat = flat(&shell.marshal(&SpawnGrant::Inherit));
    let [Row::Env(entries)] = flat.rows.as_slice() else {
        panic!("only the session has a row");
    };
    let [(name, binding)] = entries.as_slice() else {
        panic!("only `mine` is the session's own");
    };
    assert_eq!(name, "mine");
    assert!(matches!(
        binding.value.scalar,
        FlatScalar::Thunk { env: None, .. }
    ));
}

#[test]
fn marshalling_a_projected_closure_ships_no_sibling_fields() {
    let mut shell = core_shell();
    let source = "let f = !{ let tiny = 1; let huge = 'sibling'; let r = [f: { return $tiny }, blob: $huge]; return $r[f] }";
    shell
        .run(crate::protocol::Run::captured(
            source,
            crate::source::SourceOrigin::named("<test>"),
        ))
        .expect_ran()
        .into_settled()
        .unwrap();
    let parent = shell.marshal(&SpawnGrant::Inherit);
    let rows = serde_json::to_string(&flat(&parent).rows).unwrap();
    assert!(!rows.contains("sibling"), "{rows}");
    let image = image(&parent);
    let env = captured(image.env.get("f"));
    assert!(env.names().map(|name| &**name).eq(["tiny"]));
}

fn on_a_tiny_stack(f: impl FnOnce() + Send) {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn_scoped(scope, f)
            .unwrap()
            .join()
            .expect("the work fits on a 256 KiB stack");
    });
}

/// Drop four aliases of `value` at once, each on a tiny stack.
fn release_concurrently(value: &mut Value) {
    let value = std::mem::replace(value, Value::UNIT);
    let aliases = [value.clone(), value.clone(), value.clone(), value];
    let barrier = Barrier::new(aliases.len());
    std::thread::scope(|scope| {
        for alias in aliases {
            let barrier = &barrier;
            scope.spawn(move || {
                on_a_tiny_stack(move || {
                    barrier.wait();
                    drop(alias);
                });
            });
        }
    });
}

fn builtin_owner(value: &Value) -> Weak<BuiltinEntry> {
    let View::Builtin(entry) = value.view() else {
        panic!("the foot stays a builtin");
    };
    Arc::downgrade(entry)
}

#[test]
fn deep_lists_maps_and_captures_cross_and_drop_on_a_tiny_stack() {
    const DEPTH: usize = 2_500;
    on_a_tiny_stack(|| {
        let builtins = test_helper::core_runtime().builtins;
        let scalar = Value::builtin(Arc::new(builtins.get("has").unwrap()));
        let sent = builtin_owner(&scalar);
        let mut value = (0..DEPTH).fold(scalar, |tail, _| {
            let block = capture("tail", &environment("tail", tail));
            Value::list(vec![Value::map(vec![("block".into(), block)])])
        });
        let mut back = crossed(value.clone());
        let mut cursor = &back;
        for _ in 0..DEPTH {
            let View::List(items) = cursor.view() else {
                panic!("the list stays a list");
            };
            let View::Map(entries) = items.get(0).unwrap().view() else {
                panic!("the map stays a map");
            };
            cursor = captured(entries.get("block")).get("tail").unwrap();
        }
        let received = builtin_owner(cursor);
        release_concurrently(&mut value);
        release_concurrently(&mut back);
        assert!(sent.upgrade().is_none());
        assert!(received.upgrade().is_none());
    });
}

#[test]
fn a_deep_tag_spine_crosses_flat_and_drops_on_a_tiny_stack() {
    const DEPTH: usize = 10_000;
    on_a_tiny_stack(|| {
        let scalar = capture("x", &environment("x", Value::int(7)));
        let mut value = (0..DEPTH).fold(scalar, |inner, _| Value::variant("deep", Some(inner)));
        let mut back = crossed(value.clone());
        let (labels, scalar) = back.peel_variants();
        assert_eq!(labels.len(), DEPTH);
        assert_eq!(captured(Some(scalar)).get("x"), Some(&Value::int(7)));
        drop(labels);
        release_concurrently(&mut value);
        release_concurrently(&mut back);
    });
}
