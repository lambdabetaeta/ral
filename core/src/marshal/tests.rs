mod graph;
mod ir;
mod session;
mod values;

use crate::authority::grant::freeze::GrantResolver;
use crate::authority::policy::{Grant, Resolved};
use crate::ty::{CompIx, CompShape, GradeShape, Node, RawGraph, ValIx, ValShape};

fn unexpected_profile(_: &str, _: &GrantResolver) -> Result<Grant<Resolved>, crate::Error> {
    panic!("the spawn grant does not name a profile")
}

fn node<S>(shape: S) -> Node<S> {
    Node {
        shape,
        witness: None,
    }
}

/// A scheme graph of each kind `Scheme::new` refuses: a dangling root and a
/// cycle through no data.
fn malformed_schemes() -> [RawGraph; 2] {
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
    [dangling, unguarded]
}
