use super::*;
use crate::ir::{Fields, Prim};
use crate::syntax::parser::parse;
use std::convert::Infallible;
use std::fmt::Write as _;

// ── Computations, written in Levy's notation ────────────────────────

fn list<T>(items: impl IntoIterator<Item = T>, shown: impl Fn(T) -> String) -> String {
    items.into_iter().map(shown).collect::<Vec<_>>().join(", ")
}

fn shown_fields(fields: &Fields) -> String {
    list(fields.iter(), |(k, v)| format!("{k}: {}", val(&v.item)))
}

fn val(v: &Val) -> String {
    match v {
        Val::Unit => "()".into(),
        Val::String(s) => format!("{s:?}"),
        Val::Int(n) => n.to_string(),
        Val::Float(f) => f.to_string(),
        Val::Bool(b) => b.to_string(),
        Val::Variable(name) => format!("${name}"),
        Val::Thunk(node) => format!("{{{}}}", comp(node.shape())),
        Val::List(items) => format!("[{}]", list(items, |v| val(&v.item))),
        Val::Record(node) => format!("[{}]", shown_fields(node.shape())),
        Val::Map(node) => format!("[: {}]", shown_fields(node.shape())),
        Val::Variant { label, payload } => format!("`{label} {}", val(payload)),
    }
}

fn slot(elem: &ValListElem) -> String {
    match elem {
        ValListElem::Single(v) => val(&v.item),
        ValListElem::Spread(v) => format!("...{}", val(&v.item)),
    }
}

/// `M to p. N`, `M; N` and `λx. M`; a command is its words, a forced value
/// `!V`, and an operator its name and operands in brackets.
fn comp(c: &Comp) -> String {
    match &c.item {
        CompKind::Return(v) => format!("return {}", val(v)),
        CompKind::Force(v) => format!("!{}", val(v)),
        CompKind::Lam { param, body } => format!("λ{param}. {}", comp(body)),
        CompKind::App { head, args } => {
            format!("({})({})", comp(head), list(args, |a| val(&a.item)))
        }
        CompKind::Bind {
            comp: first,
            pattern,
            rest,
        } => format!("{} to {pattern}. {}", comp(first), comp(rest)),
        CompKind::Seq { first, rest } => format!("{}; {}", comp(first), comp(rest)),
        CompKind::Rec { group, index } => {
            format!(
                "rec[{}].{index}",
                list(group.shape(), |(name, _)| name.to_string())
            )
        }
        CompKind::If { cond, then, else_ } => {
            format!("if {} ({}) ({})", val(&cond.item), comp(then), comp(else_))
        }
        CompKind::Case {
            scrutinee,
            arms,
            rest,
        } => format!(
            "case {} [{}{}]",
            val(&scrutinee.item),
            list(arms, |arm| format!(
                "`{}: {}",
                arm.tag.item,
                comp(&arm.body)
            )),
            rest.as_ref()
                .map_or_else(String::new, |rest| format!(", _: {}", comp(rest)))
        ),
        CompKind::Try {
            codes,
            body,
            handler,
        } => {
            let form = (codes.as_ref()).map_or_else(
                || "try".to_owned(),
                |codes| format!("exits {}", val(&codes.item)),
            );
            format!("{form} {} {}", val(&body.item), val(&handler.item))
        }
        CompKind::Within { opts, body } => {
            format!(
                "within [{}] {}",
                shown_fields(opts.shape()),
                val(&body.item)
            )
        }
        CompKind::Grant { caps, body } => {
            format!("grant [{}] {}", shown_fields(caps.shape()), val(&body.item))
        }
        CompKind::Prim(Prim::Render(v)) => format!("render({})", val(v)),
        CompKind::Prim(Prim::Concat(parts)) => format!("concat({})", list(parts, val)),
        CompKind::Prim(Prim::List(elems)) => format!("list({})", list(elems, slot)),
        CompKind::Abbrev(path) => format!("home({})", path.to_literal()),
        CompKind::Exec(exec) => {
            let mut words = match &exec.head {
                CommandWord::Name(name) => name.to_string(),
                CommandWord::Program { text, .. } => format!("^{}", val(&text.item)),
            };
            for arg in &exec.argv {
                write!(words, " {}", slot(arg)).unwrap();
            }
            let mut redirects = 0;
            let Ok(_) = exec.redirects.try_map(|_| {
                redirects += 1;
                Ok::<_, Infallible>(())
            });
            if redirects > 0 {
                write!(words, " with {redirects} redirects").unwrap();
            }
            words
        }
        other => panic!("no notation for {other:?}"),
    }
}

fn no_modules(_: Span, _: UsePath<'_>, _: Option<&Path>) -> Result<Arc<Module>, &'static str> {
    Err("this elaborator test has no module loader")
}

fn elaborated(src: &str, script: Option<&Path>) -> Result<Unchecked, Refusal<&'static str>> {
    elaborate(&parse(src).expect("parse"), [], script, &mut no_modules)
}

/// Each phrase of `src`: a computation, or `let p = ` before one.
fn phrases(src: &str) -> Vec<String> {
    let top = elaborated(src, None).unwrap_or_else(|e| panic!("{src:?}: {e:?}"));
    top.iter()
        .map(|phrase| match &phrase.item {
            Phrase::Run(c) => comp(c),
            Phrase::Define {
                pattern, comp: c, ..
            } => format!("let {pattern} = {}", comp(c)),
        })
        .collect()
}

/// The one statement of `src`, with its spans.
fn statement(src: &str) -> Arc<Comp> {
    let top = elaborated(src, None).unwrap_or_else(|e| panic!("{src:?}: {e:?}"));
    match &top[..] {
        [
            Spanned {
                item: Phrase::Run(comp),
                ..
            },
        ] => comp.clone(),
        other => panic!("expected one statement: {other:?}"),
    }
}

fn text(src: &str, span: Option<Span>) -> &str {
    &src[span.expect("a span").range()]
}

/// The elaborator's errors for `src`: the text each blames, and the error.
fn errors<'s>(src: &'s str, script: Option<&Path>) -> Vec<(&'s str, ElaborateErrorKind)> {
    match elaborated(src, script) {
        Err(Refusal::Static(errors)) => errors
            .into_iter()
            .map(|error| (text(src, error.span), error.item))
            .collect(),
        other => panic!("{src:?} must be refused, got {other:?}"),
    }
}

/// The one error of `src`.
fn refused<'s>(src: &'s str, script: Option<&Path>) -> (&'s str, ElaborateErrorKind) {
    let errors = errors(src, script);
    let [error] = &errors[..] else {
        panic!("{src:?}: one error expected: {errors:?}");
    };
    error.clone()
}

#[test]
fn a_stages_program_name_that_forces_nothing_is_read_before_the_pipeline() {
    for (src, before) in [
        ("a | ^git", 0),
        ("a | ~/x", 1),
        ("a | ^$x[0]", 1),
        ("a | ^\"$d/x\"", 2),
        ("a | ^\"!{d}/x\"", 0),
        ("a | ^git \"$d\"", 0),
    ] {
        let top = elaborated(src, None).expect(src);
        let Phrase::Run(mut comp) = top[0].item.clone() else {
            panic!("{src:?}: a statement")
        };
        let mut binds = 0;
        while let CompKind::Bind { rest, .. } = &comp.item {
            comp = Arc::clone(rest);
            binds += 1;
        }
        assert!(matches!(comp.item, CompKind::Pipeline { .. }), "{src:?}");
        assert_eq!(binds, before, "{src:?}");
    }
}

#[test]
fn a_statement_elaborates_to_its_computation() {
    for (src, want) in [
        // Heads: a command by name, path or home; a value is forced.
        ("^git status", "^\"git\" \"status\""),
        ("./script", "^\"./script\""),
        (
            "~/.local/bin/claude update",
            "home(~/.local/bin/claude) to !var1. ^$!var1 \"update\"",
        ),
        ("$map $upper ['a']", "(!$map)($upper, [\"a\"])"),
        // The prelude's names are bound only where the caller binds them.
        ("retry $[3] { echo a }", "retry 3 {echo \"a\"}"),
        // A trailing redirect sits on the command, where a stage finds it.
        ("^cat < in", "^\"cat\" with 1 redirects"),
        ("cmd < in > out 2> err", "cmd with 3 redirects"),
        // Parts are hoisted in order, before any is rendered.
        (
            "\"!{a}!{b}\"",
            "!{a} to !var1. !{b} to !var2. render($!var1) to !var3. render($!var2) to !var4. \
             concat($!var3, $!var4)",
        ),
        ("\"$x\"", "render($x) to !var1. concat($!var1)"),
        ("echo ~/x", "home(~/x) to !var1. echo $!var1"),
        // A literal with a spread is a computation; without one, a value.
        ("return $[[1, $x]]", "return [1, $x]"),
        (
            "return $[[1, ...$xs]]",
            "list(1, ...$xs) to !var1. return $!var1",
        ),
        // A chain's hoist is guarded by the chain.
        (
            "return a ? echo !{b}",
            "try {return \"a\"} {λ!var2. !{b} to !var1. echo $!var1}",
        ),
        // An arm is a computation, and a lone one returns unit.
        (
            "if true { echo hi }",
            "if true (echo \"hi\"; return ()) (return ())",
        ),
        (
            "if true $h else { return $[2] }",
            "if true (!$h) (return 2)",
        ),
        (
            "case `a () [`a: { |p| return $p }]",
            "case `a () [`a: λp. return $p]",
        ),
        // Options are fields, their computed values hoisted as written.
        (
            "within [z: !$a, b: !$c] { () }",
            "!$a to !var1. !$c to !var2. within [b: $!var2, z: $!var1] {return ()}",
        ),
        ("grant [] { () }", "grant [] {return ()}"),
        (
            "within [handlers: [:]] { () }",
            "within [handlers: [: ]] {return ()}",
        ),
        // Parameters curry, and a returned block stays one; a pattern is bound
        // in the body once all are in.
        ("{ |x y| $y }", "return {λx. λy. return $y}"),
        (
            "{ |x| return { |y| return $y } }",
            "return {λx. return {λy. return $y}}",
        ),
        ("{ |x x| $x }", "return {λx. λx. return $x}"),
        (
            "{ |[a, ...b] x| $x }",
            "return {λ!var1. λx. return $!var1 to [a, ...b]. return $x}",
        ),
        (
            "{ |[x] x| $x }",
            "return {λ!var1. λ!var2. return $!var1 to [x]. return $!var2 to x. return $x}",
        ),
    ] {
        assert_eq!(phrases(src), [want], "{src:?}");
    }
}

/// A sub-expression hoisted out of a command argument is emitted under that
/// argument's span, so a runtime error in it underlines the argument.
#[test]
fn a_hoisted_argument_keeps_its_own_span() {
    let src = "echo $xs[9]";
    let CompKind::Bind { comp, .. } = &statement(src).item else {
        panic!("expected the index's hoist");
    };
    assert_eq!(text(src, comp.span), "$xs[9]");
}

// ── Definitions ─────────────────────────────────────────────────────

/// Consecutive block definitions see each other; each is defined after what
/// it names, in source order otherwise, and a cycle shares one group.
#[test]
fn definitions_are_ordered_by_what_they_name() {
    for (src, want) in [
        (
            "let f = { |x| g $x }\nlet g = { |y| f $y }\nlet h = { |z| h $z }",
            &[
                "let f = return {rec[f, g].0}",
                "let g = return {rec[f, g].1}",
                "let h = return {rec[h].0}",
            ][..],
        ),
        (
            "let f = { |x| h $x }\nlet g = { |x| f $x }\nlet h = { |x| g $x }",
            &[
                "let f = return {rec[f, g, h].0}",
                "let g = return {rec[f, g, h].1}",
                "let h = return {rec[f, g, h].2}",
            ],
        ),
        (
            "let g = { f }\nlet f = { |x| f $x }",
            &["let f = return {rec[f].0}", "let g = return {!$f}"],
        ),
        (
            "let a = { b; c; d }\nlet b = { $[1] }\nlet c = { $[2] }\nlet d = { $[3] }\na",
            &[
                "let b = return {return 1}",
                "let c = return {return 2}",
                "let d = return {return 3}",
                "let a = return {!$b; !$c; !$d}",
                "!$a",
            ],
        ),
        // A use before the stretch that defines a name is a command.
        ("f\nlet f = { $[1] }", &["f", "let f = return {return 1}"]),
        ("date\nlet date = $[5]", &["date", "let date = return 5"]),
        (
            "g 3\nlet g = { |n| g $n }",
            &["g \"3\"", "let g = return {rec[g].0}"],
        ),
        // A value binding joins no group, and nothing moves across it.
        (
            "let f = { $[0] }\nlet x = f\nlet f = { $[1] }\nlet h = { f }",
            &[
                "let f = return {return 0}",
                "let x = !$f",
                "let f = return {return 1}",
                "let h = return {!$f}",
            ],
        ),
        // A stretch shadows a value bound above it.
        (
            "let x = $[1]\nlet f = { x }\nlet x = { $[2] }",
            &[
                "let x = return 1",
                "let x = return {return 2}",
                "let f = return {!$x}",
            ],
        ),
        // A name bound again begins the next stretch.
        (
            "let f = { $[1] }\nlet g = { f }\nlet f = { $[2] }\nlet h = { f }",
            &[
                "let f = return {return 1}",
                "let g = return {!$f}",
                "let f = return {return 2}",
                "let h = return {!$f}",
            ],
        ),
        // A parameter hides a member; a use before an inner rebinding does not.
        (
            "let a = { |b| b }\nlet b = { a $[1] }",
            &["let a = return {λb. !$b}", "let b = return {(!$a)(1)}"],
        ),
        (
            "let a = { let r = !{ b }; let b = $[1]; $r }\nlet b = { $[2] }",
            &[
                "let b = return {return 2}",
                "let a = return {!{!$b} to r. return 1 to b. return $r}",
            ],
        ),
        // An inner definition is no reference to the stretch.
        (
            "let id = { |x| let g = { $[1] }; $x }\nlet g = { id $[1] }",
            &[
                "let id = return {λx. return {return 1} to g. return $x}",
                "let g = return {(!$id)(1)}",
            ],
        ),
    ] {
        assert_eq!(phrases(src), want, "{src:?}");
    }
    let nested = "{ let x = $[1] }";
    assert_eq!(
        phrases(nested),
        ["return {return 1 to x. return ()}"],
        "{nested}"
    );
}

/// A block that names a block defined past its stretch is refused at the
/// reference, though the session binds the name; one bound above in the same
/// body is that binding.
#[test]
fn a_block_naming_a_block_past_its_stretch_is_refused() {
    for (src, at) in [
        (
            "let main = { helper }\necho x\nlet helper = { $[1] }",
            "helper",
        ),
        (
            "let main = { return $helper }\necho x\nlet helper = { $[1] }",
            "$helper",
        ),
        ("{ let a = { f }\necho x\nlet f = { $[2] } }", "f"),
    ] {
        assert_eq!(refused(src, None).0, at, "{src:?}");
    }
    let src = "let main = { helper }\necho x\nlet helper = { $[1] }";
    let session = [Name::from("helper")];
    assert!(elaborate(&parse(src).unwrap(), session, None, &mut no_modules).is_err());
    for src in [
        "let limit = $[10]\nlet check = { return $limit }\necho x\nlet limit = { $[20] }",
        "let f = { |g| let main = { g }; echo x; let g = { $[1] }; main }",
        "echo $b\nlet b = { $[1] }",
    ] {
        phrases(src);
    }
}

/// A stretch shadows the session's `f` across the whole stretch.
#[test]
fn a_stretch_shadows_a_session_binding() {
    let ast = parse("let g = { f }\nlet f = { $[1] }").unwrap();
    let top = elaborate(&ast, [Name::from("f")], None, &mut no_modules).unwrap();
    let Phrase::Define { pattern, .. } = &top[0].item else {
        panic!("expected a definition");
    };
    assert_eq!(pattern.to_string(), "f");
}

// ── Refusals ────────────────────────────────────────────────────────

#[test]
fn script_names_the_compiled_file_and_binds_nothing() {
    let script = Some("main.ral".as_ref());
    let top = elaborated("return $SCRIPT", script).unwrap();
    assert!(matches!(&top[0].item, Phrase::Run(c) if comp(c) == "return \"main.ral\""));
    assert_eq!(refused("return $SCRIPT", None).0, "$SCRIPT");
    for src in [
        "let SCRIPT = { return $[1] }",
        "let f = { SCRIPT }\nlet SCRIPT = { f }",
        "let [a, ...SCRIPT] = $[[1, 2]]",
    ] {
        assert!(refused(src, script).0.contains("SCRIPT"), "{src:?}");
    }
    // Its use says nothing more, though no script has a name here.
    let (_, error) = refused("let SCRIPT = $[1]; return $SCRIPT", None);
    assert_eq!(error, ElaborateErrorKind::ScriptBound);
    // A binding of the caller's does not stand in for it.
    let ast = parse("return $SCRIPT").unwrap();
    assert!(elaborate(&ast, ["SCRIPT".into()], None, &mut no_modules).is_err());
}

/// Anything but a literal block or a name would be hoisted, and so run
/// before the form chose.
#[test]
fn an_arm_that_would_hoist_is_refused() {
    for (src, forced) in [
        ("if true \"a$[1 + 1]\" else { () }", false),
        ("if true [!{mk}] else { () }", false),
        ("case `a () [`a: !{mk}]", true),
    ] {
        assert_eq!(
            refused(src, None).1,
            ElaborateErrorKind::ArmWouldRun { forced },
            "{src:?}"
        );
    }
}

/// Each repeat is blamed at its key, in source order whatever the keys.
#[test]
fn a_repeated_key_is_refused_at_each_repeat() {
    for (src, code, repeats) in [
        ("return $[[x: 1, x: 'two', x: 3]]", "E0007", &["x", "x"][..]),
        ("return $[[b: 1, a: 1, b: 2, a: 3]]", "E0007", &["b", "a"]),
        ("return $[[...$m, x: 1, x: 2]]", "E0007", &["x"]),
        ("return $[[:, x: 1, x: 2]]", "E0008", &["x"]),
        ("return $[[:, a: 1, $k: 2, a: 3]]", "E0008", &["a"]),
    ] {
        let found: Vec<_> = errors(src, None)
            .into_iter()
            .map(|(at, error)| (at, error.code()))
            .collect();
        let want: Vec<_> = repeats.iter().map(|&at| (at, code)).collect();
        assert_eq!(found, want, "{src}");
    }
}

#[test]
fn a_spread_into_a_value_is_refused_at_its_text() {
    assert_eq!(
        refused("let f = { |x| return $x }; f ...$xs", None),
        ("...$xs", ElaborateErrorKind::SpreadIntoApplication)
    );
}

/// Each refusal beside its accepted neighbour: a redirect or a `|` needs a
/// computation to act on.
#[test]
fn a_redirect_or_a_pipe_on_a_value_is_refused() {
    use Idle::{Block, Data, Empty, Forced, Piped, Text, Variable};
    for (src, at, meant, accepted) in [
        ("{ echo a } > k", "{ echo a } > k", Block, "!{ echo a } > k"),
        (
            "{ |x| echo $x } 2>&1",
            "{ |x| echo $x } 2>&1",
            Block,
            "{ |x| echo $x } a 2>&1",
        ),
        ("echo hi | { cat }", "{ cat }", Block, "echo hi | !{ cat }"),
        (
            "echo hi | { cat } > k",
            "{ cat } > k",
            Block,
            "echo hi | !{ cat } > k",
        ),
        ("$h > k", "$h > k", Variable, "h > k"),
        ("echo hi | $h", "$h", Variable, "echo hi | h"),
        ("echo hi | $r[f]", "$r[f]", Variable, "echo hi | !$r[f]"),
        (
            "[a: !{from-line}] < in",
            "[a: !{from-line}] < in",
            Forced,
            "echo hi | [a: !{from-line}]",
        ),
        (
            "return !{echo x} > out",
            "return !{echo x} > out",
            Data,
            "echo x | return !{from-line}",
        ),
        (
            "[v: !{noisy}] 2> err",
            "[v: !{noisy}] 2> err",
            Forced,
            "return [v: !{noisy 2> err}]",
        ),
        (
            "return () >> f",
            "return () >> f",
            Empty,
            "to-string '' >> f",
        ),
        ("'' >~ f", "'' >~ f", Empty, "echo '' >~ f"),
        ("5 << 'x'", "5 << 'x'", Data, "echo 5 << 'x'"),
        ("~ > f", "~ > f", Data, "echo ~ > f"),
        ("'3' | cat", "'3'", Text, "echo '3' | cat"),
        ("'./x' > out", "'./x' > out", Text, "^'./x' > out"),
        (
            "yes | return ()",
            "return ()",
            Piped,
            "yes | !{ return () }",
        ),
        (
            "echo hi | \"<$x>\"",
            "\"<$x>\"",
            Piped,
            "echo hi | \"<!{from-line}>\"",
        ),
        (
            "echo 4 | $[$x + 1]",
            "$[$x + 1]",
            Piped,
            "echo 4 | $[!{from-json} + 1]",
        ),
    ] {
        assert_eq!(
            refused(src, None),
            (at, ElaborateErrorKind::IdleValue(meant)),
            "{src:?}"
        );
        elaborated(accepted, None).expect(accepted);
    }
}

#[test]
fn a_written_text_before_a_statement_is_refused() {
    for (src, at) in [
        ("'./x'; echo done", "'./x'"),
        ("#'./x'#\nlet a = 1", "#'./x'#"),
        ("let f = { |x| \"$x\"\n $x }", "\"$x\""),
    ] {
        assert_eq!(
            refused(src, None),
            (at, ElaborateErrorKind::IdleValue(Idle::Dropped)),
            "{src:?}"
        );
    }
    elaborated("3; [a]; return 'x'; { 'y' }; 'z'", None).expect("accepted");
}

// ── Modules ─────────────────────────────────────────────────────────

fn linked_module() -> Arc<Module> {
    Arc::new(Module {
        top: crate::ir::Toplevel {
            phrases: Vec::new(),
            admits: Vec::new(),
        }
        .into(),
        origin: crate::source::SourceOrigin::named("linked module"),
    })
}

/// A written path is loaded once, at its own span, beside the native script.
#[test]
fn use_links_written_paths_at_their_own_spans() {
    #[cfg(unix)]
    let script: &Path = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(b"/repo/\xff/main.ral").as_ref()
    };
    #[cfg(not(unix))]
    let script: &Path = "/repo/main.ral".as_ref();
    for (written, expected) in [
        ("lib.ral", "lib.ral"),
        ("007", "007"),
        ("1.50", "1.50"),
        ("'lib with spaces.ral'", "lib with spaces.ral"),
        ("\"lib.ral\"", "lib.ral"),
        ("~/lib.ral", "abbreviated ~/lib.ral"),
        ("'~/lib.ral'", "~/lib.ral"),
        (
            "xdg:config/ral/lib.ral",
            "abbreviated xdg:config/ral/lib.ral",
        ),
    ] {
        let src = format!("let f = {{ use {written} }}");
        let module = linked_module();
        let mut calls = Vec::new();
        let top = elaborate(
            &parse(&src).unwrap(),
            [],
            Some(script),
            &mut |at, path, anchor| {
                assert_eq!(anchor, Some(script));
                calls.push((
                    at,
                    match path {
                        UsePath::Text(text) => text.to_owned(),
                        UsePath::Abbrev(abbrev) => format!("abbreviated {}", abbrev.to_literal()),
                    },
                ));
                Ok::<_, Infallible>(module.clone())
            },
        )
        .expect("elaborate");
        let [(at, path)] = &calls[..] else {
            panic!("expected exactly one load: {calls:?}");
        };
        assert_eq!((&src[at.range()], path.as_str()), (written, expected));
        let Phrase::Define { comp, .. } = &top[0].item else {
            panic!("expected a definition: {top:?}");
        };
        let CompKind::Return(Val::Thunk(body)) = &comp.item else {
            panic!("expected a block: {comp:?}");
        };
        assert!(matches!(&body.shape().item, CompKind::Use(m) if Arc::ptr_eq(m, &module)));
    }
}

/// A computed path is refused before anything loads; the loader's refusal,
/// kept as it is, stops later loads and gives way to the elaborator's errors.
#[test]
fn no_load_follows_a_refusal() {
    for written in ["$path", "\"lib/$name.ral\"", "!{return 'lib.ral'}", "[]"] {
        let src = format!("use {written}; use 'later.ral'");
        let error = elaborate::<Infallible>(&parse(&src).unwrap(), [], None, &mut |_, _, _| {
            panic!("nothing loads after a refusal")
        });
        let Err(Refusal::Static(errors)) = error else {
            panic!("expected an operand refusal");
        };
        let [error] = &errors[..] else {
            panic!("one error expected: {errors:?}");
        };
        assert_eq!(error.item, ElaborateErrorKind::UseNotWritten);
        assert_eq!(text(&src, error.span), written);
    }
    let load = |src: &str| {
        let mut calls = 0;
        let ast = parse(src).unwrap();
        let refusal = elaborate(&ast, [], None, &mut |_, _, _| {
            calls += 1;
            Err(42)
        })
        .expect_err(src);
        (calls, refusal)
    };
    let (calls, refusal) = load("use 'first.ral'; use 'second.ral'");
    assert_eq!(calls, 1);
    assert!(matches!(refusal, Refusal::Use { at, refusal: 42 } if at.range() == (4..15)));
    let (calls, refusal) = load("use 'first.ral'; use 'second.ral'; let SCRIPT = $[1]");
    assert_eq!(calls, 1);
    assert!(matches!(refusal, Refusal::Static(errors)
        if errors.iter().map(|e| e.item.code()).eq(["E0003"])));
    assert_eq!(
        errors("let SCRIPT = $[1]; use $p", None)
            .iter()
            .map(|(_, error)| error.code())
            .collect::<Vec<_>>(),
        ["E0003", "E0001"]
    );
}
