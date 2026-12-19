//! Adjacent stages own opposite ends of a kernel pipe. The collector holds a
//! duplicate read end to prevent EPIPE after the consumer exits and to let
//! the sentinel detect further writes.

use crate::io::Edge;
use crate::shell::runtime::{Error, Settled};
use std::cell::Cell;
use std::sync::Arc;

/// Stdin source for one stage.
pub(super) enum ByteIn {
    /// The enclosing shell's stdin.
    Parent,
    Upstream(os_pipe::PipeReader),
}

/// Stdout destination for one stage.
pub(super) enum ByteOut {
    /// The enclosing shell's stdout.
    Parent,
    /// The writer and the collector's duplicate read end.
    Downstream {
        writer: os_pipe::PipeWriter,
        held: HeldEdge,
    },
}

/// The outbound pipe's read end stays open after the consumer exits.
pub(super) struct HeldEdge {
    pub(super) edge: Arc<Edge>,
    pub(super) reader: Arc<os_pipe::PipeReader>,
    /// Set when the sentinel starts so later sweeps do not start another.
    pub(super) listening: Cell<bool>,
}

fn open_edge() -> Settled<(ByteOut, ByteIn)> {
    let (r, w) = crate::process::cloexec_pipe().map_err(|e| {
        Error::io(
            crate::fact::IoOperation::CreateFile,
            crate::fact::IoSubject::Pipe,
            &e,
        )
    })?;
    let held = HeldEdge {
        edge: Edge::new(),
        reader: Arc::new(r.try_clone().map_err(|e| {
            Error::io(
                crate::fact::IoOperation::Duplicate,
                crate::fact::IoSubject::Pipe,
                &e,
            )
        })?),
        listening: Cell::default(),
    };
    Ok((ByteOut::Downstream { writer: w, held }, ByteIn::Upstream(r)))
}

/// The ordered `(stdin, stdout)` pairs, consumed at stage launch.
pub(super) fn open_stage_routes(n: usize) -> Settled<Vec<(ByteIn, ByteOut)>> {
    let (outs, ins): (Vec<_>, Vec<_>) = (1..n)
        .map(|_| open_edge())
        .collect::<Settled<Vec<_>>>()?
        .into_iter()
        .unzip();
    let stdins = std::iter::once(ByteIn::Parent).chain(ins);
    let stdouts = outs.into_iter().chain(std::iter::once(ByteOut::Parent));
    Ok(stdins.zip(stdouts).collect())
}
