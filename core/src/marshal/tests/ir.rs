use super::{
    bind_block, image, in_ir, parent_over, parent_over_ir, refusal, refused, synthetic, target,
};
use crate::fact::{DecodeCause, DecodeFailure, Projection};
use crate::ir::{
    CommandName, CommandWord, Comp, CompKind, Exec, Mentions as _, Module, Phrase, Toplevel, Val,
    test_comps,
};
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{Binding, Env, Value, View};
use crate::source::{FileId, SourceFile, SourceOrigin, Span, Spanned};
use crate::syntax::{NESTING_DEPTH_LIMIT, Pattern, Redirects};
use crate::ty::{
    CompIx, CompShape, Fields, GradeShape, Node, RawGraph, Scheme, Site, SiteCell, Tail, UnitId,
    ValIx, ValShape,
};
use serde_json::{Value as Json, json};
use std::sync::Arc;

const SPAN: Span = Span {
    file: FileId(73),
    start: 11,
    end: 29,
};

fn comp(item: CompKind) -> Arc<Comp> {
    Arc::new(Spanned::new(SPAN, item))
}

fn over(comp: &Comp) -> Json {
    parent_over(&json!({"Thunk": {"comp": comp, "env": null}}))
}

fn round_trip(body: Arc<Comp>) -> Arc<Comp> {
    let mut names = Vec::new();
    body.mentions(&mut names);
    names.sort_unstable();
    names.dedup();
    let unit = |name: &crate::syntax::Name| {
        let value = Value::UNIT;
        (
            name.clone(),
            Binding {
                value,
                scheme: None,
            },
        )
    };
    let env = Env::from_bindings(names.into_iter().map(unit).collect()).unwrap();
    let mut shell = crate::test_helper::core_shell();
    bind_block(&mut shell, "ir", Value::thunk(body, &env));
    let image = image(&shell.marshal(&SpawnGrant::Inherit));
    let View::Thunk { comp, .. } = image.env.get("ir").unwrap().view() else {
        panic!("a block")
    };
    Arc::clone(comp)
}

/// The path of each `sought` node under `node`; the wire capitalises its tags.
fn places(node: &Json, sought: &dyn Fn(&Json) -> bool) -> Vec<Vec<Projection>> {
    if sought(node) {
        return vec![Vec::new()];
    }
    let children: Vec<(Projection, &Json)> = match node {
        Json::Array(items) => (items.iter().enumerate())
            .map(|(index, item)| (Projection::Index(index.into()), item))
            .collect(),
        Json::Object(fields) => (fields.iter())
            .map(|(name, item)| {
                let step = if name.starts_with(char::is_uppercase) {
                    Projection::Payload
                } else {
                    Projection::Field
                };
                (step(name.clone()), item)
            })
            .collect(),
        _ => Vec::new(),
    };
    let beneath = |(step, item)| {
        places(item, sought)
            .into_iter()
            .map(move |path| [vec![Projection::clone(&step)], path].concat())
    };
    children.into_iter().flat_map(beneath).collect()
}

#[test]
fn every_ir_form_crosses_whole() {
    for body in test_comps() {
        assert_eq!(round_trip(body.clone()), body);
    }
}

#[test]
fn a_malformed_value_is_refused_wherever_it_lies_in_the_ir() {
    let unit = synthetic(&json!("Unit"));
    let unordered = json!({"Record": [["b", unit], ["a", unit]]});
    let mut refusals = 0;
    for body in test_comps() {
        let parent = over(&body);
        for path in places(&parent, &|node| node.get("Variable").is_some()) {
            let mut parent = parent.clone();
            *target(&mut parent, &path) = unordered.clone();
            let mut expected = refusal("`Record.1.0", DecodeCause::UnorderedField("a".into()));
            expected.path.splice(0..0, path);
            assert_eq!(refused(&parent), expected);
            refusals += 1;
        }
    }
    assert!(refusals > test_comps().len());
}

#[test]
fn ir_that_contradicts_itself_is_refused() {
    let unit = synthetic(&json!("Unit"));
    let ret = synthetic(&json!({"Return": "Unit"}));
    let define = json!({"Define": {"pattern": {"Name": "x"}, "comp": ret, "schemes": []}});
    let module = json!({
        "top": {"phrases": [synthetic(&define)], "admits": []},
        "origin": SourceOrigin::named("<linked>"),
    });
    for (item, path, cause) in [
        (
            json!({"Rec": {"group": [["f", ret]], "index": 1}}),
            "`Rec.index",
            DecodeCause::RecIndex {
                index: 1usize.into(),
                members: 1usize.into(),
            },
        ),
        (
            json!({"Prim": {"Update": {"base": unit, "fields": [["a", unit], ["b", unit], ["a", unit]]}}}),
            "`Prim.`Update.fields.2.0",
            DecodeCause::DuplicateField("a".into()),
        ),
        (
            json!({"Within": {"opts": [["dir", unit], ["dri", unit]], "body": unit}}),
            "`Within.opts",
            DecodeCause::UnknownField {
                field: "dri".into(),
                offered: ["dir", "env", "handler", "handlers"].map(Into::into).into(),
            },
        ),
        (
            json!({"Use": module}),
            "`Use.top.phrases.0.item.`Define.schemes",
            DecodeCause::SchemeNames {
                bound: vec!["x".into()],
                schemed: vec![],
            },
        ),
    ] {
        assert_eq!(
            refused(&parent_over_ir(&item)),
            refusal(&in_ir(path), cause)
        );
    }
}

fn node<S>(shape: S) -> Node<S> {
    Node {
        shape,
        param: None,
        witness: Some(SPAN),
    }
}

/// A module that links another, whose definition's scheme, call's site and
/// admitted site are all `scheme`.
fn linked(scheme: &Arc<Scheme>) -> Arc<Comp> {
    let site = SiteCell::from(Site {
        graph: (**scheme).clone(),
        unit: UnitId::fresh(),
    });
    let phrase = |phrase| Spanned::new(SPAN, phrase);
    let define = Phrase::Define {
        pattern: Arc::new(Pattern::Name("x".into())),
        comp: comp(CompKind::Return(Val::Unit)),
        schemes: vec![("x".into(), Arc::clone(scheme))],
    };
    let call = CompKind::Exec(Exec {
        head: CommandWord::External(CommandName::Path("/bin/echo".into())),
        argv: Box::default(),
        redirects: Redirects::default(),
        site: Some(site.clone()),
    });
    let module = |phrases, admits, origin| {
        let top = Toplevel { phrases, admits };
        comp(CompKind::Use(Arc::new(Module { top, origin })))
    };
    let inner = module(
        vec![phrase(define), phrase(Phrase::Run(comp(call)))],
        vec![("stored".into(), site)],
        SourceOrigin::File(SourceFile::new("/linked/inner.ral").unwrap()),
    );
    module(
        vec![phrase(Phrase::Run(inner))],
        Vec::new(),
        SourceOrigin::named("<outer>"),
    )
}

/// `[a: μα. [{Returns α}], b: μα. [{Returns α}]]`, both fields one node.
fn cyclic() -> RawGraph {
    let record = ValShape::Record(Fields {
        labels: vec![("a".into(), ValIx(1)), ("b".into(), ValIx(1))],
        tail: Tail::Closed,
    });
    let returns = CompShape::Return(GradeShape::Value, ValIx(1));
    RawGraph {
        vals: vec![
            node(record),
            node(ValShape::List(ValIx(2))),
            node(ValShape::Thunk(CompIx(0))),
        ],
        comps: vec![node(returns)],
        root: ValIx(0),
    }
}

#[test]
fn linked_modules_cross_with_their_spans_schemes_sites_and_origins() {
    let before = linked(&Arc::new(Scheme::new(cyclic()).unwrap()));
    assert_eq!(round_trip(before.clone()), before);
}

#[test]
fn a_malformed_scheme_is_refused_wherever_a_parent_carries_one() {
    let dangling = RawGraph {
        vals: Vec::new(),
        comps: Vec::new(),
        root: ValIx(0),
    };
    let unguarded = RawGraph {
        vals: vec![node(ValShape::Thunk(CompIx(0)))],
        comps: vec![node(CompShape::Return(GradeShape::Value, ValIx(0)))],
        root: ValIx(0),
    };
    let parent = over(&linked(&Arc::new(Scheme::new(cyclic()).unwrap())));
    let inner = |path: &str| {
        in_ir(&format!(
            "`Use.top.phrases.0.item.`Run.item.`Use.top.{path}"
        ))
    };
    for path in [
        "rows.0.`Env.0.1.scheme".to_owned(),
        inner("phrases.0.item.`Define.schemes.0.1"),
        inner("phrases.1.item.`Run.item.`Exec.site.graph"),
        inner("admits.0.1.graph"),
    ] {
        let path = crate::test_helper::steps(&path);
        for graph in [&dangling, &unguarded] {
            let mut parent = parent.clone();
            *target(&mut parent, &path) = json!(graph);
            let DecodeFailure { path: at, cause } = Scheme::new(graph.clone()).unwrap_err();
            let path = [path.clone(), at].concat();
            assert_eq!(refused(&parent), DecodeFailure { path, cause });
        }
    }
}

/// Room for the test's own recursive comparison and drop.
#[test]
fn a_deep_computation_crosses() {
    stacker::grow(16 << 20, || {
        let leaf = comp(CompKind::Return(Val::Unit));
        let deep = (0..512).fold(leaf, |body, _| comp(CompKind::Capture(body)));
        assert_eq!(round_trip(deep.clone()), deep);
    });
}

#[test]
fn syntactic_value_nesting_is_bounded_at_the_parser_limit() {
    const LIMIT: usize = NESTING_DEPTH_LIMIT;
    let wraps: [fn(Val) -> Val; 4] = [
        |inner| Val::Variant {
            label: "a".into(),
            payload: Box::new(inner),
        },
        |inner| Val::list([Spanned::synthetic(inner)]),
        |inner| Val::record([("x".into(), Spanned::synthetic(inner))]),
        |inner| Val::map([("x".into(), Spanned::synthetic(inner))]),
    ];
    for wrap in wraps {
        let nest = |depth, foot| (0..depth).fold(foot, |inner, _| wrap(inner));
        // The body of a thunk starts again at depth zero.
        let nested = |depth| {
            let body = comp(CompKind::Return(nest(depth, Val::Unit)));
            comp(CompKind::Return(nest(LIMIT, Val::thunk(body))))
        };
        assert_eq!(round_trip(nested(LIMIT)), nested(LIMIT));

        let parent = over(&nested(LIMIT + 1));
        let [mut innermost] = <[_; 1]>::try_from(places(&parent, &|node| node == "Unit")).unwrap();
        while !matches!(innermost.last(), Some(Projection::Payload(_))) {
            innermost.pop();
        }
        let expected = DecodeFailure {
            path: innermost,
            cause: Box::new(DecodeCause::TooDeep(LIMIT.into())),
        };
        assert_eq!(refused(&parent), expected);
    }
}
