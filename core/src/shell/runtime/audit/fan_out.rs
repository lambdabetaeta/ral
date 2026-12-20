//! Deliver observations to the host's sink and the active audit trail.

use crate::fact::{Check, Observation, Observed};
use crate::shell::runtime::{Mooring, Shell};

impl Shell {
    /// Stamp `what` with the current time, dispatch site and principal.
    pub fn observation(&self, what: Observed) -> Observation {
        Observation::instant(self.call_site(), self.dynamic_env.principal(), what)
    }

    /// Whether an observation would reach anyone: a trail collecting it, or a
    /// host on the other end of the sink.  Sites whose facts cost something
    /// to gather, the write's before/after snapshots, ask this first.
    pub(crate) fn listening(&self, mooring: &Mooring) -> bool {
        self.local.audit.active() || mooring.has_surface()
    }

    /// Report to the surface sink, if supplied, and the open audit trail.
    /// Writes to the [discard device](crate::path::LexicalPath::is_discard)
    /// are omitted from both.
    pub(crate) fn observe_stamped(&mut self, mooring: Option<&Mooring>, obs: Observation) {
        if let Observed::Write(w) = &obs.what
            && self.resolve(&w.path).is_discard()
        {
            return;
        }
        let audit = &mut self.local.audit;
        match (mooring.filter(|m| m.has_surface()), audit.active()) {
            (Some(m), true) => {
                m.surface_data(obs.clone().to_surface());
                audit.push(obs);
            }
            (Some(m), false) => m.surface_data(obs.to_surface()),
            (None, _) => audit.push(obs),
        }
    }

    /// An instantaneous observation: stamped now, at the current dispatch site.
    pub(crate) fn observe(&mut self, mooring: &Mooring, what: Observed) {
        if self.listening(mooring) {
            let obs = self.observation(what);
            self.observe_stamped(Some(mooring), obs);
        }
    }

    /// Report a refusal or flagged deputy admission. With `mooring: None`,
    /// report to the audit trail only.
    pub(crate) fn record_check(&mut self, mooring: Option<&Mooring>, check: Check) {
        if self.local.audit.active() || mooring.is_some_and(Mooring::has_surface) {
            let obs = self.observation(Observed::Check(check));
            self.observe_stamped(mooring, obs);
        }
    }
}
