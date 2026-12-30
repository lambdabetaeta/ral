//! Deliver observations to the host's sink and the active audit trail.

use crate::fact::{Check, Observation, Observed};
use crate::shell::runtime::{Mooring, Shell, Surfaced};

impl Shell {
    /// Stamp `what` with the current time, dispatch site, directory and principal.
    pub fn observation(&self, what: Observed) -> Observation {
        Observation::instant(
            self.call_site(),
            crate::path::shown(self.cwd()),
            self.dynamic_env.principal(),
            what,
        )
    }

    /// Whether an observation would reach anyone: a trail collecting it, or a
    /// host on the other end of the sink.  Sites whose facts cost something
    /// to gather, the write's before/after snapshots, ask this first.
    pub(crate) fn listening(&self, mooring: Option<&Mooring>) -> bool {
        self.local.audit.active() || mooring.is_some_and(Mooring::has_surface)
    }

    /// Report to the surface sink, if supplied, and the open audit trail.
    pub(crate) fn observe_stamped(&mut self, mooring: Option<&Mooring>, obs: Observation) {
        let audit = &mut self.local.audit;
        match (mooring.filter(|m| m.has_surface()), audit.active()) {
            (Some(m), true) => {
                m.surface_data(Surfaced::Observed(Box::new(obs.clone())));
                audit.push(obs);
            }
            (Some(m), false) => m.surface_data(Surfaced::Observed(Box::new(obs))),
            (None, _) => audit.push(obs),
        }
    }

    /// An instantaneous observation: stamped now, at the current dispatch site.
    /// With `mooring: None`, report to the audit trail only.
    pub(crate) fn observe(&mut self, mooring: Option<&Mooring>, what: Observed) {
        if self.listening(mooring) {
            let obs = self.observation(what);
            self.observe_stamped(mooring, obs);
        }
    }

    /// Report a refusal or flagged deputy admission. With `mooring: None`,
    /// report to the audit trail only.
    pub(crate) fn record_check(&mut self, mooring: Option<&Mooring>, check: Check) {
        self.observe(mooring, Observed::Check(check));
    }
}
