//! Builtin call frames locate failures. Effect operations in the body report
//! their own observations.

use crate::builtin::BuiltinEntry;
use crate::shell::runtime::{Mooring, Settled, Shell, Value};
use std::sync::Arc;

/// Run a native body in a fresh call frame.
pub(crate) fn run_native(
    entry: &BuiltinEntry,
    args: &[Value],
    site: Option<&Arc<crate::ty::Site>>,
    span: Option<crate::source::Span>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    entry.framed(span, shell, |shell, frame| {
        entry.call_body(frame, args, site, mooring, shell)
    })
}

impl BuiltinEntry {
    /// Framed public surface for hosts and tests: the body runs under its
    /// own call frame.
    ///
    /// # Errors
    /// Propagates a `Break` raised by the body.
    pub fn run(&self, args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
        run_native(self, args, None, None, mooring, shell)
    }
}
