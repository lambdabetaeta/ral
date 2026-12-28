//! Minting the record `try` hands its handler.

use crate::error::Error;
use crate::fact::{ErrorFact, tag};
use crate::shell::runtime::{Break, Escape, Settled, Shell, Value};

/// How `ending` went, as data of `exit_case_ty`, `ok` making its `` `ok ``.
pub fn exit_case(
    ending: &Settled<Value>,
    ok: impl FnOnce(&Value) -> Value,
    shell: &Shell,
) -> Value {
    let (label, payload) = match ending {
        Ok(v) => (tag::OK, ok(v)),
        Err(Break::Error(e)) => (tag::ERR, Value::from_datum(e.fact(shell).record())),
        Err(Break::Escape(Escape::Exit(code))) => (tag::EXITED, Value::int((*code).into())),
        Err(Break::Escape(Escape::Stopped(stop))) => (tag::STOPPED, Value::from_datum(stop.cause)),
    };
    Value::variant(label, Some(payload))
}

impl Error {
    /// This failure, at its own provenance or else at the frame of `shell`.
    pub fn fact(&self, shell: &Shell) -> ErrorFact {
        let provenance = self.provenance.clone().unwrap_or_else(|| shell.frame());
        let witness = super::resolve_witness(Some(&provenance), self.witness());
        ErrorFact::new(
            self.reason.clone(),
            provenance.name().into(),
            provenance.site(),
        )
        .with_witness(witness)
    }
}
