//! Minting the record `try` hands its handler.

use crate::error::Error;
use crate::fact::{ErrorFact, tag};
use crate::shell::runtime::{Break, Escape, Settled, Shell, Value};

/// `` `ok v | `err record ``: the result `audit` exposes.
pub fn outcome_value(outcome: Result<Value, ErrorFact>) -> Value {
    match outcome {
        Ok(v) => Value::variant(tag::OK, Some(v)),
        Err(fact) => Value::variant(tag::ERR, Some(Value::from_datum(fact.record()))),
    }
}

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
    /// This failure, its provenance resolved against `shell`.
    pub fn fact(&self, shell: &Shell) -> ErrorFact {
        let provenance = self.provenance_or(shell.local.audit.call_site());
        let db = &shell.session.sources;
        let witness = super::resolve_witness(Some(&provenance.place), self.witness(), Some(db));
        ErrorFact::new(
            self.reason.clone(),
            provenance.name().into(),
            provenance.site(db),
        )
        .with_witness(witness)
    }
}
