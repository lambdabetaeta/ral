//! Behavioural oracle for the HM static type checker: what the checker
//! computes and annotates, read off the checker's own data.
//!
//! Every test parses + elaborates a small ral program and runs `typecheck()`.
//! Capture and grade refusals and hints (SPEC §17.6) are checked here too;
//! the broader corpus lives under `tests/reject/` and `tests/accept/`, run by
//! `ral/tests/integration/corpus.rs`.  One test pins an elaborator invariant, read off the
//! same IR.

mod binding_modes;
mod perimeter;
mod prelude;
mod spans;

use ral_core::fact::DecodeCause;
use ral_core::ir::{Comp, CompKind, GroupNode, Phrase, Toplevel, Unchecked, Val};
use ral_core::test_helper::rc_source;
use ral_core::ty::Ty;
use ral_core::typecheck::table::declared;
use ral_core::typecheck::{Form, TypeErrorKind, Unit};
use ral_core::{TypeError, elaborator::elaborate, syntax::parser::parse, typecheck};
use std::sync::Arc;

fn raw_errors(src: &str) -> Vec<TypeError> {
    errors_against(src, &ral_core::HostSurface::default())
}

/// `src` as a session dressed with `surface` sees it.  Almost everything is
/// checked against the bare core table `raw_errors` passes; a name only a host
/// installs must be checked against a surface that carries it, or the checker
/// reads it as an external and answers about something else.
fn errors_against(src: &str, surface: &ral_core::HostSurface) -> Vec<TypeError> {
    let ast = parse(src).unwrap_or_else(|e| panic!("parse error in {src:?}: {e:?}"));
    let comp = elaborate(&ast, [], None, &mut crate::common::no_modules)
        .unwrap_or_else(|e| panic!("elaborate error in {src:?}: {e:?}"));
    typecheck(&comp, crate::common::schemes_for(surface), Unit::Script)
        .err()
        .unwrap_or_default()
}

/// A surface holding `detach`, the value builtin core publishes for a host to install.
#[cfg(unix)]
fn detach_surface() -> ral_core::HostSurface {
    ral_core::HostSurface {
        statics: vec![ral_core::shell::builtins::DETACH_BUILTIN],
        ..Default::default()
    }
}

fn errors(src: &str) -> Vec<String> {
    raw_errors(src)
        .into_iter()
        .map(|e| e.kind.render_message())
        .collect()
}

/// `src` checks cleanly against a session dressed with `surface`.
#[cfg(unix)]
fn ok_against(src: &str, surface: &ral_core::HostSurface) {
    let errs: Vec<_> = errors_against(src, surface)
        .into_iter()
        .map(|e| e.kind.render_message())
        .collect();
    assert!(
        errs.is_empty(),
        "expected no errors in {src:?}, got: {errs:?}"
    );
}

fn has_error(src: &str, fragment: &str) {
    let errs = errors(src);
    assert!(
        errs.iter().any(|e| e.contains(fragment)),
        "expected an error containing {fragment:?} in {src:?}, got: {errs:?}"
    );
}

/// `workers` is data: a row's fields read at their documented types, including
/// the three-state `state` variant (a consumed worker is never listed).
#[test]
fn workers_lists_rows_at_their_documented_types() {
    let errs = errors(
        "let w = workers\n\
         let id = $[$w[0][id] + 1]\n\
         let t = string-replace 'x' 'y' $w[0][title]\n\
         let e = $[$w[0][elapsed] + 1.0]\n\
         let s = case $w[0][state] [\n\
             `running: { |_| return 'run' },\n\
             `stopping: { |_| return 'stop' },\n\
             `ready: { |_| return 'ready' }\n\
         ]",
    );
    assert!(
        errs.is_empty(),
        "a `workers` row must read at its documented types, got: {errs:?}"
    );
}

/// `poll` returns the four-arm lifecycle variant (`running`, `stopping`,
/// `ready`, `consumed`), and a two-arm `pending`/`settled` case is rejected.
#[test]
fn poll_requires_four_lifecycle_arms_and_rejects_old_two_arm_tags() {
    let errs = errors(
        "let h = spawn { return 1 }\n\
         let _ = !{is-done $h}\n\
         let n = case !{poll $h} [\n\
             `running: { |r| let _ = $[$r[elapsed] + 1.0]; return !{length !{lines !{bytes-to-string $r[stdout]}}} },\n\
             `stopping: { |s| let _ = $[$s[elapsed] + 1.0]; return -1 },\n\
             `ready: { |d| let _ = $[$d[elapsed] + 1.0]; case $d[outcome] [`ok: { |v| return $v }, `err: { |_| return -2 }] },\n\
             `consumed: { |c| let _ = $[$c[elapsed] + 1.0]; return -3 }\n\
         ]",
    );
    assert!(
        errs.is_empty(),
        "four-arm `poll` must typecheck cleanly, got: {errs:?}"
    );

    let old_two_arm = "let h = spawn { return 1 }\n\
                       case !{poll $h} [`settled: { |_| return 1 }, `pending: { |_| return 0 }]";
    assert_eq!(codes_of(&raw_errors(old_two_arm)), ["T0030"]);

    let missing_stopping = "let h = spawn { return 1 }\n\
                            case !{poll $h} [\n\
                                `running: { |_| return 0 },\n\
                                `ready: { |_| return 1 },\n\
                                `consumed: { |_| return 2 }\n\
                            ]";
    assert_eq!(codes_of(&raw_errors(missing_stopping)), ["T0030"]);
}

/// `await` produces what its handle's block produces: a command block's
/// handle awaits as a command, whose bind captures its output, and a value
/// block's as its value.
#[test]
fn await_has_its_handles_grade() {
    let top = toplevel_ok(
        "let h = spawn { echo hi }\n\
         let c = { await $h }\n\
         let x = await $h\n\
         return ()",
    );
    assert_eq!(scheme_at(&top, 0), "Handle Command");
    assert_eq!(scheme_at(&top, 1), "Command");
    assert_eq!(scheme_at(&top, 2), "String");
    let top = toplevel_ok("let h = spawn { 1 }\nlet n = await $h\nreturn ()");
    assert_eq!(scheme_at(&top, 0), "Handle (Returns Integer)");
    assert_eq!(scheme_at(&top, 1), "Integer");
}

/// `spawn`'s handle carries its body's producer, titled or not, and its
/// title is a String.
#[test]
fn spawn_is_typed_by_its_body() {
    let top = toplevel_ok("let a = spawn { echo hi }\nlet b = spawn \"t\" { 1 }\nreturn ()");
    assert_eq!(scheme_at(&top, 0), "Handle Command");
    assert_eq!(scheme_at(&top, 1), "Handle (Returns Integer)");
    let errs = raw_errors("spawn 1 { 1 }");
    assert!(
        errs.iter().any(|e| e
            .hint()
            .is_some_and(|h| h.contains("a spawn's title is a String"))),
        "expected a title mismatch, got: {:?}",
        errs.iter()
            .map(|e| e.kind.render_message())
            .collect::<Vec<_>>()
    );
}

/// `gather` passes its body's type through, grade and all.
#[test]
fn gather_passes_its_bodys_type() {
    let top = toplevel_ok("let c = { gather { echo hi } }\nlet n = { gather { 1 } }\nreturn ()");
    assert_eq!(scheme_at(&top, 0), "Command");
    assert_eq!(scheme_at(&top, 1), "Returns Integer");
}

#[test]
fn par_requires_a_value_callback_and_captures_only_on_request() {
    one_error_with_hint(
        "let xs = par { |x| echo $x } [1, 2] 2",
        "T0011",
        COMMAND_VALUE_ARGUMENT_HINT,
    );
    let replay = "let xs = par { |x| echo $x; return () } [1, 2] 2";
    assert_eq!(scheme_at(&toplevel_ok(replay), 0), "[Unit]");
    assert_eq!(captures(replay), 0);

    let capture = "let xs = par { |x| return !{echo $x} } [1, 2] 2";
    assert_eq!(scheme_at(&toplevel_ok(capture), 0), "[String]");
    assert_eq!(captures(capture), 1);
}

#[cfg(unix)]
#[test]
fn a_spread_into_detach_goes_inside_its_argv_list() {
    let surface = detach_surface();
    ok_against(
        "let xs = ['300']; detach #'a long sleep'# /bin/sleep [...$xs]",
        &surface,
    );
    let errs = errors_against(
        "let xs = ['300']; detach #'a long sleep'# /bin/sleep ...$xs",
        &surface,
    );
    assert_eq!(codes_of(&errs), ["T0056"]);
    let hint = errs[0].hint().expect("a spread refusal explains the list");
    assert!(hint.contains("spread inside it, `[...$xs]`"), "{hint}");
}

#[cfg(unix)]
#[test]
fn detach_is_a_first_class_value() {
    let surface = detach_surface();
    ok_against("return $detach", &surface);
    let top = typecheck(
        &toplevel("let f = $detach; let bg = detach 'docs'; return ()"),
        crate::common::schemes_for(&surface),
        Unit::Script,
    )
    .expect("detach can be bound and partially applied");
    assert_eq!(
        scheme_at(&top, 0),
        "String → String → [String] → Returns [desc: String, pid: Integer]"
    );
    assert_eq!(
        scheme_at(&top, 1),
        "String → [String] → Returns [desc: String, pid: Integer]"
    );
}

#[cfg(unix)]
#[test]
fn a_handler_named_detach_is_a_command() {
    let surface = detach_surface();
    let errs = errors_against(
        "within [handlers: [:, detach: { |a| return [pid: 1, desc: 'stub'] }]] { return () }",
        &surface,
    );
    assert_eq!(codes_of(&errs), ["T0011"]);
    let hint = errs[0].hint().expect("a handler refusal explains commands");
    assert!(hint.contains("stands in for a command"), "{hint}");
    ok_against(
        "within [handlers: [:, detach: { |a| echo stub }]] { return () }",
        &surface,
    );
}

#[cfg(unix)]
#[test]
fn detach_requires_a_list_of_strings() {
    let surface = detach_surface();
    for src in ["detach 'nap' sleep 300", "detach 'nap' sleep [300]"] {
        assert_eq!(codes_of(&errors_against(src, &surface)), ["T0010"], "{src}");
    }
}

#[cfg(unix)]
#[test]
fn an_over_applied_detach_explains_its_last_list() {
    let errs = errors_against(
        "detach 'docs' python3 -m http.server 8000",
        &detach_surface(),
    );
    assert_eq!(codes_of(&errs), ["T0050"]);
    let hint = errs[0].hint().expect("an arity refusal explains the list");
    assert!(
        hint.contains("write the arguments from the 3rd on as one list, `[a, b]`"),
        "{hint}"
    );
}

// ─── Toplevel phrase typechecking ─────────────────────────────────────────

fn toplevel(src: &str) -> Unchecked {
    let ast = parse(src).unwrap_or_else(|e| panic!("parse error in {src:?}: {e:?}"));
    elaborate(&ast, [], None, &mut crate::common::no_modules)
        .unwrap_or_else(|e| panic!("elaborate error in {src:?}: {e:?}"))
}

fn toplevel_ok(src: &str) -> Toplevel {
    typecheck(
        &toplevel(src),
        crate::common::schemes_for(&ral_core::HostSurface::default()),
        Unit::Script,
    )
    .unwrap_or_else(|errs| {
        let msgs: Vec<String> = errs.iter().map(|e| e.kind.render_message()).collect();
        panic!("expected no errors in {src:?}, got: {msgs:?}")
    })
}

/// A two-member recursive group generalises each member on its own type:
/// the n-ary `Rec` types each member independently, not through one shared
/// `Map` shape.
#[test]
fn toplevel_rec_group_members_generalise_independently() {
    let top = toplevel_ok(
        "let f = { |x| let _ = $[$x + 1]; let _ = !{g \"s\"}; return true }\n\
         let g = { |y| let _ = !{upper $y}; let _ = !{f 1}; return 1 }\n\
         return ()",
    );
    assert_eq!(scheme_at(&top, 0), "Integer → Returns Bool");
    assert_eq!(scheme_at(&top, 1), "String → Returns Integer");
}

#[test]
fn checked_mutual_recursion_projections_share_one_group_arc() {
    let top = toplevel_ok(
        "let f = { |x| let _ = $[$x + 1]; let _ = !{g \"s\"}; return true }\n\
         let g = { |y| let _ = !{upper $y}; let _ = !{f 1}; return 1 }\n\
         return ()",
    );
    fn projection(phrase: &Phrase) -> (&Arc<GroupNode>, usize) {
        let Phrase::Define { comp, .. } = phrase else {
            panic!("expected a Define, got {phrase:?}");
        };
        let CompKind::Return(Val::Thunk(rec)) = &comp.item else {
            panic!("expected Return(Thunk(Rec)), got {:?}", comp.item);
        };
        let CompKind::Rec { group, index } = &rec.shape().item else {
            panic!("expected a Rec node, got {:?}", rec.shape().item);
        };
        (group, *index)
    }
    let (f_group, f_index) = projection(&top.phrases[0].item);
    let (g_group, g_index) = projection(&top.phrases[1].item);
    assert_eq!((f_index, g_index), (0, 1));
    assert!(
        Arc::ptr_eq(f_group, g_group),
        "checked projections must share one group Arc"
    );
    assert_eq!(f_group.shape().len(), 2);
    assert_eq!(f_group.shape()[0].0.as_ref(), "f");
    assert_eq!(f_group.shape()[1].0.as_ref(), "g");
}

/// The independent dependencies of one binding are checked in source order,
/// so the first error is the earliest, not whichever the hasher puts first.
#[test]
fn independent_dependencies_are_checked_in_source_order() {
    let src = [
        "let a = { b; c; d; e }",
        "let b = { return $[1 + 'x'] }",
        "let c = { return $[2 + 'y'] }",
        "let d = { return $[3 + 'z'] }",
        "let e = { return $[4 + 'w'] }",
        "a",
    ]
    .join("\n");
    // Hash order varies per run; one pass would succeed by luck.
    for _ in 0..16 {
        let at = raw_errors(&src)[0].pos.expect("a located error").start as usize;
        let line = src[..at].matches('\n').count() + 1;
        assert_eq!(line, 2, "the first error is `b`'s, on line 2");
    }
}

#[test]
fn pattern_siblings_constrain_each_other_before_generalisation() {
    for pattern in ["[a, [b]]", "[[b], a]"] {
        let src = format!("let {pattern} = []\nlet c = $[$a + 1]");
        assert_eq!(codes_of(&raw_errors(&src)), ["T0074"], "{src}");
    }
}

#[test]
fn both_names_in_a_list_pattern_remain_polymorphic() {
    let top = toplevel_ok(
        "let id = { |x| return $x }\n\
         let [f, g] = [$id, $id]\n\
         let fi = f 1\n\
         let fs = f 's'\n\
         let gi = g 2\n\
         let gs = g 't'\n\
         return ()",
    );
    for (index, expected) in [(2, "Integer"), (3, "String"), (4, "Integer"), (5, "String")] {
        assert_eq!(scheme_at(&top, index), expected);
    }
}

/// A function-typed right-hand side is suspended at any depth, and the
/// binding still generalises.
#[test]
fn a_function_typed_rhs_is_suspended_at_any_depth() {
    let top = toplevel_ok(
        "let f = { |a b| return $a }\n\
         let g = f 1\n\
         let h = { |n| let k = f 2; k $n }\n\
         return ()",
    );
    let Phrase::Define { comp, schemes, .. } = &top.phrases[1].item else {
        panic!("expected g's Define, got {:?}", top.phrases[1].item);
    };
    assert!(
        matches!(suspended_tail(comp).item, CompKind::App { .. }),
        "g suspends the call: {:?}",
        comp.item
    );
    let rendered = schemes[0].1.to_string();
    assert!(
        rendered.starts_with('∀') && rendered.contains('→'),
        "expected g : U (B → C), got: {rendered}"
    );
    let Phrase::Define { comp, .. } = &top.phrases[2].item else {
        panic!("expected h's Define, got {:?}", top.phrases[2].item);
    };
    let CompKind::Return(Val::Thunk(h)) = &comp.item else {
        panic!("expected Return(Thunk(..)), got {:?}", comp.item);
    };
    let CompKind::Lam { body, .. } = &h.shape().item else {
        panic!("expected h's Lam, got {:?}", h.shape().item);
    };
    let CompKind::Bind { comp: k, .. } = &body.item else {
        panic!("expected k's Bind, got {:?}", body.item);
    };
    assert!(
        matches!(suspended_tail(k).item, CompKind::App { .. }),
        "an inner let of function type suspends the call too: {:?}",
        k.item
    );
}

/// The call a function-typed `let` suspended: `comp` is `Return(Thunk(call))`.
fn suspended_tail(comp: &Comp) -> &Comp {
    let CompKind::Return(Val::Thunk(node)) = &comp.item else {
        panic!("expected Return(Thunk(..)), got {:?}", comp.item);
    };
    node.shape()
}

// ─── Reads: the key form determines the container ─────────────────────────

/// The scheme the `let` at phrase `index` closed with, as `explain` prints it.
fn scheme_at(top: &Toplevel, index: usize) -> String {
    let Phrase::Define { schemes, .. } = &top.phrases[index].item else {
        panic!(
            "expected a Define at {index}, got {:?}",
            top.phrases[index].item
        );
    };
    schemes[0].1.to_string()
}

#[test]
fn a_label_read_requires_a_record_and_refuses_a_computed_key() {
    let src = "let f = { |m k| let a = $m[x]; return $m[$k] }\nreturn ()";
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0010"]);
    assert!(errs[0].hint().unwrap().contains("write the name"));
}

#[test]
fn a_computed_key_helper_generalises_over_map_element_types() {
    let top = toplevel_ok(
        "let pick = { |m k| $m[$k] }\n\
         let a = pick [:, x: 1] 'x'\n\
         let b = pick [:, y: true] 'y'\n\
         return ()",
    );
    // α admits unit, so its fresh grade stays visible (SPEC §17.3).
    assert_eq!(scheme_at(&top, 0), "∀α ν. Map α → String → Command[ν] α");
    assert_eq!(scheme_at(&top, 1), "Integer");
    assert_eq!(scheme_at(&top, 2), "Bool");
}

#[test]
fn a_written_position_is_the_list_rule_and_stays_generic() {
    let top = toplevel_ok(
        "let first = { |xs| $xs[0] }\n\
         let a = first [1, 2]\n\
         let b = first ['x']\n\
         return ()",
    );
    // The generic read keeps its fresh grade (SPEC §17.3).
    assert_eq!(scheme_at(&top, 0), "∀α ν. [α] → Command[ν] α");
}

#[test]
fn a_computed_list_position_is_refused_with_the_nth_help() {
    let errs = raw_errors("let xs = [1, 2]\nlet i = 0\nreturn $xs[$i]");
    assert_eq!(codes_of(&errs), ["T0010", "T0010"]);
    assert!(
        errs.iter()
            .all(|e| e.hint().unwrap().contains("nth $i $xs"))
    );
}

#[test]
fn nth_helpers_generalise_over_list_element_types() {
    for body in ["nth $i $xs", "let j = $[$i + 1]; nth $j $xs"] {
        let top = toplevel_ok(&format!(
            "let pick = {{ |xs i| {body} }}\n\
             let a = pick [1, 2] 0\n\
             let b = pick ['x', 'y'] 0\n\
             return ()"
        ));
        // The result's α admits unit (SPEC §17.3).
        assert_eq!(scheme_at(&top, 0), "∀α ν. [α] → Integer → Command[ν] α");
        assert_eq!(scheme_at(&top, 1), "Integer");
        assert_eq!(scheme_at(&top, 2), "String");
    }
}

/// Walking a value of unknown shape by computed keys makes it a map of
/// itself.
#[test]
fn a_walk_down_a_decoded_value_is_a_map_of_itself() {
    let top = toplevel_ok(
        "let walk = { |doc keys| fold { |node key| return $node[$key] } $doc $keys }\n\
         let leaf = walk [:] ['a']\n\
         return ()",
    );
    assert_eq!(
        scheme_at(&top, 0),
        "(μα. Map α) → [String] → Returns μα. Map α"
    );
}

#[test]
fn a_numeric_computed_key_is_refused_with_the_nth_help() {
    let errs = raw_errors("let f = { |xs k| let j = $[$k + 1]; $xs[$k] }\nreturn ()");
    assert_eq!(codes_of(&errs), ["T0010"]);
    assert!(errs[0].hint().unwrap().contains("nth $i $xs"));
}

#[test]
fn a_target_of_comparable_kind_is_refused_with_the_kind_sentence() {
    let src = "let f = { |c d k| let b = $[$c < $d]; $c[$k] }\nreturn ()";
    assert_eq!(codes_of(&raw_errors(src)), ["T0074"]);
    has_error(src, "this is a map, but a number or text is needed");
}

#[test]
fn a_record_pattern_on_an_integer_list_reports_the_known_element_type() {
    has_error("let [a: x] = [1, 2]", "couldn't match type [Integer]");
}

#[test]
fn a_bare_block_condition_reports_its_known_boolean_result() {
    has_error(
        "if { return $[1 == 1] } { echo yes }",
        "couldn't match type {Returns Bool} with type Bool",
    );
}

#[test]
fn a_non_function_case_arm_reports_its_known_payload_and_unknown_result() {
    let errs = raw_errors("case `a () [`a: 7]");
    assert_eq!(codes_of(&errs), ["T0010"]);
    assert!(
        matches!(errs[0].kind, TypeErrorKind::TyMismatch { .. }),
        "expected a value type mismatch: {errs:?}"
    );
    assert_eq!(
        errs[0].message(),
        "couldn't match type Integer with type {Unit → ϕ}",
        "coverage fixes the payload but not the result"
    );
}

#[test]
fn a_boolean_computed_key_is_refused_as_a_non_string() {
    let src = "let k = $[1 < 2]\nlet f = { |m| $m[$k] }\nreturn ()";
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0010"]);
    assert_eq!(
        errs[0].kind.render_message(),
        "couldn't match type Bool with type String"
    );
}

// ─── Host files: options written at the tail ─────────────────────────────────

/// A host's own partial table, checked like the declared ones.
static TEST_TABLE: ral_core::typecheck::Table = ral_core::typecheck::Table {
    form: "test",
    keys: &[ral_core::typecheck::table::Key {
        label: "n",
        holds: ral_core::typecheck::table::Holds::At(|_| Ty::int()),
        blank: None,
        reason: None,
    }],
    total: false,
};

fn table_errors(table: &'static ral_core::typecheck::Table, src: &str) -> Vec<TypeError> {
    unit_errors(Unit::Host(table), src)
}

fn unit_errors(unit: Unit, src: &str) -> Vec<TypeError> {
    let ast = parse(src).unwrap_or_else(|e| panic!("parse error in {src:?}: {e:?}"));
    let top = elaborate(&ast, [], None, &mut crate::common::no_modules)
        .unwrap_or_else(|e| panic!("elaborate error in {src:?}: {e:?}"));
    typecheck(
        &top,
        crate::common::schemes_for(&ral_core::HostSurface::default()),
        unit,
    )
    .err()
    .unwrap_or_default()
}

fn codes_of(errs: &[TypeError]) -> Vec<&'static str> {
    errs.iter().map(|e| e.kind.code()).collect()
}

/// Whether `err`'s headline is a mismatch between `a` and `b`, in either order.
fn mismatch_between(err: &TypeError, a: &str, b: &str) -> bool {
    let message = err.message();
    [(a, b), (b, a)]
        .into_iter()
        .any(|(x, y)| message == format!("couldn't match type {x} with type {y}"))
}

fn one_error_with_hint(src: &str, code: &str, hint: &str) -> TypeError {
    let mut errs = raw_errors(src);
    assert_eq!(codes_of(&errs), [code], "{src}: {errs:?}");
    let err = errs.remove(0);
    assert_eq!(err.hint().as_deref(), Some(hint), "{src}: {err:?}");
    err
}

fn assert_error_in(src: &str, err: &TypeError, fragment: &str) {
    let start = src
        .rfind(fragment)
        .expect("the source contains the blamed result");
    let span = err.pos.expect("a located error");
    assert!(
        span.start as usize >= start && span.end as usize <= start + fragment.len(),
        "expected the error in {fragment:?}: {src}: {err:?}"
    );
}

fn schema_errors(src: &str) -> Vec<TypeError> {
    table_errors(&TEST_TABLE, src)
}

/// An unknown key reports exactly the table's facts.
#[test]
fn return_schema_shares_the_tables_unknown_key_facts() {
    let errs = schema_errors("return [nn: 1]");
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].kind.code(), "T0076");
    let TypeErrorKind::UnknownKey { form, key, offered } = &errs[0].kind else {
        panic!("expected unknown-key facts: {errs:?}");
    };
    let DecodeCause::UnknownField {
        field,
        offered: expected,
    } = TEST_TABLE.unknown_key("nn")
    else {
        panic!("an unknown key is an unknown field");
    };
    assert_eq!(*form, TEST_TABLE.form);
    assert_eq!(key, &field);
    assert_eq!(
        offered
            .iter()
            .copied()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        expected
    );
}

/// A partial table's file writes its clauses; a block is not them.
#[test]
fn a_partial_tables_file_refuses_a_block() {
    let errs = table_errors(declared(Form::Grant), "return { |options| [exec: [:]] }");
    assert_eq!(codes_of(&errs), ["T0077"], "{errs:?}");
    assert_eq!(
        errs[0].hint().as_deref(),
        Some("end the file in `return [exec: …]`, not a block")
    );
}

/// The empty rc lists every key, and the hint pastes into a clean rc.
#[test]
fn rc_empty_options_list_every_missing_key_with_a_pasteable_hint() {
    let table = declared(Form::Rc);
    let errs = table_errors(table, "");
    assert_eq!(codes_of(&errs), ["T0081"], "{errs:?}");
    let TypeErrorKind::OptionsMissing { missing, .. } = &errs[0].kind else {
        panic!("expected missing options: {errs:?}");
    };
    assert_eq!(*missing, table.offered());
    let hint = errs[0].hint().expect("rc supplies every blank");
    let pasted = hint
        .strip_prefix("write them at their defaults, `` ")
        .and_then(|hint| hint.strip_suffix(" ``"))
        .expect("a pasteable default list");
    let blanks = table
        .keys
        .iter()
        .map(|key| {
            format!(
                "{}: {}",
                key.label,
                key.blank.expect("every rc key has a blank")
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(pasted, blanks, "the hint pastes each declared blank");
    let errs = table_errors(table, &format!("return [{pasted}]"));
    assert!(errs.is_empty(), "the hint must paste cleanly: {errs:?}");
}

#[test]
fn rc_partial_nested_settings_have_pasteable_inherit_hints() {
    let partial = "[open-files: `set 128]";
    let src = rc_source(&[("limits", partial)]);
    let errs = table_errors(declared(Form::Rc), &src);
    assert_eq!(codes_of(&errs), ["T0081"], "{src}: {errs:?}");
    assert!(
        matches!(&errs[0].kind, TypeErrorKind::OptionsMissing { form: "rc limits", missing, .. }
            if missing == &["core-bytes", "stack-bytes"]),
        "{errs:?}"
    );
    let pos = errs[0].pos.expect("the incomplete nested record");
    assert_eq!(&src[pos.start as usize..pos.end as usize], partial);
    let hint = errs[0]
        .hint()
        .expect("nested settings declare inherit blanks");
    let pasted = hint
        .strip_prefix("write them at their defaults, `` ")
        .and_then(|hint| hint.strip_suffix(" ``"))
        .expect("a pasteable default list");
    assert_eq!(pasted, "core-bytes: `inherit, stack-bytes: `inherit");
    let repaired = rc_source(&[("limits", &format!("[open-files: `set 128, {pasted}]"))]);
    let errs = table_errors(declared(Form::Rc), &repaired);
    assert!(errs.is_empty(), "the hint must paste cleanly: {errs:?}");
}

#[test]
fn rc_umask_set_payload_uses_the_settings_vocabulary() {
    let src = rc_source(&[("umask", "`set 22")]);
    let errs = table_errors(declared(Form::Rc), &src);
    assert_eq!(codes_of(&errs), ["T0010"], "{errs:?}");
    let key = declared(Form::Rc)
        .keys
        .iter()
        .find(|key| key.label == "umask")
        .unwrap();
    let Some(ral_core::typecheck::Reason::Vocabulary(vocab)) = &key.reason else {
        panic!("umask has a setting vocabulary");
    };
    assert_eq!(errs[0].hint().as_deref(), Some(vocab.payload), "{errs:?}");
    assert_error_in(&src, &errs[0], "`set 22");
    let repaired = rc_source(&[("umask", "`set '022'")]);
    let errs = table_errors(declared(Form::Rc), &repaired);
    assert!(errs.is_empty(), "a string setting checks: {errs:?}");
}

// ─── Plugin manifests, listed in the rc ─────────────────────────────────────
//
// The manifest is a total table used as the type of each `plugins:` element.
// A written list meets each element with it, so a clash is blamed there.

/// A manifest whose `hooks:` lists `hooks`, its other keys blank.
fn hooked(hooks: &str) -> String {
    format!("[name: p, handlers: [:], hooks: [{hooks}], keybindings: []]")
}

/// The rc listing `manifest` alone, and its errors.
fn listing(manifest: &str) -> (String, Vec<TypeError>) {
    let src = rc_source(&[("plugins", &format!("[{manifest}]"))]);
    let errs = table_errors(declared(Form::Rc), &src);
    (src, errs)
}

fn only_error(src: &str, errs: Vec<TypeError>) -> TypeError {
    let [err] = <[_; 1]>::try_from(errs).unwrap_or_else(|errs| panic!("{src}: {errs:?}"));
    err
}

/// The one error of the rc listing `manifest`, blamed on `manifest`.
fn refused_manifest(manifest: &str) -> TypeError {
    let (src, errs) = listing(manifest);
    let err = only_error(&src, errs);
    assert_error_in(&src, &err, manifest);
    err
}

fn listing_checks(manifest: &str) {
    let (src, errs) = listing(manifest);
    assert!(errs.is_empty(), "{src}: {errs:?}");
}

#[test]
fn a_listed_manifest_missing_its_name_is_refused_by_that_key() {
    let err = refused_manifest("[handlers: [:], hooks: [], keybindings: []]");
    assert!(
        matches!(&err.kind, TypeErrorKind::OptionsMissing { form: "plugin manifest", missing, .. }
            if missing == &["name"]),
        "{err:?}"
    );
    assert_eq!(err.hint(), None, "name has no blank: {err:?}");
    listing_checks(&hooked(""));
}

/// A key the manifest does not declare is an unknown key, offered the four.
#[test]
fn a_listed_manifest_refuses_an_undeclared_key_as_unknown() {
    let err =
        refused_manifest("[name: p, handlers: [:], hooks: [], keybindings: [], capabilities: 1]");
    assert_eq!(err.kind.code(), "T0076", "{err:?}");
    assert_eq!(
        err.message(),
        "unknown key 'capabilities': `plugin manifest` takes name, handlers, hooks, keybindings"
    );
}

#[test]
fn an_unknown_hook_event_is_worded_by_the_hook_events() {
    let message = refused_manifest(&hooked("`chpdw { |ev| echo }")).message();
    assert!(
        message.starts_with("`` `chpdw `` is not a hook event"),
        "{message}"
    );
    assert!(
        message.ends_with("(did you mean `` `chpwd ``?)"),
        "{message}"
    );
}

#[test]
fn a_hook_is_held_to_its_events_payload() {
    let err = refused_manifest(&hooked("`post-exec { |ev| echo $ev[stauts] }"));
    assert!(err.to_string().contains("stauts"), "{err:?}");
    listing_checks(&hooked(
        "`post-exec { |ev| echo $ev[src] $[$ev[status] + 1] }",
    ));
}

/// Each event fixes its handler's result: `pre-exec` returns the line to run.
#[test]
fn a_pre_exec_hook_returns_the_line_to_run() {
    let err = refused_manifest(&hooked("`pre-exec { |ev| return () }"));
    assert!(err.message().contains("String"), "{err:?}");
    listing_checks(&hooked("`pre-exec { |ev| return $ev[src] }"));
}

/// The session prompt is read as a plugin's `prompt` hook is: a `String`.
#[test]
fn the_rc_prompt_returns_the_prompt() {
    let src = rc_source(&[("prompt", "`set { echo hi }")]);
    let err = only_error(&src, table_errors(declared(Form::Rc), &src));
    assert_error_in(&src, &err, "`set { echo hi }");
    assert!(err.message().contains("String"), "{err:?}");
    let src = rc_source(&[("prompt", "`set { return 'hi ' }")]);
    let errs = table_errors(declared(Form::Rc), &src);
    assert!(errs.is_empty(), "{src}: {errs:?}");
}

// ─── grant tables ─────────────────────────────────────────────────────────────
//
// `grant` checks closed variants and written nested tables key by key during
// generation, both at a form and at a profile's tail. Values may be computed.

fn grant_messages(src: &str) -> Vec<String> {
    raw_errors(src).iter().map(TypeError::message).collect()
}

fn grant_hints(src: &str) -> Vec<String> {
    raw_errors(src).iter().filter_map(TypeError::hint).collect()
}

const GRANT_SURFACE: &str = "[
    exec: [
        allow: [`name git, `absolute /bin/sh, `cwd tools/build, `dir `system, `dir `path],
        deny: [`name bash, `dir `absolute /opt/homebrew],
    ],
    fs: [
        read: [`cwd ., `xdg-data ., `home .gitconfig, `gitdir .],
        write: [`cwd build, `tempdir .],
        deny: [`cwd .git],
    ],
    net: `offline,
    gpu: `withheld,
    editor: [`read, `tui],
    shell: [`chdir],
]";

#[test]
fn grant_accepts_the_typed_surface_inline_computed_and_as_a_profile() {
    let inline = format!("grant {GRANT_SURFACE} {{ return 1 }}");
    assert_eq!(grant_messages(&inline), Vec::<String>::new());
    let computed = "let tool = 'rg'\nlet shared = [`absolute /usr/share]\n\
                    grant [exec: [allow: [`name $tool]], fs: [read: [...$shared]]] { return 1 }";
    assert_eq!(grant_messages(computed), Vec::<String>::new());
    let profile = table_errors(declared(Form::Grant), &format!("return {GRANT_SURFACE}"));
    assert!(profile.is_empty(), "{profile:?}");
}

#[test]
fn grant_rejects_an_under_applied_body() {
    let src =
        include_str!("../../../../tests/reject/grant-body-cannot-be-a-partial-application.ral");
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0011"], "{errs:?}");
}

#[test]
fn grant_names_a_misspelt_place_in_the_places_words() {
    let sources = [
        "grant [fs: [read: [`cwdd .]]] { return 1 }",
        "let t = [`cwdd .]\ngrant [fs: [read: $t]] { return 1 }",
    ];
    for src in sources {
        let (msgs, hints) = (grant_messages(src), grant_hints(src));
        assert_eq!(msgs.len(), 1, "{src}: {msgs:?}");
        assert!(
            msgs[0].starts_with(
                "`` `cwdd `` is not a place; a place is one of `` `absolute ``, `` `cwd ``, "
            ),
            "{msgs:?}"
        );
        assert!(msgs[0].ends_with("(did you mean `` `cwd ``?)"), "{msgs:?}");
        assert!(
            hints.is_empty(),
            "the vocabulary replaces the row hint: {hints:?}"
        );
    }
    let errs = table_errors(declared(Form::Grant), "return [fs: [read: [`cwdd .]]]");
    assert_eq!(codes_of(&errs), ["T0020"], "{errs:?}");
    assert!(errs[0].message().starts_with("`` `cwdd `` is not a place"));
}

/// A clash at a closed row is worded as a tag wherever ral meets one, not
/// only under a vocabulary.
#[test]
fn a_variant_clash_is_worded_as_a_tag() {
    let errs = raw_errors("grant [net: `online] { return 1 }");
    assert_eq!(codes_of(&errs), ["T0020"], "{errs:?}");
    assert_eq!(
        errs[0].kind.render_message(),
        "this value cannot be the tag `` `online ``"
    );
    assert!(
        errs[0]
            .message()
            .starts_with("`` `online `` is not a net mode")
    );
}

#[test]
fn grant_steers_a_wrongly_spelt_list_entry_to_its_tags() {
    let hints = grant_hints("grant [fs: [read: ['/tmp']]] { return 1 }");
    assert!(hints.iter().any(|h| h.contains("`absolute")), "{hints:?}");
    let hints = grant_hints("grant [exec: [allow: ['git']]] { return 1 }");
    assert!(
        hints
            .iter()
            .any(|h| h.contains("`name") && h.contains("`cwd")),
        "{hints:?}"
    );
    let hints = grant_hints("grant [net: true] { return 1 }");
    assert!(
        hints
            .iter()
            .any(|h| h.contains("omit `net` to inherit, or write `` net: `offline ``")),
        "{hints:?}"
    );
}

#[test]
fn grant_offers_dir_for_a_selector_in_an_exec_list_and_places_in_an_fs_list() {
    let hints = grant_hints("grant [exec: [allow: [`path]]] { return 1 }");
    assert!(
        hints.iter().any(|h| h.contains("write `` `dir `path ``")),
        "{hints:?}"
    );
    let hints = grant_hints("grant [fs: [read: [`path]]] { return 1 }");
    assert!(
        hints
            .iter()
            .any(|h| h.contains("fs lists take places such as `` `absolute `` or `` `cwd ``")),
        "{hints:?}"
    );
    assert!(
        hints.iter().any(|h| h.contains("as `` `dir `path ``")),
        "{hints:?}"
    );
}

/// A mismatch against a vocabulary is worded as the decoder words it.
#[test]
fn grant_words_a_type_mismatch_in_the_vocabularys_words() {
    let msgs = grant_messages("grant [net: true] { return 1 }");
    assert_eq!(msgs, ["expected a net mode, got a Bool"]);
    let msgs = grant_messages("grant [editor: true] { return 1 }");
    assert_eq!(msgs, ["expected a list of verbs, got a Bool"]);
    let msgs = grant_messages("grant [exec: [allow: ['git']]] { return 1 }");
    assert_eq!(msgs, ["expected an exec target, got text (String)"]);
}

#[test]
fn grant_holds_gpu_to_withheld() {
    assert_eq!(
        grant_messages("grant [gpu: true] { return 1 }"),
        ["expected a GPU mode, got a Bool"]
    );
    let hints = grant_hints("grant [gpu: true] { return 1 }");
    assert!(
        hints
            .iter()
            .any(|h| h.contains("omit `gpu` to inherit, or write `` gpu: `withheld ``")),
        "{hints:?}"
    );
    let errs = raw_errors("grant [gpu: `on] { return 1 }");
    assert!(
        errs[0].message().starts_with("`` `on `` is not a GPU mode"),
        "{errs:?}"
    );
}

/// A key `grant` does not declare is an unknown key, inline and as a
/// profile, whatever it once meant.
#[test]
fn grant_refuses_an_undeclared_key_as_unknown() {
    let errs = raw_errors("grant [detach: true] { return 1 }");
    assert_eq!(codes_of(&errs), ["T0076"], "{errs:?}");
    assert!(
        errs[0].message().contains("unknown key 'detach'"),
        "{errs:?}"
    );
    assert!(errs[0].hint().is_none(), "{:?}", errs[0].hint());
    let errs = table_errors(declared(Form::Grant), "return [detach: true]");
    assert_eq!(codes_of(&errs), ["T0076"], "{errs:?}");
}

/// `only` is an unknown key of `exec`, with no hint, and a suggestion only
/// for a near miss.
#[test]
fn grant_refuses_an_exec_only_list_as_an_unknown_key() {
    let src = "grant [exec: [only: [`name git]]] { return 1 }";
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0076"], "{errs:?}");
    assert!(errs[0].message().contains("unknown key 'only'"), "{errs:?}");
    assert!(errs[0].hint().is_none(), "{:?}", errs[0].hint());
    let errs = raw_errors("grant [exec: [alow: []]] { return 1 }");
    assert!(
        errs[0].message().ends_with("(did you mean 'allow'?)"),
        "{errs:?}"
    );
}

#[test]
fn grant_words_a_dir_payload_clash_in_the_dir_payloads_vocabulary() {
    let msgs = grant_messages("grant [exec: [allow: [`dir `name git]]] { return 1 }");
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("is not a place or a selector"), "{msgs:?}");
}

#[test]
fn grant_refuses_an_unknown_verb_with_the_nearest_one() {
    let msgs = grant_messages("grant [editor: [`wirte]] { return 1 }");
    assert!(
        msgs[0].starts_with("`` `wirte `` is not a verb"),
        "{msgs:?}"
    );
    assert!(
        msgs[0].ends_with("(did you mean `` `write ``?)"),
        "{msgs:?}"
    );
    let msgs = grant_messages("grant [shell: [`chdr]] { return 1 }");
    assert!(
        msgs[0].ends_with("(did you mean `` `chdir ``?)"),
        "{msgs:?}"
    );
}

/// A tag's payload is typed in a bound list and in a profile alike.
#[test]
fn grant_refuses_a_wrongly_typed_payload_in_a_bound_list_and_a_profile() {
    for (axis, key, list) in [
        ("fs", "read", "[`cwd 1]"),
        ("exec", "allow", "[`name false]"),
    ] {
        let bound = raw_errors(&format!(
            "let t = {list}\ngrant [{axis}: [{key}: $t]] {{ return 1 }}"
        ));
        assert_eq!(codes_of(&bound), ["T0010"], "bound {list}: {bound:?}");
        let profile = table_errors(
            declared(Form::Grant),
            &format!("return [{axis}: [{key}: {list}]]"),
        );
        assert_eq!(codes_of(&profile), ["T0010"], "profile {list}: {profile:?}");
    }
}

#[test]
fn grant_refuses_a_place_given_no_payload() {
    let errs = raw_errors("grant [fs: [read: [`cwd]]] { return 1 }");
    assert_eq!(codes_of(&errs), ["T0010"], "{errs:?}");
}

/// Nested keys must be written, even for empty options.
#[test]
fn grant_refuses_a_map_or_unit_as_a_nested_table() {
    for table in ["[:]", "()"] {
        let src = format!("grant [exec: {table}] {{ return 1 }}");
        let errs = raw_errors(&src);
        assert_eq!(codes_of(&errs), ["T0079"], "{table}: {errs:?}");
        let hint = errs[0].hint().unwrap();
        assert_eq!(
            errs[0].message(),
            "`exec` is a table: its keys are written where it is, `exec: [allow: …]`"
        );
        assert_eq!(
            hint,
            "write the keys and compute only the values, `exec: [allow: $v]`"
        );
        assert_eq!(
            errs[0].kind.render_label(),
            if table == "()" {
                "`()` is no table"
            } else {
                "a map"
            }
        );
    }
    let errs = table_errors(declared(Form::Grant), "return [fs: ()]");
    assert_eq!(codes_of(&errs), ["T0079"], "{errs:?}");
    assert_eq!(
        errs[0].hint().as_deref(),
        Some("write the keys and compute only the values, `fs: [read: $v]`")
    );
}

#[test]
fn grant_shares_the_nested_tables_unknown_key_facts() {
    let errs = raw_errors("grant [exec: [allwo: []]] { return 1 }");
    assert_eq!(codes_of(&errs), ["T0076"], "{errs:?}");
    let Some(ral_core::typecheck::table::Holds::Table(table)) = declared(Form::Grant).holds("exec")
    else {
        panic!("exec holds a nested table");
    };
    let TypeErrorKind::UnknownKey { form, key, offered } = &errs[0].kind else {
        panic!("expected unknown-key facts: {errs:?}");
    };
    let DecodeCause::UnknownField {
        field,
        offered: expected,
    } = table.unknown_key("allwo")
    else {
        panic!("an unknown key is an unknown field");
    };
    assert_eq!(*form, table.form);
    assert_eq!(key, &field);
    assert_eq!(
        offered
            .iter()
            .copied()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        expected
    );
}

/// Each ordering rejects `cwdd` at the equation that encounters the closed row.
#[test]
fn grant_written_nested_table_checks_a_list_in_either_statement_order() {
    let form = "grant [exec: [allow: $t]] { return 1 }";
    let fix = "let _ = [$t, [`cwdd .]]";
    for (body, grant_first) in [
        (format!("{form}\n{fix}"), true),
        (format!("{fix}\n{form}"), false),
    ] {
        let src = format!("let f = {{ |t|\n{body}\n}}");
        let errs = raw_errors(&src);
        let [err] = &errs[..] else {
            panic!("{src}: {errs:?}");
        };
        let (code, blamed) = if grant_first {
            assert!(
                matches!(&err.kind, TypeErrorKind::RowMissingField { label } if label == "`cwdd"),
                "{src}: {err:?}"
            );
            ("T0021", "[`cwdd .]")
        } else {
            assert!(
                matches!(&err.kind, TypeErrorKind::RowExtraField {
                    label: ral_core::ty::Label::Case(tag), ..
                } if tag == "cwdd"),
                "{src}: {err:?}"
            );
            ("T0020", "$t")
        };
        assert_eq!(err.kind.code(), code, "{src}: {err:?}");
        let pos = err
            .pos
            .expect("the rejected equation has a source location");
        let start = src.rfind(blamed).unwrap();
        assert_eq!(
            (pos.start as usize, pos.end as usize),
            (start, start + blamed.len()),
            "{src}: {err:?}"
        );
    }
}

/// A table's keys cannot be hidden behind a binding or parameter.
#[test]
fn grant_refuses_bound_and_parameter_tables_and_checks_parameter_lists() {
    for src in [
        "let table = [allow: [`name git]]\ngrant [exec: $table] { return 1 }",
        "let exec-of = { |table| grant [exec: $table] { return 1 } }",
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), ["T0079"], "{src}: {errs:?}");
        assert!(matches!(
            errs[0].kind,
            TypeErrorKind::TableNotWritten {
                key: "exec",
                first: Some("allow"),
                ..
            }
        ));
        assert_eq!(
            errs[0].kind.render_label(),
            "`$table` hides which keys it holds"
        );
        assert_eq!(
            errs[0].hint().as_deref(),
            Some("write the keys and compute only the values, `exec: [allow: $v]`")
        );
        assert_error_in(src, &errs[0], "$table");
    }
    let exec_of = "let exec-of = { |allow| grant [exec: [allow: $allow]] { return 1 } }";
    let good = format!("{exec_of}\nlet _ = exec-of [`name git]");
    assert_eq!(grant_messages(&good), Vec::<String>::new());
    let bad = format!("{exec_of}\nlet _ = exec-of [`cwdd .]");
    let errs = raw_errors(&bad);
    assert_eq!(codes_of(&errs), ["T0020"], "{errs:?}");
    assert!(matches!(
        &errs[0].kind,
        TypeErrorKind::RowExtraField {
            label: ral_core::ty::Label::Case(tag),
            ..
        } if tag == "cwdd"
    ));
    let pos = errs[0].pos.expect("a located rejected argument");
    assert_eq!(&bad[pos.start as usize..pos.end as usize], "[`cwdd .]");
}

// ─── IR capture annotation ────────────────────────────────────────────────────
//
// Binding inference wraps each command a `let` captures in a `Capture` node,
// at any depth, and nothing else: a statement, a bound function, a forced
// block in hand are left as they are.

/// How many `Capture` nodes the checker wrote, anywhere in the tree.
fn captures(src: &str) -> usize {
    let mut found = 0;
    crate::common::walk_toplevel(&toplevel_ok(src), &mut |c| {
        if matches!(c.item, CompKind::Capture(_)) {
            found += 1;
        }
    });
    found
}

#[test]
fn a_let_captures_the_command_that_produces_its_value() {
    assert_eq!(captures("let x = echo hi"), 1);
    assert_eq!(captures("let f = { let x = echo hi; $x }"), 1);
    assert_eq!(captures("let f = { echo hi }; let x = f"), 1);
    assert_eq!(captures("let t = { echo hi }; let x = !$t"), 1);
    assert_eq!(captures("let g = { |n| echo $n }; let x = g 5"), 1);
}

#[test]
fn redirect_operands_are_scalars_without_a_string_requirement() {
    for head in ["echo hi", "!{ return () }"] {
        for redirect in ["<", "<<", ">", ">>", ">~", "2>", "2>>", "2>~"] {
            has_error(&format!("{head} {redirect} $missing"), "missing");
            for operand in ["42", "true", "#'out.txt'#"] {
                toplevel_ok(&format!(
                    "let target = {operand}; {head} {redirect} $target"
                ));
            }
            for operand in ["()", "[1, 2]", "{ return () }"] {
                has_error(
                    &format!("let target = {operand}; {head} {redirect} $target"),
                    "is needed",
                );
            }
        }
        toplevel_ok(&format!("{head} 2>&1"));
    }
}

#[test]
fn case_joins_use_known_payloads_without_capturing_arms() {
    // A free Unit producer joins a command in `case` too.
    for (payload, body) in [("()", "return $p"), ("{ echo hi }", "!$p")] {
        for arms in [
            format!("`a: {{ |p| {body} }}, `b: {{ |_| echo bye }}"),
            format!("`b: {{ |_| echo bye }}, `a: {{ |p| {body} }}"),
        ] {
            let src = format!("let f = {{ case `a {payload} [{arms}] }}");
            assert_eq!(scheme_at(&toplevel_ok(&src), 0), "Command");
            assert_eq!(captures(&src), 0);
        }
    }

    // `case` cannot capture its command arm (SPEC §17.6).
    // Source order blames the later arm, even with a known payload.
    for (arms, hint, later) in [
        (
            "`a: { |p| return $p }, `b: { |_| echo bye }",
            "this arm is a command and an earlier one returns a value; an arm's output is not captured: return it, `{ return !{…} }`",
            "echo bye",
        ),
        (
            "`b: { |_| echo bye }, `a: { |p| return $p }",
            "this arm returns a value and an earlier one is a command; an arm's output is not captured: make that one return it, `{ return !{…} }`",
            "return $p",
        ),
    ] {
        let src = format!("let f = {{ case `a hello [{arms}] }}");
        let err = one_error_with_hint(&src, "T0011", hint);
        assert_error_in(&src, &err, later);

        let repaired = src.replace("echo bye", "return !{echo bye}");
        assert_eq!(scheme_at(&toplevel_ok(&repaired), 0), "Returns String");
        assert_eq!(captures(&repaired), 1);
    }
}

#[test]
fn redirects_scope_ready_computations_not_partial_applications() {
    for redirect in ["> out", "2> out", "< input", "<< 'text'", "2>&1"] {
        let src = format!("let f = {{ |a b| echo \"$a $b\" }}; let g = f left {redirect}");
        let errors = raw_errors(&src);
        assert!(
            errors
                .iter()
                .any(|e| e.hint().is_some_and(|h| h.contains("redirect needs"))),
            "{src}: {errors:?}"
        );
        toplevel_ok(&format!(
            "let f = {{ |a b| echo \"$a $b\" }}; let g = {{ |b| f left $b {redirect} }}"
        ));
    }
}

#[test]
fn abstract_stdout_discharge_has_a_fresh_result_grade() {
    let top =
        toplevel_ok("let f = { |t| !$t > out }; let x = f { echo hi }; let n = f { return 42 }");
    // Redirecting preserves the value type (SPEC §17.3),
    // but its result grade is independent of the input's.
    assert_eq!(scheme_at(&top, 0), "∀α ν ξ. {Command[ν] α} → Command[ξ] α");
    assert_eq!(scheme_at(&top, 1), "Unit");
    assert_eq!(scheme_at(&top, 2), "Integer");
    assert_eq!(
        captures("let f = { |t| !$t > out }; let x = f { echo hi }"),
        0
    );
    has_error(
        "let f = { |t| !$t > out }; let x = f { echo hi }; echo $x",
        "cannot pass Unit as an argument to `echo`",
    );
}

#[test]
fn a_statement_and_a_redirected_command_capture_nothing() {
    assert_eq!(captures("echo hi"), 0);
    assert_eq!(captures("let f = { echo hi; echo there }"), 0);
    assert_eq!(captures("let x = to-json 1 > f"), 0);
}

/// One `Capture` around the whole right-hand side, however it branches.
#[test]
fn a_let_captures_a_pipeline_and_a_join_whole() {
    assert_eq!(captures("let x = echo hi | cat"), 1);
    assert_eq!(captures("let x = if true { echo a } else { echo b }"), 1);
    assert_eq!(captures("let x = try { echo a } { |e| echo b }"), 1);
    assert_eq!(
        captures("let t = { echo a }; let u = { echo b }; let x = if true $t else $u"),
        1
    );
}

#[test]
fn map_refuses_literal_and_in_hand_command_callbacks() {
    for src in [
        "let xs = map { |f| echo $f } [1, 2]",
        "let g = { |n| echo $n }; let xs = map $g [1, 2]",
    ] {
        one_error_with_hint(src, "T0011", COMMAND_VALUE_ARGUMENT_HINT);
    }
}

#[test]
fn map_callbacks_capture_only_with_an_explicit_let() {
    // Return a hoisted capture to request strings per item from `map`.
    for (src, index) in [
        ("let xs = map { |f| return !{echo $f} } [1, 2]", 0),
        (
            "let g = { |n| echo $n }; let xs = map { |n| return !{g $n} } [1, 2]",
            1,
        ),
    ] {
        assert_eq!(scheme_at(&toplevel_ok(src), index), "[String]");
        assert_eq!(captures(src), 1);
    }
}

#[test]
fn in_hand_command_arms_are_not_implicitly_captured() {
    // A command/String `if` join with the command block already in hand.
    let src = "let t = { echo a }; let x = if true $t else { return b }";
    let err = one_error_with_hint(
        src,
        "T0011",
        "this branch returns a value and an earlier one is a command; a branch's output is not captured: make that one return it, `{ return !{…} }`",
    );
    assert_error_in(src, &err, "return b");
    let repaired = "let t = { echo a }; let x = if true { return !{!$t} } else { return b }";
    assert_eq!(scheme_at(&toplevel_ok(repaired), 1), "String");
    assert_eq!(captures(repaired), 1);
}

#[test]
fn value_join_syntaxes_preserve_shape_hints_and_blame() {
    let (left, right) = ("return [:, a: 'x']", "return [a: 'x']");
    for (first, later) in [(left, right), (right, left)] {
        for src in [
            format!("let x = if true {{ {first} }} else {{ {later} }}"),
            format!("let x = case `a () [`a: {{ |_| {first} }}, `b: {{ |_| {later} }}]"),
            format!("let x = try {{ {first} }} {{ |_| {later} }}"),
            format!("let x = {first} ? {later}"),
        ] {
            let errs = raw_errors(&src);
            assert_eq!(codes_of(&errs), ["T0011"], "{src}: {errs:?}");
            assert!(
                matches!(&errs[0].kind, TypeErrorKind::CompTyMismatch { .. })
                    && mismatch_between(&errs[0], "Map String", "[a: String]"),
                "two producers of one grade show what they return: {src}: {errs:?}"
            );
            assert!(
                errs[0]
                    .hint()
                    .is_some_and(|h| h.contains("a record and a map are different types")),
                "{src}: {errs:?}"
            );
            assert_error_in(&src, &errs[0], later);
        }
    }
}

#[test]
fn block_result_mismatches_keep_specific_argument_hints() {
    for (src, fragment) in [
        (
            "let f = { |b| let xs = !{!$b}; return [...$xs] }; f { return text }",
            "`lines $s`",
        ),
        (
            "let f = { |b| let r = !{!$b}; string-replace 'x' 'y' $r[name] }; f { return text }",
            "`$x[name]`",
        ),
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), ["T0011"], "{src}: {errs:?}");
        assert!(
            errs[0].hint().is_some_and(|h| h.contains(fragment)),
            "{src}: {errs:?}"
        );
    }
}

#[test]
fn try_command_and_string_outcomes_require_explicit_capture() {
    // A mixed `try` cannot capture its command outcome (SPEC §17.6).
    // The later outcome is blamed in either order.
    for (src, hint, later) in [
        (
            "let x = try { hostname } { |e| return none }",
            "this outcome returns a value and an earlier one is a command; an outcome's output is not captured: make that one return it, `{ return !{…} }`",
            "return none",
        ),
        (
            "let x = try { return none } { |e| hostname }",
            "this outcome is a command and an earlier one returns a value; an outcome's output is not captured: return it, `{ return !{…} }`",
            "hostname",
        ),
    ] {
        let err = one_error_with_hint(src, "T0011", hint);
        assert_error_in(src, &err, later);
        let repaired = src.replace("hostname", "return !{hostname}");
        assert_eq!(scheme_at(&toplevel_ok(&repaired), 0), "String");
        assert_eq!(captures(&repaired), 1);
    }
}

// Capture and grade typing pins (SPEC §§17.3–17.6).

const COMMAND_AFTER_VALUE_BRANCH_HINT: &str = "this branch is a command and an earlier one returns a value; a branch's output is not captured: return it, `{ return !{…} }`";
const VALUE_AFTER_COMMAND_BRANCH_HINT: &str = "this branch returns a value and an earlier one is a command; a branch's output is not captured: make that one return it, `{ return !{…} }`";
const COMMAND_AFTER_INT_BRANCH_HINT: &str = "this branch is a command and an earlier one returns an Int; give this branch a value of that type too (`… | from-json`, or `return` one), or write the earlier one's value out with `echo`";
const INT_AFTER_COMMAND_BRANCH_HINT: &str = "this branch returns an Int and an earlier one is a command; give that one a value of that type too (`… | from-json`, or `return` one), or write this branch's value out with `echo`";
const COMMAND_VALUE_ARGUMENT_HINT: &str = "this block is a command, but a block that returns a value is wanted here: return its output, `{ |…| return !{…} }`, or end it with `return ()` to let the output through";

#[test]
fn command_compatible_unit_producers_join_without_capture() {
    // Unit producers join commands in `try` and after binding.
    for src in [
        "let f = { try { each-line { |l| warn $l } } { |e| echo failed } }",
        "let f = { let u = (); let c = true; if $c { return $u } else { echo a } }",
        "let f = { let u = (); let c = true; if $c { echo a } else { return $u } }",
    ] {
        assert_eq!(scheme_at(&toplevel_ok(src), 0), "Command");
        assert_eq!(captures(src), 0);
    }
    // A heterogeneous block list permits a free unit grade to become a command.
    assert_eq!(captures("each { |b| !$b } [{ echo hi }, { return () }]"), 0);
}

#[test]
fn command_and_string_joins_require_explicit_capture_in_both_orders() {
    // A hostname/String `if` join blames the later branch.
    for (first, later, hint) in [
        ("hostname", "return 'b'", VALUE_AFTER_COMMAND_BRANCH_HINT),
        ("return 'b'", "hostname", COMMAND_AFTER_VALUE_BRANCH_HINT),
    ] {
        let src = format!("let c = true; let x = if $c {{ {first} }} else {{ {later} }}");
        let err = one_error_with_hint(&src, "T0011", hint);
        assert_error_in(&src, &err, later);

        let repaired = src.replace("hostname", "return !{hostname}");
        assert_eq!(scheme_at(&toplevel_ok(&repaired), 1), "String");
        assert_eq!(captures(&repaired), 1);
    }
}

#[test]
fn command_and_int_joins_keep_directional_hints_in_both_orders() {
    // A refused command/Int join receives Int-specific advice.
    // Later branches are actual, not reordered to prefer commands.
    for (first, later, hint) in [
        ("echo a", "return 1", INT_AFTER_COMMAND_BRANCH_HINT),
        ("return 1", "echo a", COMMAND_AFTER_INT_BRANCH_HINT),
    ] {
        let src = format!("let c = true; let x = if $c {{ {first} }} else {{ {later} }}");
        let err = one_error_with_hint(&src, "T0011", hint);
        assert_error_in(&src, &err, later);
        let repaired = src.replace("echo a", "return !{echo a | from-json}");
        assert_eq!(scheme_at(&toplevel_ok(&repaired), 1), "Integer");
        assert_eq!(
            captures(&repaired),
            0,
            "the decoder returns data, not output"
        );
    }
}

#[test]
fn subtraction_by_one_joins_keep_int_hints_in_both_orders() {
    // Subtraction by a literal fixes the payload before a command/value join.
    // Here `1` fixes n to Int; the next test retains a genuine NUMBER variable.
    for (first, later, hint) in [
        (
            "return $[$n - 1]",
            "echo done",
            COMMAND_AFTER_INT_BRANCH_HINT,
        ),
        (
            "echo done",
            "return $[$n - 1]",
            INT_AFTER_COMMAND_BRANCH_HINT,
        ),
    ] {
        for bind_result in [false, true] {
            let join = format!("if $c {{ {first} }} else {{ {later} }}");
            let body = if bind_result {
                format!("let result = {join}; return $result")
            } else {
                join
            };
            let src = format!("let c = true; let f = {{ |n| {body} }}");
            let err = one_error_with_hint(&src, "T0011", hint);
            assert_error_in(&src, &err, later);
            toplevel_ok(&src.replace("echo done", "return 0"));
        }
    }
}

#[test]
fn number_kind_joins_keep_the_value_grade_in_both_orders() {
    // Kind admission protects command/value joins: n-n leaves NUMBER
    // free, unlike literal n-1; that variable still requires a value.
    for (first, later, hint) in [
        (
            "return $[$n - $n]",
            "echo done",
            COMMAND_AFTER_VALUE_BRANCH_HINT,
        ),
        (
            "echo done",
            "return $[$n - $n]",
            VALUE_AFTER_COMMAND_BRANCH_HINT,
        ),
    ] {
        for bind_result in [false, true] {
            let join = format!("if $c {{ {first} }} else {{ {later} }}");
            let body = if bind_result {
                format!("let result = {join}; return $result")
            } else {
                join
            };
            let src = format!("let c = true; let f = {{ |n| {body} }}");
            let err = one_error_with_hint(&src, "T0011", hint);
            assert_error_in(&src, &err, later);
            assert!(
                matches!(err.kind, TypeErrorKind::CompTyMismatch { .. })
                    && mismatch_between(&err, "Command", "Returns α"),
                "expected a command against a value producer: {err:?}"
            );
            toplevel_ok(&src.replace("echo done", "return 0"));
        }
    }
}

#[test]
fn rejected_producer_equations_do_not_poison_later_command_joins() {
    for rejected_join in ["if true $g else $f", "if true $f else $g"] {
        let src = format!(
            "let broken = {{ |f g| \
             if true $f else {{ return 1 }}; \
             if true $g else {{ return () }}; \
             {rejected_join}; \
             if true $g else {{ echo hi }}; \
             let x = !$f; return $x }}"
        );
        let errs = raw_errors(&src);
        assert_eq!(codes_of(&errs), ["T0011"], "{src}: {errs:?}");
        assert!(
            matches!(errs[0].kind, TypeErrorKind::CompTyMismatch { .. })
                && mismatch_between(&errs[0], "Returns Integer", "Command[ν] Unit"),
            "only the Int producer's own payload entails Value: {errs:?}"
        );
    }
}

#[test]
fn rejected_data_payload_equation_does_not_poison_a_later_let() {
    // The redirect lets `to-json` constrain the payload without fixing f's grade.
    let src = "let broken = { |f g| \
               to-json !{f () > out}; \
               if true { g () } else { return [fn: { return () }] }; \
               if true { f () } else { g () }; \
               if true { f () } else { echo hi }; \
               let x = g (); return $x }";
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0074"], "{errs:?}");
    let TypeErrorKind::KindMismatch {
        kind: ral_core::ty::Kind::Data,
        witness: Some(witness),
        ..
    } = &errs[0].kind
    else {
        panic!("expected a block where data is needed: {errs:?}");
    };
    assert_eq!(errs[0].kind.render_label(), "a block", "{errs:?}");
    let text = |span: ral_core::source::Span| &src[span.start as usize..span.end as usize];
    let span = errs[0].pos.expect("the joined application has a span");
    let at = src.find("else { g () }").unwrap() + "else { ".len();
    assert_eq!(
        (span.start as usize, text(span)),
        (at, "g ()"),
        "the join that makes the data a block, not the later let, is reported"
    );
    assert_eq!(text(*witness), "to-json !{f () > out}");
}

#[test]
fn rejected_handle_equations_do_not_poison_a_later_await() {
    for rejected_join in [
        "if true { return $g } else { return $f }",
        "if true { return $f } else { return $g }",
    ] {
        let src = format!(
            "let broken = {{ |f g| \
             if true {{ return $f }} else {{ spawn {{ return 1 }} }}; \
             if true {{ return $g }} else {{ spawn {{ return () }} }}; \
             {rejected_join}; \
             if true {{ return $g }} else {{ spawn {{ echo hi }} }}; \
             let x = await $f; return $x }}"
        );
        let errs = raw_errors(&src);
        assert_eq!(codes_of(&errs), ["T0011"], "{src}: {errs:?}");
        assert!(
            matches!(errs[0].kind, TypeErrorKind::CompTyMismatch { .. })
                && mismatch_between(
                    &errs[0],
                    "Handle (Returns Integer)",
                    "Handle (Command[ν] Unit)"
                ),
            "only the Int handle's own payload entails Value: {errs:?}"
        );
    }
}

#[test]
fn numeric_spawn_handle_lists_keep_grade_type_pairing_in_both_orders() {
    // Handle payloads and grades must remain paired (SPEC §17.3).
    // Kind admission protects Handle too; list mismatch advice still applies.
    let hint = "a list holds one type, and this element's differs from its neighbours': to keep different things side by side, write a record, as in `[name: $n, status: $s]`; for alternatives, tag each element and `case` on it downstream";
    for (expression, variable) in [("$[$n - 1]", false), ("$[$n - $n]", true)] {
        for handles in ["[$value, $command]", "[$command, $value]"] {
            let src = format!(
                "let f = {{ |n| let value = spawn {{ return {expression} }}; \
                 let command = spawn {{ echo done }}; return {handles} }}"
            );
            let err = one_error_with_hint(&src, "T0010", hint);
            let value = if variable {
                "Handle (Returns α)"
            } else {
                "Handle (Returns Integer)"
            };
            assert!(
                matches!(err.kind, TypeErrorKind::TyMismatch { .. })
                    && mismatch_between(&err, "Handle Command", value),
                "expected a handle mismatch: {err:?}"
            );
            toplevel_ok(&src.replace("echo done", "return 0"));
        }
    }
}

#[test]
fn twice_fixes_its_callbacks_grade_until_an_explicit_unit_return() {
    // `twice`'s inner let fixes the value grade, even for unit (SPEC §17.5).
    let src = "let twice = { |f| let _ = !$f; !$f }; let c = true; \
               if $c { twice { return () } } else { echo a }";
    let err = one_error_with_hint(
        src,
        "T0011",
        "this branch is a command and an earlier one returns nothing (`()`); give this branch a value of that type too (`… | from-json`, or `return` one), or write the earlier one's value out with `echo`",
    );
    assert_error_in(src, &err, "echo a");
    let repaired = src.replace("twice { return () }", "twice { return () }; return ()");
    toplevel_ok(&repaired);
    assert_eq!(captures(&repaired), 0);
}

#[test]
fn a_key_that_cannot_be_unit_is_not_offered_unit() {
    for name in ["group-by", "sort-list-by"] {
        let src = format!("{name} {{ |x| echo $x }} [1, 2]");
        one_error_with_hint(
            &src,
            "T0011",
            "this block is a command, but a block that returns a value is wanted here: return its output, `{ |…| return !{…} }`",
        );
    }
}

#[test]
fn both_demands_value_blocks_without_implicit_capture() {
    // `both` refuses each command argument without implicit capture.
    for (args, errors) in [
        ("{ echo a } { return b }", 1),
        ("{ return a } { echo b }", 1),
        ("{ echo a } { echo b }", 2),
    ] {
        let src = format!("let pair = both {args}");
        let errs = raw_errors(&src);
        assert_eq!(codes_of(&errs), vec!["T0011"; errors], "{src}: {errs:?}");
        for err in errs {
            assert_eq!(err.hint().as_deref(), Some(COMMAND_VALUE_ARGUMENT_HINT));
        }
        let repaired = src
            .replace("{ echo a }", "{ return !{echo a} }")
            .replace("{ echo b }", "{ return !{echo b} }");
        assert_eq!(
            scheme_at(&toplevel_ok(&repaired), 0),
            "[fst: String, snd: String]"
        );
        assert_eq!(captures(&repaired), errors);
    }
}

#[test]
fn filter_demands_a_bool_block_without_implicit_capture() {
    // `filter` requires Bool-producing blocks (SPEC §17.6).
    let hint = "this block is a command, but a block that returns a Bool is wanted here; for a yes/no answer, `succeeds { … }`";
    for src in [
        "filter { |x| echo $x } [1, 2]",
        "let pred = { |x| echo $x }; filter $pred [1, 2]",
    ] {
        one_error_with_hint(src, "T0011", hint);
    }
    let repaired = "let xs = filter { |x| succeeds { echo $x } } [1, 2]";
    assert_eq!(scheme_at(&toplevel_ok(repaired), 0), "[Integer]");
    assert_eq!(captures(repaired), 0);
}

#[test]
fn decoder_results_cannot_join_commands_in_either_order() {
    // A boundary result has value grade, never command grade (SPEC §17.3).
    // Blame the later arm and retain the weak-boundary note.
    let weak_note = "this type is shared by every use in its unit, and another use fixed it: what `from-json` reads has one type for the whole unit, and every value it yields is checked against that type as it arrives. Write one function per shape, or decode once and bind the result";
    for (first, later, hint) in [
        ("echo a", "from-json < f", VALUE_AFTER_COMMAND_BRANCH_HINT),
        ("from-json < f", "echo a", COMMAND_AFTER_VALUE_BRANCH_HINT),
    ] {
        let src = format!("let c = true; let x = if $c {{ {first} }} else {{ {later} }}");
        let err = one_error_with_hint(&src, "T0011", &format!("{hint}\n{weak_note}"));
        assert_error_in(&src, &err, later);
        let repaired = src.replace("echo a", "return !{echo a}");
        assert_eq!(scheme_at(&toplevel_ok(&repaired), 1), "String");
        assert_eq!(captures(&repaired), 1);
    }
}

#[test]
fn a_function_given_a_thunk_of_itself_keeps_the_argument_cycle_path() {
    for (src, relation) in [
        (
            include_str!("../../../../tests/reject/a-function-given-a-thunk-of-itself.ral"),
            "takes itself as an argument",
        ),
        (
            include_str!("../../../../tests/reject/a-function-applied-to-itself.ral"),
            "is applied to itself",
        ),
        (
            include_str!("../../../../tests/reject/a-function-that-returns-itself.ral"),
            "returns itself",
        ),
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), ["T0073"], "{src}: {errs:?}");
        assert!(errs[0].message().contains(relation), "{src}: {errs:?}");
    }
}

#[test]
fn type_nesting_too_deep_by_doubling_does_not_accuse_the_head_of_being_data() {
    let src = include_str!("../../../../tests/reject/type-nesting-too-deep-by-doubling.ral");
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0003"], "{errs:?}");
    assert_error_in(src, &errs[0], "d10");
    let hint = errs[0].hint().expect("depth guidance");
    assert!(hint.contains("reduce the type's nesting"), "{hint}");
    assert!(!hint.contains("head must be a block"), "{hint}");
}

#[test]
fn binary_record_sharing_by_doubling_checks_in_dag_size() {
    let src = "\
        let d0 = { |x| return [a: $x, b: $x] }\n\
        let d1 = { |x| d0 !{d0 $x} }\n\
        let d2 = { |x| d1 !{d1 $x} }\n\
        let d3 = { |x| d2 !{d2 $x} }\n\
        let d4 = { |x| d3 !{d3 $x} }\n\
        let d5 = { |x| d4 !{d4 $x} }\n\
        let out = d5 1\n\
        return $[ $out == $out ]\n\
    ";
    let errs = raw_errors(src);
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn module_exports_through_recursive_types_are_decided_by_their_leaves() {
    let decoded = "let d = !{to-string '[]' | from-json}";
    let closed = format!("{decoded}; let _ = [$d, [$d]]");
    let errs = unit_errors(Unit::Module, &closed);
    assert!(errs.is_empty(), "{closed}: {errs:?}");
    let open = format!(
        "{decoded}; let _e = !{{to-string '1' | from-json}}; let _ = [$d, [v: $_e, next: $d]]"
    );
    let errs = unit_errors(Unit::Module, &open);
    assert_eq!(codes_of(&errs), ["T0082"], "{open}: {errs:?}");
}

#[test]
fn recursive_definitions_keep_monomorphic_advice_at_the_narrowest_span() {
    for (src, code, blamed) in [
        (
            include_str!("../../../../tests/reject/inner-bind-keeps-the-enclosing-groups-join.ral"),
            "T0011",
            "$[$n + 1]",
        ),
        (
            include_str!("../../../../tests/reject/sibling-arms-grounding-apart.ral"),
            "T0011",
            "5",
        ),
        (
            include_str!(
                "../../../../tests/reject/late-byte-arm-beside-value-payload-arm-under-try.ral"
            ),
            "T0011",
            "echo x",
        ),
        (
            include_str!("../../../../tests/reject/recursive-definition-single-self-type.ral"),
            "T0010",
            "\"s\"",
        ),
        (
            include_str!(
                "../../../../tests/reject/recursive-function-is-monomorphic-within-its-body.ral"
            ),
            "T0010",
            "\"s\"",
        ),
        (
            "let rec = { |n| if $[$n == 0] { return 0 } else { $rec \"s\" } }",
            "T0010",
            "\"s\"",
        ),
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), [code], "{src}: {errs:?}");
        assert_error_in(src, &errs[0], blamed);
        assert!(
            errs[0].hint().is_some_and(|hint| hint.contains(
                "a definition that calls itself is checked at one single type throughout its own body"
            )),
            "{src}: {errs:?}"
        );
    }
}

#[test]
fn recursive_body_context_does_not_relabel_nonrecursive_or_shadowed_calls() {
    for src in [
        "let int = { |x| return $[$x + 1] }; let f = { |n| let _ = !{f $n}; int \"s\" }",
        "let f = { |n| let _ = !{f $n}; let f = { |x| return $[$x + 1] }; f \"s\" }",
        "let f = { |n| if $[$n == 0] { return 0 } else { f $[$n - 1] } }; f \"s\"",
        "let f = { |n| let _ = !{f $n}; return $[1 + \"s\"] }",
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), ["T0010"], "{src}: {errs:?}");
        assert!(
            errs.iter().all(|err| !err
                .hint()
                .is_some_and(|hint| hint.contains("a definition that calls itself"))),
            "{src}: {errs:?}"
        );
    }
}

/// `Exec` heads carrying trailing redirects must elaborate to a plain
/// `Exec` with `redirects` populated — `CompKind::Exec` is the only
/// place redirects-on-shell-call live, and the pipeline analyser
/// relies on that exclusivity at `runtime/pipeline/resolve.rs` (its
/// External fast path destructures `CompKind::Exec` directly).
#[test]
fn elaborator_never_wraps_exec_in_redirect() {
    use ral_core::ir::CompKind;

    // Each source uses an `Exec` head (bare external name, `^name`,
    // `./path`, `~/path`) with trailing redirects of every flavour
    // (stdout, stderr, append, stdin, fd-dup).  All must elaborate to
    // `Exec` with non-empty `redirects` — never to a `Scope::Redirect`
    // wrapping an `Exec`.
    let sources = &[
        "cat < in.txt",
        "echo hi > out.txt",
        "echo hi >> out.txt",
        "cmd 2> err.txt",
        "cmd 2>&1",
        "^cat < in.txt",
        "./run.sh > out.txt",
        "~/bin/tool 2> err.log",
        "cmd < in.txt > out.txt 2>&1",
    ];

    fn walk(comp: &ral_core::ir::Comp, saw_exec_with_redirects: &mut bool) {
        match &comp.item {
            CompKind::Exec(e) if ral_core::test_access::exec_has_redirects(e) => {
                *saw_exec_with_redirects = true;
            }
            CompKind::Lam { body, .. } => walk(body, saw_exec_with_redirects),
            CompKind::Bind { comp, rest, .. } | CompKind::Seq { first: comp, rest } => {
                walk(comp, saw_exec_with_redirects);
                walk(rest, saw_exec_with_redirects);
            }
            CompKind::App { head, .. } => walk(head, saw_exec_with_redirects),
            CompKind::Pipeline { stages } => {
                for s in stages {
                    walk(s, saw_exec_with_redirects);
                }
            }
            CompKind::If { then, else_, .. } => {
                walk(then, saw_exec_with_redirects);
                walk(else_, saw_exec_with_redirects);
            }
            CompKind::Case { arms, .. } => {
                for arm in arms {
                    walk(
                        ral_core::test_access::case_arm_comp(arm),
                        saw_exec_with_redirects,
                    );
                }
            }
            _ => {}
        }
    }

    for src in sources {
        let ast =
            ral_core::syntax::parser::parse(src).unwrap_or_else(|e| panic!("parse {src:?}: {e}"));
        let top = ral_core::elaborator::elaborate(&ast, [], None, &mut crate::common::no_modules)
            .expect("elaborate");
        let mut saw = false;
        for phrase in &top {
            let comp: &ral_core::ir::Comp = match &phrase.item {
                ral_core::ir::Phrase::Define { comp, .. } | ral_core::ir::Phrase::Run(comp) => comp,
            };
            walk(comp, &mut saw);
        }
        assert!(
            saw,
            "test bug: {src:?} elaborated without producing an `Exec` \
             with non-empty redirects — the invariant test would pass \
             vacuously.  Adjust the source to exercise the Exec+redirect \
             elaboration path."
        );
    }
}

#[test]
fn a_weak_sibling_field_does_not_taint_an_unrelated_clash() {
    let src = "\
        let want = { |r| let _ = $r[cfg]; return $[$r[count] + 1] }\n\
        let raw = !{to-string '1' | from-json}\n\
        want [cfg: $raw, count: 'oops']\n\
    ";
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0010"], "{errs:?}");
    let hint = errs[0].hint().unwrap_or_default();
    assert!(!hint.contains("from-json"), "{hint}");
}

#[test]
fn a_weak_use_of_one_declared_field_does_not_taint_its_siblings() {
    // `frame` and `message` are both `String` in the declared error record.
    let src = "\
        let raw = !{to-string '1' | from-json}\n\
        try { fail 'boom' } { |e| let _ = [$e[frame], $raw]; return $[$e[message] + 1] }\n\
    ";
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0074"], "{errs:?}");
    let hint = errs[0].hint().unwrap_or_default();
    assert!(!hint.contains("from-json"), "{hint}");
}

#[test]
fn a_shape_clash_under_a_commitment_cites_the_committing_binding() {
    let src = "\
        let run_with_int = { |cb| cb 1 }\n\
        let caller = { |cb| let _ = !{cb}; run_with_int $cb }\n\
    ";
    let errs = raw_errors(src);
    assert_eq!(codes_of(&errs), ["T0011"], "{errs:?}");
    let hint = errs[0].hint().expect("commitment guidance");
    assert!(hint.contains("marked binding"), "{hint}");
}

#[test]
fn an_inner_refusal_does_not_hide_what_a_stage_writes() {
    let errs = raw_errors("return [a: $[1 + 'x']] | upper");
    assert_eq!(codes_of(&errs), ["T0011", "T0010", "T0050"], "{errs:?}");
}

#[test]
fn source_order_record_and_map_checking_respects_written_order() {
    let record_order = "\
        let probe = { |f| return [\n\
            z: { if true { !{$f} } else { echo hi } },\n\
            a: { let out = !{$f}; return $out }\n\
        ] }\n\
    ";
    let errs = raw_errors(record_order);
    assert!(
        errs.is_empty(),
        "record checked out of source order: {errs:?}"
    );

    let map_order = "let _ = [:, z: 1, a: 'two']";
    let errs = raw_errors(map_order);
    assert_eq!(codes_of(&errs), ["T0010"], "{errs:?}");
    assert_error_in(map_order, &errs[0], "'two'");
}

#[test]
fn over_parameterized_arms_and_handler_bodies_report_exact_reasons_and_spans() {
    for src in [
        "try { echo ok } { |e extra| echo $extra }",
        "let h = { |e extra| echo $extra }; try { echo ok } $h",
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), ["T0011"], "{src}: {errs:?}");
        let hint = errs[0].hint().expect("try handler hint");
        assert!(
            hint.contains("a `try` handler is given the error"),
            "{src}: {hint}"
        );
    }

    for over_handler in [
        "within [handlers: [:, tool: { |args extra| echo $extra }]] { tool }",
        "let h = { |args extra| echo $extra }; within [handlers: [:, tool: $h]] { tool }",
    ] {
        let errs = raw_errors(over_handler);
        assert_eq!(codes_of(&errs), ["T0011"], "{over_handler}: {errs:?}");
        let hint = errs[0].hint().expect("handler params hint");
        assert!(hint.contains("{ |args|"), "{over_handler}: {hint}");
    }
}

#[test]
fn discarded_join_and_scope_statements_push_ready_shape_to_offending_leaf() {
    for src in [
        "if true { upper } else { echo hi }",
        "gather { if true { upper } else { echo hi } }",
    ] {
        let errs = raw_errors(src);
        assert_eq!(codes_of(&errs), ["T0050"], "{src}: {errs:?}");
        assert_error_in(src, &errs[0], "upper");
    }
}

// ─── Suspension is syntax ─────────────────────────────────────────────────

/// The computation the `let` at phrase `index` runs.
fn defined(top: &Toplevel, index: usize) -> &Comp {
    let Phrase::Define { comp, .. } = &top.phrases[index].item else {
        panic!(
            "expected a Define at {index}, got {:?}",
            top.phrases[index].item
        );
    };
    comp
}

/// The hoist stays outside the suspension: it runs once, at the binding, and
/// only the function-typed call is suspended.
#[test]
fn a_function_typed_let_hoists_its_operand_outside_the_suspension() {
    let top = toplevel_ok(
        "let c = { return 0 }\n\
         let get = nth !{c}\n\
         return ()",
    );
    let comp = defined(&top, 1);
    let CompKind::Bind {
        comp: hoist, rest, ..
    } = &comp.item
    else {
        panic!("expected the hoist's Bind, got {:?}", comp.item);
    };
    assert!(
        matches!(hoist.item, CompKind::Force(_)),
        "the hoisted operand runs at the binding: {:?}",
        hoist.item
    );
    let call = suspended_tail(rest);
    assert!(
        !matches!(call.item, CompKind::Bind { .. } | CompKind::Seq { .. }),
        "the suspension holds the call alone: {:?}",
        call.item
    );
}

/// A tail that is not a `to` or `;` is suspended whole.
#[test]
fn a_function_typed_if_is_suspended_whole() {
    let top = toplevel_ok(
        "let add = { |a b| return $[$a + $b] }\n\
         let g = if true { add 1 } else { add 2 }\n\
         return ()",
    );
    let branch = suspended_tail(defined(&top, 1));
    assert!(
        matches!(branch.item, CompKind::If { .. }),
        "the whole `if` is the suspended body: {:?}",
        branch.item
    );
}

/// A right-hand side that already produces a value is bound as it stands.
#[test]
fn a_producer_let_gets_no_suspension() {
    let top = toplevel_ok(
        "let k = { |x| return $x }\n\
         let n = 3\n\
         return ()",
    );
    let CompKind::Return(Val::Thunk(block)) = &defined(&top, 0).item else {
        panic!(
            "expected k's Return(Thunk(..)), got {:?}",
            defined(&top, 0).item
        );
    };
    assert!(
        matches!(block.shape().item, CompKind::Lam { .. }),
        "k's block is the lambda itself: {:?}",
        block.shape().item
    );
    assert!(
        matches!(defined(&top, 1).item, CompKind::Return(Val::Int(3))),
        "n is the value itself: {:?}",
        defined(&top, 1).item
    );
}

/// A block forced in place is part of the written spine, by `force {M} ≡ M`:
/// its prefix runs at the binding, and only its function-typed tail is suspended.
#[test]
fn a_function_typed_let_runs_a_forced_blocks_prefix() {
    let top = toplevel_ok(
        "let add = { |a b| return $[$a + $b] }\n\
         let f = !{ echo hi; add 1 }\n\
         return ()",
    );
    let comp = defined(&top, 1);
    let CompKind::Force(Val::Thunk(block)) = &comp.item else {
        panic!("expected the forced block, got {:?}", comp.item);
    };
    let CompKind::Seq { rest, .. } = &block.shape().item else {
        panic!("expected the block's `;`, got {:?}", block.shape().item);
    };
    let call = suspended_tail(rest);
    assert!(
        !matches!(call.item, CompKind::Seq { .. }),
        "the echo runs at the binding: {:?}",
        call.item
    );
}
