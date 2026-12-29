//! Process-group placement and the capabilities that signal a group.
//!
//! A [`Pgid`] labels a placement. Signalling requires a [`LeaderGroup`]
//! pinned by its unreaped child or a [`GroupHandle`] that owns the group's identity.

use std::marker::PhantomData;
use std::num::NonZeroI32;
use std::sync::Arc;

use super::cancel::{CancelCause, Scope};
#[cfg(unix)]
use super::outcome::Signal;
#[cfg(unix)]
use super::signal::KILL;
use super::{KeyWatcher, LoanSource, TerminalSnapshot};

#[cfg(target_os = "linux")]
pub(crate) mod pidfd;
#[cfg(unix)]
mod unix;
#[cfg(target_os = "linux")]
use pidfd::PayloadGroup;
#[cfg(unix)]
pub(crate) use unix::Survivor;
#[cfg(unix)]
pub(super) use unix::{SpawnError, spawn_detached_with_evidence, spawn_with_evidence};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{ConfinedJob, JobGroup};
#[cfg(windows)]
pub(super) use windows::{
    PreparedGroup, budget_job, prepare_group, prepared_job, register_prepared_group,
};

/// A process-group label: the leader's pid.
///
/// Positive by construction; "no pgid" is `Option<Pgid>`, never a sentinel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pgid(NonZeroI32);

impl Pgid {
    pub(crate) fn from_raw(raw: i32) -> Option<Self> {
        NonZeroI32::new(raw)
            .filter(|raw| raw.is_positive())
            .map(Self)
    }

    /// A spawned child's pid, which the kernel keeps positive and within `i32`.
    pub(crate) fn of_child(pid: u32) -> Self {
        i32::try_from(pid)
            .ok()
            .and_then(Self::from_raw)
            .expect("a child's pid is a positive i32")
    }

    pub(crate) const fn as_raw(self) -> i32 {
        self.0.get()
    }

    #[cfg(unix)]
    pub(crate) const fn as_pid(self) -> rustix::process::Pid {
        // SAFETY: every `Pgid` constructor admits only positive integers.
        unsafe { rustix::process::Pid::from_raw_unchecked(self.as_raw()) }
    }
}

impl std::fmt::Display for Pgid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A group signal tied to its leader's unreaped lifetime. On Windows it
/// carries the label alone.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LeaderGroup<'a> {
    leader: Pgid,
    _pin: PhantomData<&'a ()>,
}

impl<'a> LeaderGroup<'a> {
    /// `leader` must be the pid of the child `pin` keeps unreaped for `'a`.
    pub(in crate::process) const fn pinned<P: ?Sized>(leader: Pgid, _pin: &'a P) -> Self {
        Self {
            leader,
            _pin: PhantomData,
        }
    }

    pub(crate) const fn label(self) -> Pgid {
        self.leader
    }
}

#[cfg(unix)]
impl LeaderGroup<'_> {
    /// Send `kill(-pgid, signal)` and ignore errors. Async-signal-safe.
    pub(crate) fn signal(self, signal: Signal) {
        super::signal::send(-self.leader.as_raw(), signal);
    }

    pub(crate) fn kill(self) {
        self.signal(KILL);
    }
}

/// Clones share the resource that pins the process group's identity.
#[derive(Clone)]
pub(crate) struct GroupHandle(Identity);

#[derive(Clone)]
enum Identity {
    /// A group led by ral's child, pinned by its unreaped watch.
    #[cfg(unix)]
    Leader(Arc<super::Watch>),
    /// A wrapped payload group pinned by its original leader's pidfd.
    #[cfg(target_os = "linux")]
    Payload(Arc<PayloadGroup>),
    #[cfg(windows)]
    Job(Arc<JobGroup>),
}

impl GroupHandle {
    #[cfg(unix)]
    pub(crate) fn led_by(leader: Arc<super::Watch>) -> Self {
        Self(Identity::Leader(leader))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn payload(group: PayloadGroup) -> Self {
        Self(Identity::Payload(Arc::new(group)))
    }

    #[cfg(windows)]
    pub(crate) fn job(group: Arc<JobGroup>) -> Self {
        Self(Identity::Job(group))
    }

    /// Every member. `ESRCH`, an emptied group, is ignored.
    #[cfg(unix)]
    pub(crate) fn signal(&self, signal: Signal) {
        match &self.0 {
            Identity::Leader(watch) => watch.leader_group().signal(signal),
            #[cfg(target_os = "linux")]
            Identity::Payload(group) => group.signal(signal),
        }
    }

    /// The leader's pid, where ral knows it: not a wrapped payload's.
    #[cfg_attr(not(target_os = "linux"), allow(clippy::unnecessary_wraps))]
    pub(crate) fn label(&self) -> Option<Pgid> {
        match &self.0 {
            #[cfg(unix)]
            Identity::Leader(watch) => Some(watch.leader_group().label()),
            #[cfg(target_os = "linux")]
            Identity::Payload(_) => None,
            #[cfg(windows)]
            Identity::Job(job) => Some(job.label()),
        }
    }

    /// `CTRL_BREAK_EVENT` to every member.
    #[cfg(windows)]
    pub(crate) fn interrupt(&self) {
        self.as_job().interrupt();
    }

    /// `SIGKILL` every member; on Windows, terminate the Job. Idempotent.
    pub(crate) fn kill(&self) {
        #[cfg(unix)]
        self.signal(KILL);
        #[cfg(windows)]
        self.as_job().kill();
    }

    /// Whether every member, descendants included, exits within `wait`.
    #[cfg(windows)]
    pub(crate) fn drained_within(&self, wait: std::time::Duration) -> bool {
        self.as_job().drained_within(wait)
    }

    #[cfg(windows)]
    fn as_job(&self) -> &JobGroup {
        let Identity::Job(job) = &self.0;
        job
    }
}

impl std::fmt::Debug for GroupHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("GroupHandle").field(&self.label()).finish()
    }
}

/// A launch's requested group placement and terminal responsibility.
///
/// Unix lowers the request into a [`Step`] applied in `pre_exec` before
/// `execve`; Windows maps it onto a Job Object at the launch boundary.
#[derive(Debug)]
pub(crate) enum Placement {
    /// Inherit the parent's pgid — no `setpgid` call. Its keys are ral's too.
    Inherit(KeyWatcher),
    /// Lead a fresh session and process group with no controlling terminal.
    NewSession,
    /// Join a pipeline's group as a non-leader, under the stage scope its
    /// owner delivers for.
    Join(Membership),
    /// Lead a fresh group in ral's session, lent the terminal.
    Foreground(TerminalSnapshot),
}

impl Placement {
    #[cfg(test)]
    pub(crate) fn inherit() -> Self {
        let home = crate::process::SessionScope::default().child();
        Self::Inherit(KeyWatcher::sharing(home))
    }

    /// The loan that this placement makes a confined program, whose session is
    /// its own wherever it is placed.
    #[cfg(unix)]
    pub(crate) fn loan(self) -> Option<TerminalSnapshot> {
        match self {
            Self::Foreground(snapshot) => Some(snapshot),
            Self::Join(Membership {
                loan_source, group, ..
            }) => {
                // A shell may have taken the terminal from the group since.
                let held = |loan_source: &LoanSource| {
                    rustix::termios::tcgetpgrp(&loan_source.terminal.input)
                };
                let loan_source =
                    loan_source.filter(|loan_source| held(loan_source) == Ok(group.as_pid()));
                loan_source.map(LoanSource::capture)
            }
            Self::Inherit(_) | Self::NewSession => None,
        }
    }

    /// The child-side group placement step.
    pub(super) fn step(&self) -> Step {
        match self {
            Self::Inherit(_) => Step::Inherit,
            #[cfg(unix)]
            Self::Foreground(snapshot) => Step::Foreground(snapshot.terminal()),
            #[cfg(windows)]
            Self::Foreground(_) => Step::NewLeader,
            Self::NewSession => Step::NewSession,
            #[cfg(unix)]
            Self::Join(Membership {
                group,
                terminal_withheld: Some(terminal),
                ..
            }) => Step::JoinWithheld(*group, Arc::clone(terminal)),
            Self::Join(membership) => Step::Join(membership.group().to_owned()),
        }
    }
}

/// The group identifier for `setpgid`. On Windows, joining uses a Job handle.
#[cfg(unix)]
pub(crate) type Joined = Pgid;
#[cfg(windows)]
pub(crate) type Joined = GroupHandle;

/// The placement operation applied at birth.
#[derive(Clone, Debug)]
pub(super) enum Step {
    Inherit,
    NewLeader,
    /// Lead a fresh group and make it the terminal's foreground.
    #[cfg(unix)]
    Foreground(Arc<crate::io::terminal::ControllingTerminal>),
    NewSession,
    Join(Joined),
    /// Join, then give up the controlling terminal.
    #[cfg(unix)]
    JoinWithheld(Joined, Arc<crate::io::terminal::ControllingTerminal>),
}

impl Step {
    /// Whether a failed birth must kill the child's whole fresh group.
    pub(super) const fn leads(&self) -> bool {
        match self {
            Self::Inherit | Self::Join(_) => false,
            #[cfg(unix)]
            Self::JoinWithheld(..) => false,
            #[cfg(unix)]
            Self::Foreground(_) => true,
            Self::NewLeader | Self::NewSession => true,
        }
    }
}

/// A pipeline group joined, and the stage scope whose every cause the
/// group's owner delivers to the whole group.
#[derive(Clone, Debug)]
pub(crate) struct Membership {
    group: Joined,
    stage: Scope,
    /// The last stage's alone, and only where every stage is confined: a program
    /// in the group would lose its keys to it.
    loan_source: Option<LoanSource>,
    /// The terminal that every program of the group gives up: unlent, it
    /// would be stopped at its first read, resumed, and read again for ever.
    #[cfg(unix)]
    terminal_withheld: Option<Arc<crate::io::terminal::ControllingTerminal>>,
}

impl Membership {
    pub(crate) const fn new(group: Joined, stage: Scope) -> Self {
        Self {
            group,
            stage,
            loan_source: None,
            #[cfg(unix)]
            terminal_withheld: None,
        }
    }

    #[cfg(unix)]
    pub(crate) fn with_terminal_withheld(
        self,
        terminal_withheld: Option<Arc<crate::io::terminal::ControllingTerminal>>,
    ) -> Self {
        Self {
            terminal_withheld,
            ..self
        }
    }

    pub(crate) fn with_loan_source(self, loan_source: Option<LoanSource>) -> Self {
        Self {
            loan_source,
            ..self
        }
    }

    pub(crate) fn loan_source(&self) -> Option<LoanSource> {
        self.loan_source.clone()
    }

    pub(crate) const fn group(&self) -> &Joined {
        &self.group
    }

    /// The pipeline owner signals causes in force on the stage.
    pub(crate) fn must_signal(&self, cause: CancelCause) -> bool {
        self.stage.cause() < Some(cause)
    }
}

/// The process group a child or pipeline landed in, and so who signals it.
#[derive(Clone, Debug)]
pub(crate) enum Group {
    /// A fresh group signalled through the child or anchor's pinned identity.
    Owns,
    /// The payload's group, separate from ral's groups: in bwrap's session on
    /// a host or led by the guest's trampoline.
    #[cfg(target_os = "linux")]
    Wrapped(GroupHandle),
    /// A pipeline's, whose owner delivers what the stage holds.
    Joins(Membership),
    /// ral's own: never signalled whole, so its children go by pid.
    Shares,
}

impl Group {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) const fn wrapped_payload(&self) -> Option<&GroupHandle> {
        match self {
            Self::Wrapped(payload) => Some(payload),
            Self::Owns | Self::Joins(_) | Self::Shares => None,
        }
    }

    /// A terminal interrupt has already reached ral's own group.
    pub(crate) fn must_signal(&self, cause: CancelCause) -> bool {
        match self {
            Self::Owns => true,
            #[cfg(target_os = "linux")]
            Self::Wrapped(_) => true,
            Self::Joins(m) => m.must_signal(cause),
            Self::Shares => cause != CancelCause::Interrupted,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::process::cancel::SessionScope;
    use strum::VariantArray as _;

    fn membership(stage: &Scope) -> Membership {
        Membership::new(Pgid::from_raw(1).expect("1 is positive"), stage.clone())
    }

    #[test]
    fn a_member_signals_only_causes_stronger_than_its_stages_cause() {
        let stage = SessionScope::default().child();
        let member = membership(&stage);
        assert!(
            CancelCause::VARIANTS.iter().all(|&c| member.must_signal(c)),
            "an unstruck stage leaves every cause to the member"
        );

        stage.cancel(CancelCause::TimedOut);
        for cause in [
            CancelCause::ReaderGone,
            CancelCause::Interrupted,
            CancelCause::Cancelled,
            CancelCause::TimedOut,
        ] {
            assert!(
                !member.must_signal(cause),
                "{cause:?} is the owner's to deliver"
            );
        }

        let own = stage.child();
        own.cancel(CancelCause::Terminated);
        let cause = own.cause().expect("struck");
        assert!(
            member.must_signal(cause),
            "a cause beyond the stage's is the member's"
        );
    }
}
