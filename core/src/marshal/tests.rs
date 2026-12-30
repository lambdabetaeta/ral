mod graph;
mod ir;
mod session;
mod values;

use super::{Marshalled, read};
use crate::authority::grant::value::Grant;
use crate::fact::{DecodeCause, DecodeFailure, Projection, ProtocolData, ProtocolFailure, Reason};
use crate::process::SessionScope;
use crate::shell::grant::SpawnGrant;
use crate::shell::runtime::{SessionImage, Shell, Value};
use crate::test_helper::{core_runtime, core_shell, steps};
use crate::ty::{Binders, CompTy, Grade, Kind, Ty};
use serde_json::{Value as Json, json};
use std::sync::Arc;

fn unexpected_profile(_: &str) -> Result<Grant, crate::Error> {
    panic!("the spawn grant does not name a profile")
}

fn child(parent: &Shell) -> Shell {
    let parent = parent.marshal(&SpawnGrant::Inherit);
    let runtime = Arc::new(core_runtime());
    Shell::child_of(
        runtime,
        &parent,
        unexpected_profile,
        SessionScope::default(),
    )
    .unwrap()
}

fn image(parent: &Marshalled) -> SessionImage {
    read(&core_runtime(), parent).unwrap().0
}

/// A withheld handle can inhabit any handle type.
fn handle(b: &mut Binders) -> Ty {
    Ty::handle(Grade::Var(b.grade()), Ty::var(b.ty(Kind::Any)))
}

/// Bind `name` to `block` at `U(F Unit)`.
fn bind_block(shell: &mut Shell, name: &str, block: Value) {
    let ty = Binders::close(|_| Ty::thunk(CompTy::pure(Ty::unit())));
    shell.set_var(name.into(), block, ty);
}

/// A well-formed parent, to be broken.
fn parent() -> Json {
    serde_json::from_slice(&core_shell().marshal(&SpawnGrant::Inherit).0).unwrap()
}

/// A parent with one row binding `x` to `scalar`.
fn parent_over(scalar: &Json) -> Json {
    let mut parent = parent();
    parent["rows"] =
        json!([{"Env": [["x", {"value": {"tags": [], "foot": scalar}, "scheme": null}]]}]);
    parent["env"] = json!(null);
    parent
}

/// [`parent_over`] a block whose computation is `item`.
fn parent_over_ir(item: &Json) -> Json {
    parent_over(&json!({"Thunk": {"comp": synthetic(item), "env": null}}))
}

/// A synthetic node of the IR.
fn synthetic(item: &Json) -> Json {
    json!({"span": null, "item": item})
}

/// `path` within the item of [`parent_over_ir`].
fn in_ir(path: &str) -> String {
    format!("{FOOT}.`Thunk.comp.item.{path}")
}

const FOOT: &str = "rows.0.`Env.0.1.value.foot";

fn target<'a>(document: &'a mut Json, path: &[Projection]) -> &'a mut Json {
    path.iter().fold(document, |node, step| match step {
        Projection::Field(name) | Projection::Payload(name) => &mut node[name.as_str()],
        Projection::Index(n) => &mut node[usize::try_from(n.to_u64()).unwrap()],
    })
}

fn refused_bytes(parent: Vec<u8>) -> DecodeFailure {
    let Err(error) = read(&core_runtime(), &Marshalled(parent.into())) else {
        panic!("a malformed parent was admitted")
    };
    match error.reason {
        Reason::Protocol(failure) => match *failure {
            ProtocolFailure::Decode {
                kind: ProtocolData::Parent,
                operation,
                cause,
            } if operation == "child" => cause,
            other => panic!("not a malformed parent: {other:?}"),
        },
        other => panic!("not a protocol failure: {other:?}"),
    }
}

fn refused(parent: &Json) -> DecodeFailure {
    refused_bytes(serde_json::to_vec(parent).unwrap())
}

fn refusal(path: &str, cause: DecodeCause) -> DecodeFailure {
    DecodeFailure {
        path: steps(path),
        cause: Box::new(cause),
    }
}
