#[cfg(unix)]
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::sync::Arc;

use super::names::EntryName;
use super::object::Dir;
use super::object::resolve::{LeafMode, excluded_program, walk_excluded, walk_lenient};
#[cfg(unix)]
use super::object::resolve::{Links, Mode, OnMissing, Standing, finish, standing};
#[cfg(unix)]
use super::trace::ObjectId;
use super::trace::Trace;
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::DecodeFailure;
use crate::path::{LexicalPath, RealPath};

/// An exclusion's trace and optional Unix handle. Only the trace is sent.
#[derive(Clone, Debug)]
pub struct ExclusionEvidence {
    trace: Trace,
    #[cfg(unix)]
    handle: Option<Arc<File>>,
}

impl ExclusionEvidence {
    pub(super) fn new(trace: Trace, #[cfg(unix)] handle: Option<Arc<File>>) -> Self {
        Self {
            trace,
            #[cfg(unix)]
            handle,
        }
    }

    pub(crate) fn trace(&self) -> &Trace {
        &self.trace
    }

    #[cfg(all(test, unix))]
    pub(super) fn handle_for_test(&self) -> Option<&File> {
        self.handle.as_deref()
    }

    pub(super) fn unheld(trace: Trace) -> Self {
        Self {
            trace,
            #[cfg(unix)]
            handle: None,
        }
    }

    /// Keep a handle that still reports the recorded identity; otherwise reopen
    /// the recorded position without following symlinks and verify its identity.
    #[cfg(unix)]
    pub(crate) fn rehold(&mut self) {
        if self
            .handle
            .as_deref()
            .is_some_and(|file| ObjectId::of(file).is_ok_and(|id| id == self.trace.last_id()))
        {
            return;
        }
        let held = self.trace.held();
        self.handle = finish(
            held.as_path(),
            Mode::NoFollow,
            OnMissing::Stop,
            Links::Refuse,
            |_| true,
        )
        .ok()
        .filter(|found| {
            found.trace().real() == &held && found.trace().leaf_id() == Some(self.trace.last_id())
        })
        .and_then(|found| found.into_exclusion_evidence().handle);
    }

    /// The kernel's current name for the object, then the tail: `None` where
    /// nothing or another object is seen there.
    #[cfg(unix)]
    pub(crate) fn current(&self) -> Option<RealPath> {
        let name = super::object::current_path(self.handle.as_deref()?).ok()?;
        let at = match standing(&LexicalPath::absolute(&name)?) {
            Ok(Standing::Object(trace)) => {
                (trace.leaf_id() == Some(self.trace.last_id())).then(|| trace.into_real())?
            }
            Ok(Standing::Absent) => return None,
            // Unseen, the name is the kernel's word alone, and is denied on it.
            Ok(Standing::Closed(_)) | Err(_) => RealPath::parse(name.as_os_str()).ok()?,
        };
        let tail = self.trace.tail().iter();
        Some(tail.fold(at, |at, name| at.child(name)))
    }

    /// On Windows, only the recorded trace is retained.
    #[cfg(windows)]
    #[expect(clippy::unused_self, reason = "Windows holds nothing")]
    pub(crate) fn rehold(&mut self) {}
}

impl Datum for ExclusionEvidence {
    fn encode(self) -> FOValue {
        self.trace.encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        Trace::decode(v).map(Self::unheld)
    }
}

impl PartialEq for ExclusionEvidence {
    fn eq(&self, other: &Self) -> bool {
        self.trace == other.trace
    }
}

impl Eq for ExclusionEvidence {}

impl PartialOrd for ExclusionEvidence {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ExclusionEvidence {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.trace.cmp(&other.trace)
    }
}

/// Evidence for the named object and, if it was a symlink, its target.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub struct Excluded {
    pub(super) named: ExclusionEvidence,
    pub(super) target: Option<ExclusionEvidence>,
}

impl Excluded {
    pub(super) fn new(named: ExclusionEvidence, target: Option<ExclusionEvidence>) -> Self {
        Self { named, target }
    }

    /// Recorded and current positions, deduplicated.
    #[cfg(unix)]
    pub(crate) fn positions(&self) -> Vec<RealPath> {
        self.evidence()
            .flat_map(|evidence| {
                std::iter::once(evidence.trace().real().clone()).chain(evidence.current())
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub(crate) fn rehold(&mut self) {
        self.named.rehold();
        self.target.iter_mut().for_each(ExclusionEvidence::rehold);
    }

    /// The identity of each object held, the name's first, `None` where
    /// unheld.
    #[cfg(all(test, unix))]
    pub(crate) fn held_ids(&self) -> Vec<Option<ObjectId>> {
        self.evidence()
            .map(|evidence| {
                evidence
                    .handle
                    .as_deref()
                    .map(|file| ObjectId::of(file).unwrap())
            })
            .collect()
    }

    /// The named object's evidence, then the target's if present.
    pub(crate) fn evidence(&self) -> impl Iterator<Item = &ExclusionEvidence> {
        std::iter::once(&self.named).chain(&self.target)
    }
}

/// A grant spelling's walk produces a trace for an allowance or exclusion evidence.
pub trait Walked: Sized {
    /// The spelling walked, as far as the disk goes.
    ///
    /// # Errors
    /// [`walk_lenient`]'s, or [`walk_excluded`]'s.
    fn walk(spelling: &LexicalPath) -> io::Result<Self>;

    /// The program at the entry `name` of `dir`, links followed; `None` where
    /// there is none.
    fn program(dir: &Dir, name: &EntryName) -> Option<Self>;

    /// Where an access to the spelling lands, for the refusals that judge it.
    fn followed(&self) -> &Trace;

    /// This walk, of a spelling that `entries` chose. An allowance forgets them:
    /// a git directory is allowed only if it claims the tree.
    fn chosen_by(self, _entries: &[RealPath]) -> Self {
        self
    }
}

impl Walked for Trace {
    fn walk(spelling: &LexicalPath) -> io::Result<Self> {
        walk_lenient(spelling, LeafMode::Follow)
    }

    fn program(dir: &Dir, name: &EntryName) -> Option<Self> {
        let found = dir.walk_on(name, LeafMode::Follow).ok()?;
        found.holds_program().then(|| found.trace().clone())
    }

    fn followed(&self) -> &Trace {
        self
    }
}

impl Walked for Excluded {
    fn walk(spelling: &LexicalPath) -> io::Result<Self> {
        walk_excluded(spelling)
    }

    fn program(dir: &Dir, name: &EntryName) -> Option<Self> {
        excluded_program(dir, name)
    }

    /// The link's target, else the object at the name.
    fn followed(&self) -> &Trace {
        self.target.as_ref().unwrap_or(&self.named).trace()
    }

    fn chosen_by(mut self, entries: &[RealPath]) -> Self {
        for held in std::iter::once(&mut self.named).chain(&mut self.target) {
            held.trace.passed_mut().extend_from_slice(entries);
        }
        self
    }
}
