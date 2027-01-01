//! Principal types, checked IR and located refusals. A type error whose words
//! and position are its whole story is a script of `tests/reject/`.

mod binding_modes;
mod perimeter;
mod prelude;

use crate::common::{no_modules, schemes_for};
use ral_core::Builtins;
use ral_core::compile::{CompileError, compile_and_typecheck};
use ral_core::ir::{Comp, CompKind, GroupNode, Phrase, Toplevel, Val};
use ral_core::source::FileId;
use ral_core::test_helper::rc_source;
use ral_core::ty::Scheme;
use ral_core::typecheck::table::{GRANT, RC};
use ral_core::typecheck::{TypeError, TypeErrorKind, Unit};
use std::sync::Arc;

fn check(src: &str, builtins: &Builtins, unit: Unit) -> Result<Toplevel, Vec<TypeError>> {
    match compile_and_typecheck(
        src,
        schemes_for(builtins),
        FileId::DUMMY,
        None,
        unit,
        &ral_core::process::SessionScope::default().child(),
        &mut no_modules,
    ) {
        Ok(top) => Ok(top),
        Err(CompileError::Types(errors)) => Err(errors),
        Err(other) => panic!("{src}: {other:?}"),
    }
}

fn checked(src: &str) -> Toplevel {
    check(src, &Builtins::default(), Unit::Script).unwrap_or_else(|e| panic!("{src}: {e:?}"))
}

fn errors_in(unit: Unit, src: &str) -> Vec<TypeError> {
    check(src, &Builtins::default(), unit)
        .err()
        .unwrap_or_default()
}

fn raw_errors(src: &str) -> Vec<TypeError> {
    errors_in(Unit::Script, src)
}

fn codes_of(errs: &[TypeError]) -> Vec<&'static str> {
    errs.iter().map(|e| e.kind.code()).collect()
}

/// The one error of `src`, whose code is `code`.
#[track_caller]
fn refused(src: &str, code: &str) -> TypeError {
    let mut errs = raw_errors(src);
    assert_eq!(codes_of(&errs), [code], "{src}: {errs:?}");
    errs.remove(0)
}

/// The source text `err` blames.
fn blamed<'s>(src: &'s str, err: &TypeError) -> &'s str {
    &src[err.pos.expect("a located error").range()]
}

fn define<'t>(top: &'t Toplevel, name: &str) -> (&'t Comp, &'t Arc<Scheme>) {
    top.phrases
        .iter()
        .rev()
        .find_map(|phrase| match &phrase.item {
            Phrase::Define { comp, schemes, .. } => {
                let (_, scheme) = schemes.iter().find(|(n, _)| n.as_ref() == name)?;
                Some((comp.as_ref(), scheme))
            }
            Phrase::Run(_) => None,
        })
        .unwrap_or_else(|| panic!("no `let {name}`"))
}

fn scheme(top: &Toplevel, name: &str) -> String {
    define(top, name).1.to_string()
}

/// How many `Capture` nodes the checker wrote, anywhere in the tree, whose
/// `Debug` form names every node.
fn captures(top: &Toplevel) -> usize {
    format!("{top:?}").matches("Capture(").count()
}

/// Each program closes the names beside it at the types beside them.
#[test]
fn a_binding_closes_at_its_principal_type() {
    // A type that admits unit keeps its fresh grade (SPEC §18.4).
    for (src, want) in [
        (
            "let h = spawn { echo hi }; let c = { await $h }; let x = await $h",
            &[("h", "Handle Command"), ("c", "Command"), ("x", "String")][..],
        ),
        (
            "let h = spawn \"t\" { $[1] }; let n = await $h",
            &[("h", "Handle (Returns Int)"), ("n", "Int")],
        ),
        (
            "let c = { gather { echo hi } }; let n = { gather { $[1] } }",
            &[("c", "Command"), ("n", "Returns Int")],
        ),
        // A scope produces what its body does; a guard's release is discarded.
        (
            "let a = { within [] { echo hi } }; let b = { grant [] { $[1] } }\n\
             let c = { guard { () } { |_| echo hi } { |_ _| $[7] } }",
            &[("a", "Command"), ("b", "Returns Int"), ("c", "Command")],
        ),
        // A redirected stdout leaves unit at any grade, a fed stdin a command.
        (
            "let a = { echo hi > f }; let b = { cat < f }",
            &[("a", "∀ν. Returns[ν] Unit"), ("b", "Command")],
        ),
        (
            "let f = { |x| let _ = $[$x + 1]; let _ = !{g \"s\"}; return true }\n\
             let g = { |y| let _ = !{upper $y}; let _ = !{f $[1]}; return $[1] }",
            &[("f", "Int → Returns Bool"), ("g", "String → Returns Int")],
        ),
        (
            "let id = { |x| return $x }; let [f, g] = [$id, $id]\n\
             let a = f $[1]; let b = f 's'; let c = g $[2]; let d = g 't'",
            &[("a", "Int"), ("b", "String"), ("c", "Int"), ("d", "String")],
        ),
        // Rows print sorted by label, whatever order the body read them in.
        (
            "let ab = { |r| let a = $r[a]; let b = $r[b]; return [x: $a, y: $b] }\n\
             let ba = { |r| let b = $r[b]; let a = $r[a]; return [x: $a, y: $b] }",
            &[
                ("ab", "∀α β ρ. [a: α, b: β, ...ρ] → Returns [x: α, y: β]"),
                ("ba", "∀α β ρ. [a: α, b: β, ...ρ] → Returns [x: α, y: β]"),
            ],
        ),
        (
            "let f = { |g| !$g | cat }",
            &[("f", "∀ν. {Returns[ν] Unit} → Command")],
        ),
        (
            "let pick = { |m k| $m[$k] }",
            &[("pick", "∀α ν. Map α → String → Returns[ν] α")],
        ),
        (
            "let first = { |xs| $xs[0] }",
            &[("first", "∀α ν. [α] → Returns[ν] α")],
        ),
        (
            "let pick = { |xs i| let j = $[$i + 1]; nth $j $xs }",
            &[("pick", "∀α ν. [α] → Int → Returns[ν] α")],
        ),
        (
            "let walk = { |doc keys| fold { |node key| return $node[$key] } $doc $keys }",
            &[("walk", "(μα. Map α) → [String] → Returns μα. Map α")],
        ),
        (
            "let sum = { |a b| let _ = $[$a < $b]; return $[$a + $b] }",
            &[("sum", "∀α:number. α → α → Returns α")],
        ),
        (
            "let f = { |t| !$t > out }; let x = f { echo hi }; let n = f { return $[42] }",
            &[
                ("f", "∀α ν ξ. {Returns[ν] α} → Returns[ξ] α"),
                ("x", "Unit"),
                ("n", "Int"),
            ],
        ),
        (
            "let direct = { |f| let a = $f; let b = f $[1]; return $b }\n\
             let returned = { |f| let h = !$f; let b = h $[1]; return $b }",
            &[
                ("direct", "∀α ν. {Int → Returns α} → Returns[ν] α"),
                (
                    "returned",
                    "∀α ν. {Returns {Int → Returns α}} → Returns[ν] α",
                ),
            ],
        ),
        // A block returned is a type of its own, and a call goes on into it.
        (
            "let make = { |x| let _ = $[0]; return { |y| return [$x, $y] } }; let pair = make $[1] $[2]\n\
             let given = { |x| let p = make $x $[2]; return $p }; let ask = { |f| f $[2] $[3] }",
            &[
                ("make", "∀α. α → Returns {α → Returns [α]}"),
                ("pair", "[Int]"),
                ("given", "Int → Returns [Int]"),
                ("ask", "∀ϕ. {Int → Int → ϕ} → ϕ"),
            ],
        ),
        // Each of a group's members is told what the others' texts return.
        (
            "let even = { |n| let k = $[$n - 1]; return { |s| odd $k $s } }\n\
             let odd = { |n| if $[$n == 0] { return { |s| $s } } else { return { |s| even $n $s } } }",
            &[("even", "∀α ν. Int → Returns {α → Returns[ν] α}")],
        ),
    ] {
        let top = checked(src);
        for (name, want) in want {
            assert_eq!(scheme(&top, name), *want, "`{name}` of {src}");
        }
    }
}

#[test]
fn well_typed_programs_check() {
    for src in [
        // `workers` lists rows at their documented types.
        "let w = workers; let id = $[$w[0][id] + 1]\n\
         let t = string-replace 'x' 'y' $w[0][title]; let e = $[$w[0][elapsed] + 1.0]\n\
         case $w[0][state] [`running: { |_| () }, `stopping: { |_| () }, `ready: { |_| () }]",
        // `poll` has four outcomes.
        "let h = spawn { return $[1] }; case !{poll $h} [\n\
             `running: { |r| let _ = $[$r[elapsed] + 1.0]; length !{lines !{bytes-to-string $r[stdout]}} },\n\
             `stopping: { |s| let _ = $[$s[elapsed] + 1.0]; $[-1] },\n\
             `ready: { |d| case $d[outcome] [`ok: { |v| $v }, `err: { |_| $[-2] }, `exited: { |n| $n }, `stopped: { |_| $[-4] }] },\n\
             `consumed: { |c| let _ = $[$c[elapsed] + 1.0]; $[-3] }]",
        // The record's fields are checked as written: `z` leaves `f` free for `a`.
        "let probe = { |f| return [\n\
            z: { if true { !{$f} } else { echo hi } },\n\
            a: { let out = !{$f}; return $out }] }",
        // A call on a head of unknown type checks its literal blocks last.
        "let test = { |k f| k { let s = !$f; return $s } [$f, { echo hi }] }",
        // An argument tells what the call does with the one after it.
        "let app = { |f x| f $x }\n\
         app { |p q| echo \"$p $q\" } $[1] $[2]; app { |p| return { |q| echo $q } } $[1] $[2]",
        // A group's texts tell of the blocks they return, and of the last arm.
        "let go = { |n| return { |a| return { |b|\n\
            if $[$n == 0] { return $b } else { go $[0] $a $b } } } }; let x = go $[1] $[2] $[3]",
        "let step = { |v| case $v [`go: { |_| let _ = step `done () $[1]; step `done },\n\
             _: { |_| return { |x| return $x } }] }",
        // A type of 2^32 leaves is a graph of 32 nodes.
        "let d0 = { |x| return [a: $x, b: $x] }; let d1 = { |x| d0 !{d0 $x} }\n\
         let d2 = { |x| d1 !{d1 $x} }; let d3 = { |x| d2 !{d2 $x} }\n\
         let d4 = { |x| d3 !{d3 $x} }; let d5 = { |x| d4 !{d4 $x} }\n\
         let out = d5 $[1]; return $[$out == $out]",
    ] {
        checked(src);
    }
}

/// The first error of each program blames exactly the text beside it.
#[test]
fn a_type_error_blames_the_narrowest_text() {
    for (src, want) in [
        ("let f = { |x| return $[$x + 1] }\n!{f hello}", "hello"),
        ("let n = $[42]\nupper $n", "$n"),
        ("if true { return $[1] } else { return hello }", "hello"),
        ("if 99 { return $[1] } else { return $[2] }", "99"),
        ("if $nope { echo a }", "$nope"),
        ("if false { echo a } elsif $l[0] { echo b }", "$l[0]"),
        ("let r = $[[a: 1]]\nreturn $r[a][b]", "[b]"),
        ("'foo' bar baz", "'foo'"),
        ("let t = $[42]\nlet x = !$t", "!$t"),
        ("let x = $try", "$try"),
        ("case $[`ok 5] [`ok: { |s| !{upper $s} }]", "$s"),
        ("let x = $[1]\ncase $x [`ok: { |i| return $i }]", "$x"),
        ("return $[[1, hello]]", "hello"),
        ("let n = $[42]\nreturn [...$n]", "$n"),
        ("let n = $[42]\nlet m = $[[...$n, a: 1]]", "$n"),
        ("let _ = $[[:, z: 1, a: 'two']]", "'two'"),
        ("let k = \"x\"\nlet m = $[[$k: 1, $k: \"two\"]]", "\"two\""),
        (
            "return `card [`text [spans: [\"plain\", [role: \"ok\", text: \"y\"]]]]",
            "[role: \"ok\", text: \"y\"]",
        ),
        (
            "return `card [`text [spans: [[role: \"code\", text: \"x\"], [text: \"y\"]]]]",
            "[text: \"y\"]",
        ),
        ("within [dir: $[7]] { echo hi }", "$[7]"),
        ("within [zzz: 17, aaa: 23] { return () }", "17"),
        ("echo hi | !{ |x| echo $x } | upper", "!{ |x| echo $x }"),
    ] {
        let errs = raw_errors(src);
        assert_eq!(blamed(src, errs.first().expect(src)), want, "{src}");
    }
}

#[test]
fn a_hint_is_specific_to_the_clash() {
    for (src, code, hint) in [
        (
            "spawn $[1] { $[1] }",
            "T0010",
            "a spawn's title is a String",
        ),
        (
            "try { echo ok } { |e extra| echo $extra }",
            "T0011",
            "a `try` handler is given the error",
        ),
        (
            "let h = { |e extra| echo $extra }; try { echo ok } $h",
            "T0011",
            "a `try` handler is given the error",
        ),
        (
            "let h = { |args extra| echo $extra }; within [handlers: [:, tool: $h]] { tool }",
            "T0011",
            "{ |args|",
        ),
        (
            "let f = { |a b| echo \"$a $b\" }; let g = f left > out",
            "T0011",
            "it writes nothing for `>` to send",
        ),
    ] {
        let err = refused(src, code);
        assert!(
            err.hint().is_some_and(|h| h.contains(hint)),
            "{src}: {err:?}"
        );
    }
    checked("let f = { |a b| echo \"$a $b\" }; let g = { |b| f left $b > out }");
    // A pattern's names constrain each other before either generalises.
    for pattern in ["[a, [b]]", "[[b], a]"] {
        refused(&format!("let {pattern} = []\nlet c = $[$a + 1]"), "T0074");
    }
    // A refusal inside a stage does not hide what the stage writes.
    let errs = raw_errors("!{ return [a: $[1 + 'x']] } | upper");
    assert_eq!(codes_of(&errs), ["T0011", "T0074", "T0011"], "{errs:?}");
}

#[test]
fn the_parts_of_a_try_an_exits_and_a_chain_are_producers() {
    for src in [
        "try { |x| echo $x } { |_| () }",
        "let at = { |i| try { nth $i } { |_| nth $[0] } }",
        "try { echo a } { |_| nth $[0] }",
        "let f = { |x| echo $x }; try $f { |_| () }",
        "let h = { |_| nth $[0] }; try { echo a } $h",
        "{ |f| try { !$f a } { |_| nth $[0] } }",
        "let at = { |i| exits [1] { nth $i } { |_| nth $[0] } }",
        "let at = { |i| nth $i ? nth $[0] }",
        // An argument left out.
        "try { nth $[0] } { |_| echo b }",
    ] {
        let errs = raw_errors(src);
        assert!(!errs.is_empty(), "{src}");
        for err in &errs {
            assert!(
                (err.hint()).is_some_and(|h| h.contains("take the argument outside")),
                "{src}: {err:?}"
            );
        }
    }
    // The context wants a function: it is no demand on the parts.
    let errs = raw_errors("{ |i| if true { nth $[1] } else { try { nth $i } { |_| nth $[0] } } }");
    let told = errs
        .iter()
        .filter(|err| (err.hint()).is_some_and(|h| h.contains("take the argument outside")));
    assert_eq!((told.count(), errs.len()), (2, 3), "{errs:?}");
    // A form's text shows a producer, so a call of it splits in either order.
    let f = "let f = { |x| g $x }";
    for g in [
        "let g = { try { return $upper } { |_| return $f } }",
        "let g = { within [] { return $f } }",
    ] {
        checked(&format!("{f}\n{g}\nf hi"));
        checked(&format!("{g}\n{f}\nf hi"));
    }
    checked("let at = { |i xs| try { nth $i $xs } { |_| nth $[0] $xs } }");
    checked("let at = { |i xs| exits [1] { nth $i $xs } { |_| nth $[0] $xs } }");
    checked("let at = { |i xs| nth $i $xs ? nth $[0] $xs }");
    for (src, name, want) in [
        (
            "let t = { |b h| try $b $h }",
            "t",
            "∀α ν. {Returns[ν] α} → {[frame: String, message: String, site: [col: Int, line: Int, script: String], status: Int] → Returns[ν] α} → Returns[ν] α",
        ),
        // A further argument is applied to what `retry` returns (App-U).
        (
            "let r = { |b| retry $[2] $b x }",
            "r",
            "∀ϕ. {Returns {String → ϕ}} → ϕ",
        ),
    ] {
        let top = checked(src);
        assert_eq!(scheme(&top, name), want, "{src}");
    }
}

#[test]
fn a_redirects_operand_is_any_scalar() {
    for redirect in ["<", "<<", ">", ">>", ">~", "2>", "2>>"] {
        checked(&format!("let target = 42; echo hi {redirect} $target"));
        refused(
            &format!("let target = [1, 2]; echo hi {redirect} $target"),
            "T0074",
        );
        refused(&format!("!{{ return () }} {redirect} $missing"), "T0071");
    }
    checked("let target = true; echo hi > $target");
}

#[test]
fn discarded_join_and_scope_statements_push_ready_shape_to_offending_leaf() {
    for src in [
        "if true { upper } else { echo hi }",
        "gather { if true { upper } else { echo hi } }",
    ] {
        assert_eq!(blamed(src, &refused(src, "T0011")), "upper", "{src}");
    }
}

/// The advice on a definition's own calls, given only where one is at fault.
#[test]
fn recursion_is_blamed_only_for_a_definitions_own_calls() {
    const ADVICE: &str = "inside its own definition, `f` is not generic";
    for (src, advised) in [
        (
            "let f = { |x| let _ = !{f $[1]}; let _ = !{f \"s\"}; return $x }",
            true,
        ),
        (
            "let int = { |x| return $[$x + 1] }; let f = { |n| let _ = !{f $n}; int \"s\" }",
            false,
        ),
        (
            "let f = { |n| let _ = !{f $n}; let f = { |x| return $[$x + 1] }; f \"s\" }",
            false,
        ),
        (
            "let f = { |n| if $[$n == 0] { return $[0] } else { f $[$n - 1] } }; f \"s\"",
            false,
        ),
    ] {
        let err = refused(src, "T0010");
        assert_eq!(blamed(src, &err), "\"s\"", "{src}");
        assert_eq!(
            err.hint().is_some_and(|h| h.contains(ADVICE)),
            advised,
            "{src}"
        );
    }
}

/// A decoder's note is given only where its result meets the clash.
#[test]
fn a_weak_field_does_not_taint_its_siblings_clash() {
    for (src, code) in [
        (
            "let want = { |r| let _ = $r[cfg]; return $[$r[count] + 1] }\n\
             let raw = !{to-string '1' | from-json}\nwant [cfg: $raw, count: 'oops']",
            "T0010",
        ),
        (
            "let raw = !{to-string '1' | from-json}\n\
             try { fail [status: 1, message: 'boom'] } { |e| let _ = [$e[frame], $raw]; return $[$e[message] + 1] }",
            "T0074",
        ),
    ] {
        let hint = refused(src, code).hint().unwrap_or_default();
        assert!(!hint.contains("from-json"), "{hint}");
    }
}

#[test]
fn module_exports_through_recursive_types_are_decided_by_their_leaves() {
    let decoded = "let d = !{to-string '[]' | from-json}";
    let closed = format!("{decoded}; let _ = [$d, [$d]]");
    assert_eq!(
        codes_of(&errors_in(Unit::Module, &closed)),
        Vec::<&str>::new()
    );
    let open = format!(
        "{decoded}; let _e = !{{to-string '1' | from-json}}; let _ = [$d, [v: $_e, next: $d]]"
    );
    assert_eq!(codes_of(&errors_in(Unit::Module, &open)), ["T0082"]);
}

// ─── Host files and grants ──────────────────────────────────────────────────

/// Each hint for missing keys pastes, as printed, into a file that checks.
#[test]
fn a_missing_keys_hint_pastes_cleanly() {
    let rc = Unit::Host(&RC);
    let pasted = |src: &str, blamed_text: &str| {
        let errs = errors_in(rc, src);
        assert_eq!(codes_of(&errs), ["T0081"], "{src}: {errs:?}");
        assert_eq!(blamed(src, &errs[0]), blamed_text);
        let hint = errs[0].hint().expect("every key has a blank");
        hint.strip_prefix("write them at their defaults, `` ")
            .and_then(|hint| hint.strip_suffix(" ``"))
            .expect("a pasteable list")
            .to_owned()
    };
    let whole = format!("return [{}]", pasted("", ""));
    assert_eq!(
        codes_of(&errors_in(rc, &whole)),
        Vec::<&str>::new(),
        "{whole}"
    );

    let partial = "[open-files: `set $[128]]";
    let nested = pasted(&rc_source(&[("limits", partial)]), partial);
    let repaired = rc_source(&[("limits", &format!("[open-files: `set $[128], {nested}]"))]);
    assert_eq!(
        codes_of(&errors_in(rc, &repaired)),
        Vec::<&str>::new(),
        "{repaired}"
    );
}

/// A clash in a grant is worded by its vocabulary, whether the value is
/// written in the form, bound before it, or written in a profile.
#[test]
fn a_grants_clash_is_worded_in_its_vocabulary() {
    let place =
        "`` `cwdd `` is not a place; a place is one of `` `any ``, `` `absolute ``, `` `cwd ``, ";
    let profile = Unit::Host(&GRANT);
    for (unit, src, code, message) in [
        (
            Unit::Script,
            "let t = [`cwdd .]\ngrant [allow: [read: $t]] { return $[1] }",
            "T0020",
            place,
        ),
        (profile, "return [allow: [read: [`cwdd .]]]", "T0020", place),
        (
            Unit::Script,
            "grant [deny: [gpu: true]] { return $[1] }",
            "T0010",
            "expected a list of GPUs, got a Bool",
        ),
        (
            Unit::Script,
            "grant [allow: [editor: [`wirte]]] { return $[1] }",
            "T0020",
            "`` `wirte `` is not a verb",
        ),
        (
            Unit::Script,
            "let t = $[[`cwd 1]]\ngrant [allow: [read: $t]] { return $[1] }",
            "T0010",
            "",
        ),
        (profile, "return [allow: [run: [`name false]]]", "T0010", ""),
        (
            profile,
            "return [allow: [run: [`bundled]], deny: [run: [`bundled 'ls']]]",
            "T0010",
            "",
        ),
        (
            profile,
            "return [allow: [run: [`dir `bundled]]]",
            "T0020",
            "`` `bundled `` is not a place or a selector",
        ),
        (
            Unit::Script,
            "grant [allow: ()] { return $[1] }",
            "T0079",
            "`allow` is a table",
        ),
        (profile, "return [deny: ()]", "T0079", "`deny` is a table"),
        (
            profile,
            "return [detach: true]",
            "T0076",
            "unknown key 'detach'",
        ),
    ] {
        let errs = errors_in(unit, src);
        assert_eq!(codes_of(&errs), [code], "{src}: {errs:?}");
        assert!(
            errs[0].message().starts_with(message),
            "{src}: {}",
            errs[0].message()
        );
    }
}

/// The equation that meets the closed row refuses `cwdd`, in either order.
#[test]
fn a_grants_list_is_checked_in_either_statement_order() {
    let form = "grant [allow: [run: $t]] { return $[1] }";
    let fix = "let _ = [$t, [`cwdd .]]";
    for (first, second, code, at) in [
        (form, fix, "T0021", "[`cwdd .]"),
        (fix, form, "T0020", "$t"),
    ] {
        let src = format!("let f = {{ |t|\n{first}\n{second}\n}}");
        let err = refused(&src, code);
        assert_eq!(
            err.pos.expect("a location").start as usize,
            src.rfind(at).unwrap()
        );
        assert_eq!(blamed(&src, &err), at);
    }
}

// ─── `detach`, a value builtin a host installs ──────────────────────────────

#[cfg(unix)]
#[test]
fn detach_is_a_value_taking_its_argv_as_one_list() {
    let builtins = Builtins {
        statics: vec![ral_core::shell::builtins::DETACH_BUILTIN],
        ..Builtins::default()
    };
    let top = check(
        "let f = $detach; let bg = detach 'docs'; let xs = ['300']; detach 'nap' /bin/sleep [...$xs]",
        &builtins,
        Unit::Script,
    )
    .expect("detach is bound, partly applied and spread into");
    let receipt = "Returns [desc: String, pid: Int]";
    assert_eq!(
        scheme(&top, "f"),
        format!("String → String → [String] → {receipt}")
    );
    assert_eq!(scheme(&top, "bg"), format!("String → [String] → {receipt}"));
    for (src, code, hint) in [
        ("detach 'nap' sleep 300", "T0010", ""),
        ("detach 'nap' sleep $[[300]]", "T0010", ""),
        (
            "detach 'docs' python3 -m http.server",
            "T0011",
            "from the third on as one list",
        ),
        (
            "within [handlers: [:, detach: { |a| return $[1] }]] { () }",
            "T0011",
            "stands in for a command",
        ),
    ] {
        let errs = check(src, &builtins, Unit::Script).expect_err(src);
        assert_eq!(codes_of(&errs), [code], "{src}: {errs:?}");
        assert!(
            errs[0].hint().unwrap_or_default().contains(hint),
            "{src}: {errs:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_spread_into_detach_goes_inside_its_argv_list() {
    let builtins = Builtins {
        statics: vec![ral_core::shell::builtins::DETACH_BUILTIN],
        ..Builtins::default()
    };
    let src = "let xs = ['300']; detach 'nap' /bin/sleep ...$xs";
    let errs = check(src, &builtins, Unit::Script).expect_err(src);
    assert_eq!(codes_of(&errs), ["T0056"]);
    assert!(
        errs[0]
            .hint()
            .unwrap()
            .contains("spread inside it, `[...$xs]`")
    );
}

// ─── Checked IR ─────────────────────────────────────────────────────────────

/// The suspended body of `comp`, which is `Return(Thunk(body))`.
fn suspended(comp: &Comp) -> &Comp {
    let CompKind::Return(Val::Thunk(node)) = &comp.item else {
        panic!("expected a suspension, got {:?}", comp.item);
    };
    node.shape()
}

#[test]
fn checked_mutual_recursion_projections_share_one_group_arc() {
    let top = checked("let f = { |x| g $x }\nlet g = { |y| f $y }");
    let group = |name: &str| -> &Arc<GroupNode> {
        let CompKind::Rec { group, .. } = &suspended(define(&top, name).0).item else {
            panic!("expected a projection of a group");
        };
        group
    };
    assert!(Arc::ptr_eq(group("f"), group("g")));
    let members: Vec<_> = group("f").shape().iter().map(|(n, _)| n.as_ref()).collect();
    assert_eq!(members, ["f", "g"]);
}

/// What runs before a function-typed `let`'s tail runs at the binding; the
/// tail alone is suspended, whole.
#[test]
fn a_function_typed_let_suspends_its_tail_alone() {
    let top = checked(
        "let add = { |a b| return $[$a + $b] }\nlet c = { return $[0] }\n\
         let three = { |a b c| return $[$a + $b + $c] }\n\
         let hoisted = three !{c} !{c}\n\
         let branch = if true { add $[1] } else { add $[2] }\n\
         let forced = !{ echo hi; add $[1] }\n\
         let inner = { |n| let k = add $[2]; k $n }\n\
         let n = $[3]",
    );
    let of = |name: &str| define(&top, name).0;

    let mut hoisted = of("hoisted");
    for _ in 0..2 {
        let CompKind::Bind { comp, rest, .. } = &hoisted.item else {
            panic!("expected a hoist: {hoisted:?}");
        };
        assert!(matches!(comp.item, CompKind::Force(_)), "{comp:?}");
        hoisted = rest;
    }
    assert!(
        matches!(suspended(hoisted).item, CompKind::App { .. }),
        "{hoisted:?}"
    );

    assert!(matches!(suspended(of("branch")).item, CompKind::If { .. }));

    let CompKind::Force(Val::Thunk(block)) = &of("forced").item else {
        panic!("expected the forced block: {:?}", of("forced"));
    };
    let CompKind::Seq { rest, .. } = &block.shape().item else {
        panic!("expected the block's `;`: {:?}", block.shape());
    };
    assert!(matches!(suspended(rest).item, CompKind::App { .. }));

    let CompKind::Lam { body, .. } = &suspended(of("inner")).item else {
        panic!(
            "a block that is a function is suspended once: {:?}",
            of("inner")
        );
    };
    let CompKind::Bind { comp: k, .. } = &body.item else {
        panic!("expected k's binding: {body:?}");
    };
    assert!(matches!(suspended(k).item, CompKind::App { .. }));

    assert!(matches!(of("n").item, CompKind::Return(Val::Int(3))));
}

/// A refused equation leaves no trace that a later statement trips over.
#[test]
fn a_rejected_equation_does_not_poison_what_follows() {
    let mut programs = Vec::new();
    for join in ["if true $g else $f", "if true $f else $g"] {
        programs.push(format!(
            "let broken = {{ |f g| \
             if true $f else {{ return $[1] }}; \
             if true $g else {{ return () }}; \
             {join}; \
             if true $g else {{ echo hi }}; \
             let x = !$f; return $x }}"
        ));
    }
    for (a, b) in [("$g", "$f"), ("$f", "$g")] {
        programs.push(format!(
            "let broken = {{ |f g| \
             if true {{ return $f }} else {{ spawn {{ return $[1] }} }}; \
             if true {{ return $g }} else {{ spawn {{ return () }} }}; \
             if true {{ return {a} }} else {{ return {b} }}; \
             if true {{ return $g }} else {{ spawn {{ echo hi }} }}; \
             let x = await $f; return $x }}"
        ));
    }
    for src in &programs {
        let err = refused(src, "T0011");
        assert!(
            matches!(err.kind, TypeErrorKind::CompTyMismatch { .. }),
            "{src}: {err:?}"
        );
        let message = err.message();
        let unit = ["nothing (`()`)", "Returns[ν] Unit"].map(|unit| message.contains(unit));
        assert!(message.contains("Int") && unit.contains(&true), "{message}");
    }

    // The data imposed on `f`'s result is refused at the join, not at the `let`.
    let src = "let broken = { |f g| \
               to-json !{f () > out}; \
               if true { g () } else { return [fn: { return () }] }; \
               if true { f () } else { g () }; \
               if true { f () } else { echo hi }; \
               let x = g (); return $x }";
    let err = refused(src, "T0074");
    let TypeErrorKind::KindMismatch {
        witness: Some(witness),
        ..
    } = &err.kind
    else {
        panic!("expected a block where data is needed: {err:?}");
    };
    assert_eq!(err.kind.render_label(), "a block");
    let join = src.find("else { g () }").unwrap() + "else { ".len();
    assert_eq!(
        (err.pos.unwrap().start as usize, blamed(src, &err)),
        (join, "g ()")
    );
    assert_eq!(&src[witness.range()], "to-json !{f () > out}");
}

/// Each report of `src` whole: its labels name the line and text they underline.
fn reports(src: &str) -> Vec<String> {
    let whole = |err: TypeError| {
        let report = err.report();
        let label = |part: &str, label: ral_core::diagnostic::Label| {
            let at = label.span.expect("a located label").range();
            let line = src[..at.start].matches('\n').count() + 1;
            format!("{part} {line} `{}`: {}", &src[at], label.text)
        };
        [
            Some(format!("{} {}", report.code, report.message)),
            report.at.map(|at| label("at", at)),
            report.also.map(|also| label("also", also)),
            report.hint.map(|hint| format!("help: {hint}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
    };
    raw_errors(src).into_iter().map(whole).collect()
}

/// The report of adding one to the record `name`, with any labels and help.
fn not_a_number(name: &str, line: usize, also: &str) -> String {
    format!("T0074 `{name}` is a record, but `+` adds numbers\nat {line} `${name}`: a record{also}")
}

/// What a function did with a shared record is no part of its type, so a later
/// mistake is told of itself alone.
#[test]
fn a_use_leaves_no_mark_on_a_shared_record() {
    let uses = "let f = { |x| let y = $[$x[a] + 1]; return $x }\nf $r\n$[$r + 1]";
    for (src, line) in [
        (format!("let r = $[[a: 1]]\n{uses}"), 4),
        (
            format!("let d = echo '1' | from-json\nlet r = $[[a: 1, b: $d]]\n{uses}"),
            5,
        ),
        (
            format!("let g = {{ |p|\nlet r = $[[a: 1, b: $p]]\n{uses} }}"),
            5,
        ),
        (
            "let d = echo '1' | from-json\nlet r = $[[a: 1]]\n\
             let f = { if true { return $d } else { return $r } }\n$[$r + 1]"
                .to_owned(),
            4,
        ),
    ] {
        assert_eq!(reports(&src), [not_a_number("r", line, "")], "{src}");
    }
}

#[test]
fn endless_shared_records_of_two_periods_each_keep_their_own_place() {
    let src = "let a = { |u| let x = a $u; return [next: $x] }\n\
               let b = { |u| let x = b $u; return [next: [next: $x]] }\n\
               let x = a ()\nlet y = b ()\n\
               if true { return $x } else { return $y }\n\
               if true { return $y } else { return $x }\n\
               $[$x + 1]\n$[$y + 1]";
    assert_eq!(
        reports(src),
        [
            not_a_number("x", 7, "\nalso 1 `[next: $x]`: this makes `x` a record"),
            not_a_number(
                "y",
                8,
                "\nalso 2 `[next: [next: $x]]`: this makes `y` a record"
            ),
        ]
    );
}

/// What one equation assumed of two shared records, the next does not.
#[test]
fn a_wrong_use_of_shared_records_is_refused_each_time() {
    let met = "if true { return $r } else { return $s }";
    let src = format!("let r = $[[a: 1]]\nlet s = $[[a: 'x']]\n{met}\n{met}");
    let report = |line| {
        format!(
            "T0011 an `if` returns one type, but its branches return [a: Int] and [a: String]\n\
             at {line} `$s`: [a: String]\nalso {line} `$r`: [a: Int]"
        )
    };
    assert_eq!(reports(&src), [report(3), report(4)]);
}

#[test]
fn a_weak_field_of_a_shared_record_still_names_its_decoder() {
    let src = "let d = echo '1' | from-json\nlet r = $[[a: 1, b: $d]]\n\
               let x = $[$r[b] + 1]\nupper $r[b]";
    assert_eq!(
        reports(src),
        [
            "T0010 `upper` takes text (String) for `s`, but this is an Int\n\
             at 4 `$r[b]`: an Int\n\
             also 1 `from-json`: `from-json` left this shape undecided here\n\
             help: a bare word is text: write a number as `$[5]`, read one from text with \
             `int` or `float`, and make text of one with `str`\n\
             this type is shared by every use in its unit, and another use fixed it: what \
             `from-json` reads has one type for the whole unit, and every value it yields is \
             checked against that type as it arrives. Write one function per shape, or decode \
             once and bind the result"
        ]
    );
}

/// A decoder is named where what it left undecided clashes, and nowhere else.
#[test]
fn a_shared_type_neither_hides_a_decoder_nor_takes_its_blame() {
    let named = |src: &str| {
        let [report] = &reports(src)[..] else {
            panic!("one error: {src}")
        };
        report.contains("`from-json` left this shape undecided here")
    };
    assert!(named(
        "let d = echo '[1]' | from-json\nlet n = $[[1]]\nlet _ = [$d, $n]\nlet _ = [$d, [true]]"
    ));
    assert!(!named(
        "let n = $[1]\nlet r = [a: $n]\nlet pick = { |x| $x[a] }\npick $r\n\
         let d = echo '1' | from-json\nlet _ = [$d, $n]\nupper $r[a]"
    ));
}

#[test]
fn a_record_taken_out_of_a_shared_one_is_marked_by_no_use() {
    let src = "let box = [v: [a: true]]\nlet r = $box[v]\nlet f = { |x| $x[a] }\nf $r\n$[$r + 1]";
    let also = "\nalso 2 `[v]`: this makes `r` a record";
    assert_eq!(reports(src), [not_a_number("r", 5, also)]);
}
