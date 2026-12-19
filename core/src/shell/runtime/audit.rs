//! The audit collector: a flat trail of [`Observation`]s.
//!
//! Body observations go directly into the active trail. Trails from sandboxed
//! subprocesses and pipeline stage threads merge into the parent trail.

mod fan_out;
mod observation;

use super::{Provenance, Value, outcome_value};
use crate::fact::{ErrorFact, Observation};
pub use crate::protocol::CapturePolicy;
use crate::source::CallSite;

/// Token returned by [`Audit::open`] and consumed by [`Audit::close`] to
/// restore the enclosing scope's capture policy.
pub struct TrailScope {
    opened: bool,
    mark: usize,
    saved: CapturePolicy,
}

/// A shell's audit collector, active when `trail` is `Some`.
#[derive(Debug)]
pub struct Audit {
    trail: Option<Vec<Observation>>,
    capture: CapturePolicy,
    /// The innermost visible frame; written only by bracketed
    /// [`Self::enter_site`] and [`Self::restore_site`].
    call_site: Provenance,
}

/// The register an [`Audit::enter_site`] displaced; only
/// [`Audit::restore_site`] consumes it.
#[must_use = "a displaced call site must be restored"]
pub(crate) struct DisplacedSite(Provenance);

impl Default for Audit {
    fn default() -> Self {
        Self {
            trail: None,
            capture: CapturePolicy::default(),
            call_site: Provenance::resolved(
                "session",
                CallSite {
                    script: "<session>".into(),
                    line: 1,
                    col: 1,
                },
            ),
        }
    }
}

impl Audit {
    /// An inactive collector whose register already names `call_site`: a
    /// child's, so its first observation resolves where its parent stood.
    pub(crate) fn dispatched_from(call_site: Provenance) -> Self {
        Self {
            call_site,
            ..Self::default()
        }
    }

    /// The innermost visible frame.
    pub(crate) fn call_site(&self) -> &Provenance {
        &self.call_site
    }

    /// Make `site` the innermost visible frame until the returned token is
    /// restored.
    pub(crate) fn enter_site(&mut self, site: Provenance) -> DisplacedSite {
        DisplacedSite(std::mem::replace(&mut self.call_site, site))
    }

    pub(crate) fn restore_site(&mut self, DisplacedSite(site): DisplacedSite) {
        self.call_site = site;
    }

    /// True when a scope is collecting.
    pub(crate) fn active(&self) -> bool {
        self.trail.is_some()
    }

    /// True when the tee should record each command's bytes.
    pub(crate) fn captures_bytes(&self) -> bool {
        matches!(self.capture, CapturePolicy::Bytes)
    }

    /// The capture policy for a stage, `Some` iff a scope is collecting.
    pub(crate) fn active_policy(&self) -> Option<CapturePolicy> {
        self.active().then_some(self.capture)
    }

    /// Inverse of [`Self::active_policy`]: open a trail and set the policy on
    /// `Some`, stay inactive on `None`.  An already-open trail keeps its
    /// observations.
    pub(crate) fn install_active_policy(&mut self, policy: Option<CapturePolicy>) {
        if let Some(policy) = policy {
            self.trail.get_or_insert_default();
            self.capture = policy;
        }
    }

    /// Append an observation if a trail is open.
    pub fn push(&mut self, obs: Observation) {
        if let Some(trail) = self.trail.as_mut() {
            trail.push(obs);
        }
    }

    /// Open a delimited scope on the trail: install one if none is open, or
    /// mark the open one's current length. `opened` records which happened,
    /// so the matching [`Self::close`] knows whether it owns the trail or is
    /// only reading a suffix of an outer scope's.  Capture is monotonic: a
    /// nested request for `Off` must not silence an enclosing `audit`'s
    /// `Bytes`, so the policy in force is the larger of the two.
    pub(crate) fn open(&mut self, policy: CapturePolicy) -> TrailScope {
        let saved = self.capture;
        self.capture = saved.max(policy);
        let opened = self.trail.is_none();
        let mark = self.trail.get_or_insert_default().len();
        TrailScope {
            opened,
            mark,
            saved,
        }
    }

    /// End a scope: the opener drains the trail to empty and closes it, for
    /// every exit — the caller is responsible for reaching this on a panic
    /// too. A nested scope copies its suffix and leaves the trail open,
    /// intact, for its own opener to close later.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "a scope is a claim, spent exactly once: taking it by value is the discipline"
    )]
    pub(crate) fn close(&mut self, scope: TrailScope) -> Vec<Observation> {
        let TrailScope {
            opened,
            mark,
            saved,
        } = scope;
        self.capture = saved;
        if opened {
            self.trail.take().unwrap_or_default()
        } else {
            self.trail
                .as_ref()
                .map_or_else(Vec::new, |t| t[mark..].to_vec())
        }
    }

    /// Drain the trail, leaving it open but empty — how a sandbox or pipeline
    /// child ships its audit home.  Empty when inactive.
    pub(crate) fn take_trail(&mut self) -> Vec<Observation> {
        self.trail.as_mut().map_or_else(Vec::new, std::mem::take)
    }
}

/// Microseconds since the Unix epoch.
pub fn epoch_us() -> i64 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "microseconds-since-epoch stays below i64::MAX until year 294276"
    )]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as i64
    }
}

/// The report `audit { … }` returns, and `--audit`'s root.
///
/// The ok/err half of the body's ending, over the flat trail of observations
/// its dynamic extent produced.  `Err` carries the record `try` hands its handler.
///
/// The typechecker declares this shape in `typecheck::builtins::audit_record`.
pub fn report_value(outcome: Result<Value, ErrorFact>, trail: Vec<Observation>) -> Value {
    report_envelope(outcome_value(outcome), trail)
}

/// [`report_value`] over an outcome already a `` `ok``/`` `err `` value.
pub fn report_envelope(outcome: Value, trail: Vec<Observation>) -> Value {
    Value::map(vec![
        ("outcome".into(), outcome),
        (
            "trail".into(),
            Value::list(trail.into_iter().map(Value::from_datum).collect()),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::{Grep, Observed};

    fn dummy(pattern: &str) -> Observation {
        Observation::instant(
            crate::test_helper::site(),
            None,
            Observed::Grep(Grep {
                scope: String::new(),
                pattern: pattern.into(),
            }),
        )
    }

    fn pattern_of(obs: &Observation) -> &str {
        match &obs.what {
            Observed::Grep(g) => &g.pattern,
            _ => unreachable!(),
        }
    }

    /// Closing the outermost scope clears the trail.
    #[test]
    fn opener_close_drains_and_closes() {
        let mut audit = Audit::default();
        let scope = audit.open(CapturePolicy::Off);
        audit.push(dummy("a"));
        audit.push(dummy("b"));
        let drained = audit.close(scope);
        assert_eq!(
            drained.iter().map(pattern_of).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(
            !audit.active(),
            "the opener's close must leave no trail open"
        );
    }

    /// A scope opened onto an already-open trail reads only its own suffix
    /// and leaves the trail open — the flat merge law: an outer scope still
    /// sees everything a nested one pushed.
    #[test]
    fn nested_close_reads_suffix_and_leaves_trail_open() {
        let mut audit = Audit::default();
        let outer = audit.open(CapturePolicy::Off);
        audit.push(dummy("outer-1"));

        let inner = audit.open(CapturePolicy::Off);
        audit.push(dummy("inner-1"));
        let inner_trail = audit.close(inner);
        assert_eq!(
            inner_trail.iter().map(pattern_of).collect::<Vec<_>>(),
            ["inner-1"]
        );
        assert!(
            audit.active(),
            "a nested close must not close the trail its opener still owns"
        );

        audit.push(dummy("outer-2"));
        let outer_trail = audit.close(outer);
        assert_eq!(
            outer_trail.iter().map(pattern_of).collect::<Vec<_>>(),
            ["outer-1", "inner-1", "outer-2"],
            "the outer scope sees the inner scope's entries too: the flat merge"
        );
        assert!(!audit.active());
    }

    /// Capture only ever widens inside a scope, and each close puts back what
    /// its open displaced.
    #[test]
    fn scopes_widen_capture_and_restore_it() {
        let mut audit = Audit::default();
        let outer = audit.open(CapturePolicy::Bytes);
        let inner = audit.open(CapturePolicy::Off);
        assert!(
            audit.captures_bytes(),
            "an inner Off must not silence Bytes"
        );
        audit.close(inner);
        assert!(audit.captures_bytes());
        audit.close(outer);
        assert!(!audit.captures_bytes());
    }
}
