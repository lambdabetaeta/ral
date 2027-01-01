use super::super::Kind;
use super::*;
use crate::failure::GistFault;
use crate::record::{AgentId, Locus, Recorded, Seq, Transcript};
use std::collections::BTreeSet;

fn turn(id: u64) -> Turn {
    Turn {
        id,
        agent: AgentId::new(0),
        kind: Kind::Person,
        ran: (10 * id, 10 * id + 5),
        opening: String::new(),
        bytes: 10 + usize::try_from(id % 7).expect("small"),
        body: Body::Here {
            records: vec![Recorded::new(
                AgentId::new(0),
                Locus::placeholder(Seq::new(id, 0)),
                0,
                Transcript::Notice {
                    text: "material".into(),
                },
            )],
        },
    }
}

fn span((from, to): (u64, u64)) -> Span {
    Span::new(from, to).expect("first turn first")
}

fn stretches(list: &[((u64, u64), &str)]) -> Vec<RecordedGist> {
    let stretch = |&(ends, text): &((u64, u64), &str)| RecordedGist {
        span: span(ends),
        text: text.to_string(),
        by: Author::Agent,
    };
    list.iter().map(stretch).collect()
}

fn opened_to(last: u64) -> Tree {
    let mut tree = Tree::default();
    (1..=last).for_each(|id| tree.open(turn(id)));
    tree
}

/// Take a list written in turn `given`, which must be faultless.
fn take(tree: &Tree, given: u64, list: &[((u64, u64), &str)]) -> Tree {
    tree.clone()
        .gisted(&stretches(list), given, None, None)
        .unwrap_or_else(|faults| panic!("{faults:?}"))
}

/// A node as the context would name it.
fn name(node: Node<'_>) -> String {
    match node {
        Node::Turn(turn) => turn.id.to_string(),
        Node::Gist(span, gist) => {
            let words = gist.showing().unwrap_or_else(|| gist.words());
            format!("{span}:{}", words.text)
        }
    }
}

fn names<'a>(nodes: impl IntoIterator<Item = Node<'a>>) -> Vec<String> {
    nodes.into_iter().map(name).collect()
}

fn shown(tree: &Tree) -> Vec<String> {
    names(tree.shown())
}

fn outermost(tree: &Tree) -> Vec<String> {
    names(tree.outermost())
}

fn opens(tree: &Tree, of: (u64, u64)) -> Vec<String> {
    names(tree.opened(span(of)).expect("a gist"))
}

/// Everything in a tree.
fn drawn(tree: &Tree) -> Vec<String> {
    let turns = tree
        .turns()
        .map(|t| format!("{}/{}", t.id, t.records().len()));
    let gists = tree.gists.iter().map(|(&key, gist)| {
        let (of, said) = (stretch(key), &gist.said);
        format!("{of} {said:?} {} {:?}", gist.bytes, gist.ran)
    });
    turns.chain(gists).collect()
}

/// The ids that stand, those of them no fold has reached, and each stretch with
/// the turns its words were given in, none once a fold has shown them.
#[derive(Default)]
struct Model {
    turns: BTreeSet<u64>,
    intact: BTreeSet<u64>,
    gists: BTreeMap<(u64, u64), Vec<Option<u64>>>,
}

fn within((a, b): (u64, u64), (c, d): (u64, u64)) -> bool {
    c <= a && b <= d
}

impl Model {
    fn live(&self, (a, b): (u64, u64)) -> Vec<u64> {
        self.turns.range(a..=b).copied().collect()
    }

    fn faulty(&self, list: &[(u64, u64)], writing: Option<u64>) -> bool {
        let unfit = |id| !self.turns.contains(&id) || writing == Some(id);
        if (1..list.len()).any(|i| list[..i].contains(&list[i]))
            || list.iter().any(|&(a, b)| unfit(a) || unfit(b))
        {
            return true;
        }
        let all: Vec<_> = self.gists.keys().chain(list).copied().collect();
        list.iter().any(|&s| {
            let crosses = all
                .iter()
                .any(|&t| s.0 <= t.1 && t.0 <= s.1 && !within(s, t) && !within(t, s));
            let mut count = 0;
            let mut ids = self.live(s).into_iter();
            let mut next = ids.next();
            while let Some(id) = next {
                count += 1;
                let end = all
                    .iter()
                    .filter(|&&t| t != s && within(t, s) && within((id, id), t))
                    .map(|t| t.1)
                    .max()
                    .unwrap_or(id);
                next = ids.find(|&other| other > end);
            }
            crosses || (!self.gists.contains_key(&s) && count > WIDEST)
        })
    }

    fn take(&mut self, list: &[(u64, u64)], turn: u64) {
        for &s in list {
            self.gists.entry(s).or_default().push(Some(turn));
        }
    }

    /// A fold reaches what begins at or after its place.
    fn fold(&mut self, from: u64) {
        let _ = self.intact.split_off(&from);
        for (_, given) in self.gists.iter_mut().filter(|((a, _), _)| *a >= from) {
            *given = vec![None];
        }
    }

    /// The stretches that refuse a rewind to `anchor`.
    fn refusing(&self, anchor: u64) -> Vec<(u64, u64)> {
        let refuses = |&((a, b), given): &((u64, u64), &Vec<Option<u64>>)| {
            a < anchor && anchor <= b && given[0].is_none()
        };
        let gists = self.gists.iter().map(|(&s, given)| (s, given));
        gists.filter(refuses).map(|(s, _)| s).collect()
    }

    fn withdraw(&mut self, anchor: u64) {
        self.gists.retain(|&(a, _), given| {
            given.retain(|words| words.is_none_or(|turn| turn < anchor));
            a < anchor && !given.is_empty()
        });
        let _ = self.turns.split_off(&anchor);
        let _ = self.intact.split_off(&anchor);
    }
}

fn ids<'a>(turns: impl Iterator<Item = &'a Turn>) -> Vec<u64> {
    turns.map(|t| t.id).collect()
}

/// The turns a walk's nodes stand for.
fn under<'a>(tree: &Tree, nodes: impl Iterator<Item = Node<'a>>) -> Vec<u64> {
    let turns = nodes.flat_map(|node| tree.turns.range(node.span().from()..=node.span().to()));
    turns.map(|(&id, _)| id).collect()
}

fn check(tree: &Tree, model: &Model, last: u64, at: &str) {
    let standing: Vec<_> = model.turns.iter().copied().collect();
    assert_eq!(ids(tree.turns()), standing, "{at}");
    assert_eq!(tree.intact, model.intact, "{at}");
    let stretches: Vec<_> = tree.gists.keys().map(|&(a, Reverse(b))| (a, b)).collect();
    let mut expected: Vec<_> = model.gists.keys().copied().collect();
    expected.sort_by_key(|&(a, b)| (a, Reverse(b)));
    assert_eq!(stretches, expected, "{at}");
    let ends: BTreeSet<_> = model.gists.keys().map(|&(a, b)| (b, a)).collect();
    assert_eq!(tree.ends, ends, "{at}");
    let waiting: BTreeSet<_> = model
        .gists
        .iter()
        .filter(|(_, given)| given.last().is_some_and(Option::is_some))
        .map(|(&(a, b), _)| (a, Reverse(b)))
        .collect();
    assert_eq!(tree.waiting, waiting, "{at}");
    let ungisted = model
        .turns
        .last()
        .filter(|&&id| !model.gists.keys().any(|&(_, b)| b == id));
    let growable = tree.growable().map(|turn| turn.id);
    assert_eq!(growable, ungisted.copied(), "{at}");

    for &s in &stretches {
        assert!(
            stretches
                .iter()
                .all(|&t| t.0 > s.1 || s.0 > t.1 || within(s, t) || within(t, s)),
            "{at}: {s:?} is cut"
        );
        let gist = &tree.gists[&key(span(s))];
        let given: Vec<_> = gist.said.iter().map(|words| words.given).collect();
        assert_eq!(given, model.gists[&s], "{at}: {s:?}");
        let nodes: Vec<_> = tree.opened(span(s)).expect("a gist opens").collect();
        assert!((1..=WIDEST).contains(&nodes.len()), "{at}: {s:?} is wide");
        let live = model.live(s);
        assert_eq!(under(tree, nodes.into_iter()), live, "{at}");
        let bytes: usize = tree.turns.range(s.0..=s.1).map(|(_, t)| t.bytes).sum();
        assert_eq!(gist.bytes, bytes, "{at}: {s:?}");
        let ran = (10 * live[0], 10 * live[live.len() - 1] + 5);
        assert_eq!(gist.ran, ran, "{at}: {s:?}");
    }

    // Records: held by every shown turn, by none under a shown gist.
    assert_eq!(under(tree, tree.shown()), standing, "{at}");
    for node in tree.shown() {
        let turns = tree.turns.range(node.span().from()..=node.span().to());
        let held = matches!(node, Node::Turn(_));
        for (id, turn) in turns {
            assert_eq!(!turn.records().is_empty(), held, "{at}: turn {id}");
        }
    }

    for id in 0..=last + 1 {
        let innermost = model
            .gists
            .keys()
            .filter(|&&s| within((id, id), s))
            .min_by_key(|s| s.1 - s.0);
        let expected = model.turns.contains(&id).then(|| (id, innermost.copied()));
        let found = tree
            .find(id)
            .map(|(turn, gist)| (turn.id, gist.map(|(g, _)| (g.from(), g.to()))));
        assert_eq!(found, expected, "{at}");
    }
}

/// A list of one stretch is cut by the widest gist that crosses it on each side.
fn cuts(tree: &Tree, model: &Model, rng: &mut fastrand::Rng, at: &str) {
    let (Some(&x), Some(&y)) = (rng.choice(&model.turns), rng.choice(&model.turns)) else {
        return;
    };
    let (a, b) = (x.min(y), x.max(y));
    let widest = |crosses: &dyn Fn(u64, u64) -> bool| {
        let gists = model.gists.keys().filter(|s| crosses(s.0, s.1));
        gists.max_by_key(|s| s.1 - s.0)
    };
    let left = widest(&|c, d| c < a && a <= d && d < b);
    let right = widest(&|c, d| a < c && c <= b && b < d);
    let expected: Vec<TurnSpan> = [left, right]
        .into_iter()
        .flatten()
        .map(|&gist| span(gist).into())
        .collect();
    let list = stretches(&[((a, b), "probe")]);
    let faults = tree.clone().gisted(&list, 0, None, None).err();
    let named: Vec<_> = faults
        .into_iter()
        .flatten()
        .filter_map(|fault| {
            let GistFault::Cuts { gist, .. } = fault else {
                return None;
            };
            Some(gist)
        })
        .collect();
    assert_eq!(named, expected, "{at}: {:?}", (a, b));
}

/// A run of siblings at some level: a stretch that cuts nothing.
fn aligned(tree: &Tree, rng: &mut fastrand::Rng) -> Option<(u64, u64)> {
    let mut nodes: Vec<_> = tree.outermost().collect();
    loop {
        if nodes.is_empty() {
            return None;
        }
        let first = rng.usize(..nodes.len());
        match nodes[first] {
            Node::Gist(of, _) if rng.u8(..3) == 0 => {
                nodes = tree.opened(of).expect("a gist").collect();
            }
            Node::Turn(_) | Node::Gist(..) => {
                let wide = if rng.u8(..8) == 0 { 30 } else { 6 };
                let last = (first + rng.usize(..wide)).min(nodes.len() - 1);
                return Some((nodes[first].span().from(), nodes[last].span().to()));
            }
        }
    }
}

fn run(seed: u64) {
    let mut rng = fastrand::Rng::with_seed(seed);
    let (mut tree, mut model, mut last) = (Tree::default(), Model::default(), 0);
    let open = |tree: &mut Tree, model: &mut Model, last: &mut u64| {
        *last += 1;
        tree.open(turn(*last));
        let _ = model.turns.insert(*last);
        let _ = model.intact.insert(*last);
    };
    for step in 0..200 {
        let at = format!("seed {seed}, step {step}");
        let op = rng.u8(..20);
        if (8..16).contains(&op) && tree.newest().is_none() {
            open(&mut tree, &mut model, &mut last);
        }
        let before = shown(&tree);
        let mut appends = true;
        match op {
            0..8 => {
                (0..rng.u8(1..6)).for_each(|_| open(&mut tree, &mut model, &mut last));
                if let Some(turn) = tree.growable_mut() {
                    turn.bytes += 1;
                }
            }
            8..16 => {
                let given = tree.newest().expect("opened above").id;
                let writing = rng.bool().then_some(given);
                let count = if rng.bool() { 1 } else { rng.usize(2..=6) };
                let mut list: Vec<RecordedGist> = (0..count)
                    .filter_map(|i| {
                        let wrong = (rng.u64(..last + 3), rng.u64(..last + 3));
                        let ends = if rng.u8(..12) == 0 {
                            Some((wrong.0.min(wrong.1), wrong.0.max(wrong.1)))
                        } else {
                            aligned(&tree, &mut rng)
                        };
                        ends.map(|ends| RecordedGist {
                            span: span(ends),
                            text: format!("{step}.{i}"),
                            by: Author::Copied,
                        })
                    })
                    .collect();
                let ends: Vec<_> = list.iter().map(|s| (s.span.from(), s.span.to())).collect();
                let outcome =
                    |list: &[RecordedGist]| tree.clone().gisted(list, given, writing, None);
                let taken = outcome(&list);
                rng.shuffle(&mut list);
                match (&taken, &outcome(&list)) {
                    (Ok(a), Ok(b)) => assert_eq!(drawn(a), drawn(b), "{at}"),
                    (Err(a), Err(b)) => assert_eq!(a, b, "{at}"),
                    _ => panic!("{at}: the order of a list mattered"),
                }
                assert_eq!(
                    taken.is_err(),
                    model.faulty(&ends, writing),
                    "{at}: {ends:?}"
                );
                if let Ok(taken) = taken {
                    tree = taken;
                    model.take(&ends, given);
                }
            }
            16 | 17 => {
                appends = false;
                let from = if rng.bool() { 0 } else { rng.u64(..=last) };
                model.fold(from);
                tree.fold(from);
            }
            18 => {
                appends = false;
                let recent = model.turns.len().saturating_sub(12);
                let anchor = if model.turns.is_empty() || rng.u8(..20) == 0 {
                    0
                } else {
                    let i = rng.usize(recent..model.turns.len());
                    *model.turns.iter().nth(i).expect("in range")
                };
                let refusing = model.refusing(anchor);
                if let Err(named) = tree.withdraw(anchor) {
                    assert!(refusing.contains(&(named.from(), named.to())), "{at}");
                } else {
                    assert!(refusing.is_empty(), "{at}");
                    model.withdraw(anchor);
                }
            }
            _ => {
                appends = false;
                let top = tree.newest().map(|t| t.id);
                let open = top.filter(|&id| rng.bool() && tree.covering(id).is_none());
                tree = tree.inherited(open);
                if let Some(id) = open {
                    let _ = model.turns.remove(&id);
                }
                model.fold(0);
            }
        }
        check(&tree, &model, last, &at);
        (0..4).for_each(|_| cuts(&tree, &model, &mut rng, &at));
        if appends {
            assert!(shown(&tree).starts_with(&before), "{at}");
        }
    }
}

#[test]
fn random_runs_keep_the_laws() {
    (0..10).for_each(run);
}

#[test]
fn a_gist_said_anew_shows_the_old_words_until_a_fold() {
    let mut tree = take(&opened_to(3), 3, &[((1, 2), "first")]);
    tree = take(&tree, 3, &[((1, 2), "waiting")]);
    assert_eq!(shown(&tree), ["1", "2", "3"]);
    tree.fold(0);
    assert_eq!(shown(&tree), ["turns 1–2:waiting", "3"]);
    tree.open(turn(4));
    tree = take(&tree, 4, &[((1, 2), "second")]);
    tree = take(&tree, 4, &[((1, 2), "third")]);
    assert_eq!(shown(&tree), ["turns 1–2:waiting", "3", "4"]);
    tree.fold(0);
    assert_eq!(shown(&tree), ["turns 1–2:third", "3", "4"]);
    assert_eq!(opens(&tree, (1, 2)), ["1", "2"]);
}

#[test]
fn a_rewind_drops_the_gists_past_it_shown_or_not() {
    let mut tree = take(&opened_to(5), 5, &[((3, 4), "shown")]);
    tree.fold(0);
    tree.withdraw(3).expect("nothing is cut");
    assert_eq!(outermost(&tree), ["1", "2"]);
}

#[test]
fn a_rewind_takes_a_waiting_gist_apart_and_a_shown_one_refuses() {
    let mut tree = take(&opened_to(5), 5, &[((1, 3), "inner"), ((1, 4), "outer")]);
    tree.withdraw(3).expect("both wait");
    assert_eq!(outermost(&tree), ["1", "2"]);

    let mut tree = take(&opened_to(5), 5, &[((1, 3), "inner")]);
    tree.fold(0);
    tree.open(turn(6));
    tree = take(&tree, 6, &[((1, 4), "outer")]);
    let before = drawn(&tree);
    assert_eq!(tree.withdraw(3), Err(span((1, 3))));
    assert_eq!(drawn(&tree), before);
}

#[test]
fn a_rewind_undoes_what_was_written_past_it() {
    let mut tree = take(&opened_to(5), 5, &[((1, 2), "shown")]);
    tree.fold(0);
    tree.open(turn(6));
    tree = take(&tree, 6, &[((1, 2), "anew"), ((3, 4), "new")]);
    tree.withdraw(6).expect("nothing is cut");
    assert_eq!(outermost(&tree), ["turns 1–2:shown", "3", "4", "5"]);
    assert_eq!(shown(&tree), outermost(&tree));
}

/// Words given twice before a fold go one by one, so the gist stays and what
/// is over it opens into no more than before.
#[test]
fn a_rewind_restores_words_that_were_never_shown() {
    let parts = [((1, 20), "first"), ((21, 40), "rest"), ((1, 40), "all")];
    let mut tree = take(&opened_to(41), 41, &parts);
    tree.open(turn(42));
    tree = take(&tree, 42, &[((1, 20), "anew")]);
    tree.withdraw(42).expect("nothing shown is cut");
    assert_eq!(
        opens(&tree, (1, 40)),
        ["turns 1–20:first", "turns 21–40:rest"]
    );
}

#[test]
fn a_stretch_goes_inside_an_older_gist() {
    let mut tree = take(&opened_to(5), 5, &[((1, 4), "outer")]);
    tree.fold(0);
    tree = take(&tree, 6, &[((2, 3), "inner")]);
    assert_eq!(opens(&tree, (1, 4)), ["1", "turns 2–3:inner", "4"]);
    assert_eq!(shown(&tree), ["turns 1–4:outer", "5"]);
}

#[test]
fn a_wide_stretch_is_told_how_to_divide() {
    let list = stretches(&[((1, 46), "all")]);
    let faults = opened_to(46).gisted(&list, 46, None, None).err();
    let parts = [(1, 16), (17, 32), (33, 46)].map(|ends| span(ends).into());
    let wide = GistFault::Wide {
        stretch: list[0].span.into(),
        count: 46_u64.into(),
        limit: 20_u64.into(),
        parts: parts.to_vec(),
    };
    assert_eq!(faults, Some(vec![wide]));
}

/// On a test thread's stack: nothing here may recurse.
#[test]
fn a_hundred_thousand_gists_lie_one_in_another() {
    const DEEP: u64 = 100_000;
    let list: Vec<_> = (1..=DEEP)
        .map(|to| RecordedGist {
            span: span((1, to)),
            text: "nest".into(),
            by: Author::Agent,
        })
        .collect();
    let mut tree = opened_to(DEEP)
        .gisted(&list, DEEP, None, None)
        .unwrap_or_else(|faults| panic!("{faults:?}"));
    tree.fold(0);
    assert_eq!(shown(&tree), [format!("turns 1–{DEEP}:nest")]);
    assert_eq!(opens(&tree, (1, DEEP)).len(), 2);
    let (_, gist) = tree.find(DEEP).expect("the last turn");
    assert_eq!(gist.map(|(of, _)| of), Some(span((1, DEEP))));
    drop(tree.clone());
}

#[test]
fn a_gist_grows_again_and_again() {
    let mut tree = opened_to(1);
    for to in 1..=200 {
        tree.open(turn(to + 1));
        tree = take(&tree, to + 1, &[((1, to), "grown")]);
        tree.fold(0);
    }
    assert_eq!(shown(&tree), ["turns 1–200:grown", "201"]);
}
