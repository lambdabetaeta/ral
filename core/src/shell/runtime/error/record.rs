//! Minting the record `try` hands its handler.

use crate::error::Error;
use crate::fact::{ErrorFact, tag};
use crate::shell::runtime::{Shell, Value};

/// `` `ok v | `err record ``: the result exposed by worker polling and audit.
pub fn outcome_value(outcome: Result<Value, ErrorFact>) -> Value {
    match outcome {
        Ok(v) => Value::variant(tag::OK, Some(v)),
        Err(fact) => Value::variant(tag::ERR, Some(Value::from_datum(fact.record()))),
    }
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
