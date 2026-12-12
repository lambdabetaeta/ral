//! Process-group placement and the capabilities that signal a group.
//!
//! A [`Pgid`] is a label: placement (`setpgid`, `tcsetpgrp`), diagnostics and
//! attribution. No number signals anything. A group signal borrows a
//! [`LeaderGroup`] from its leader's unreaped pin, or holds a [`GroupHandle`],
//! which carries the witness of the group's identity.
//!
//! `unix`, `pidfd` and `windows` exist only on their own platforms, so none
//! can be linked from this page. Windows has no pgid and no `kill(-pgid, …)`: a
//! group there is a Job Object and its member list, held by a `JobGroup`.

use std::marker::PhantomData;
use std::num::NonZeroI32;
use std::sync::Arc;

use super::PreparedTerminalLoan;
use super::cancel::{CancelCause, Scope};
#[cfg(unix)]
use super::outcome::Signal;
#[cfg(unix)]
use super::signal::KILL;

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
pub(crate) use windows::JobGroup;
#[cfg(windows)]
pub use windows::ReapStatus;
#[cfg(windows)]
pub(super) use windows::{
    PreparedGroup, prepare_group, prepared_job, register_prepared_group, set_active_process_limit,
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

/// A group signal borrowed from its leader's unreaped pin. Minted only by
/// `Watch::leader_group` and `ChildHandle::leader_group`; on Windows it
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
    /// `kill(-pgid, signal)`. Async-signal-safe. `ESRCH`, an emptied group, is
    /// the outcome every caller wanted, so failure is ignored.
    pub(crate) fn signal(self, signal: Signal) {
        unsafe {
            libc::kill(-self.leader.as_raw(), signal.number());
        }
    }

    pub(crate) fn kill(self) {
        self.signal(KILL);
    }
}

/// Authority to signal one process group, held with the witness of its identity.
/// Cloning shares the witness.
#[derive(Clone)]
pub(crate) struct GroupHandle(Identity);

#[derive(Clone)]
enum Identity {
    /// A group led by ral's child, pinned by its unreaped watch.
    #[cfg(unix)]
    Leader(Arc<super::Watch>),
    /// An envelope's payload group, held by a pidfd on its original leader.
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

    #[cfg(windows)]
    pub(crate) fn try_reap(&self) -> ReapStatus {
        self.as_job().try_reap()
    }

    #[cfg(windows)]
    fn as_job(&self) -> &JobGroup {
        let Identity::Job(job) = &self.0;
        job
    }
}

impl std::fmt::Debug for GroupHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match &self.0 {
            #[cfg(unix)]
            Identity::Leader(watch) => watch.leader_group().label(),
            #[cfg(target_os = "linux")]
            Identity::Payload(_) => return f.write_str("GroupHandle(payload)"),
            #[cfg(windows)]
            Identity::Job(job) => job.label(),
        };
        f.debug_tuple("GroupHandle").field(&label).finish()
    }
}

/// A launch's requested group placement and terminal responsibility.
///
/// Unix lowers the request into a [`Step`] applied in `pre_exec` before
/// `execve`; Windows maps it onto a Job Object at the launch boundary.
#[derive(Debug)]
pub(crate) enum Placement {
    /// Inherit the parent's pgid — no `setpgid` call.
    Inherit,
    /// Lead a fresh *session* (`setsid`): with no controlling terminal, the
    /// child cannot signal — through the shared tty or `tcgetpgrp` — whatever
    /// owns one. It still leads its own group, so a group signal still
    /// reaches the subtree. Used by a headless child, which never takes a
    /// terminal, and by `detach`'s intermediate.
    NewSession,
    /// Join a pipeline's group as a non-leader, under the stage scope its
    /// owner delivers for.
    Join(Membership),
    /// Lead a fresh group in ral's session, lent the terminal.
    Tenant(PreparedTerminalLoan),
}

impl Placement {
    /// What the child does before `execve`, without borrowing terminal state
    /// or cloning a membership's scope into the child.
    pub(super) fn step(&self) -> Step {
        match self {
            Self::Inherit => Step::Inherit,
            Self::Tenant(_) => Step::NewLeader,
            Self::NewSession => Step::NewSession,
            Self::Join(membership) => Step::Join(membership.group().to_owned()),
        }
    }
}

/// What a member holds of the group it joins: the label `setpgid` needs on
/// Unix, where members never signal; the Job on Windows, where joining needs it.
#[cfg(unix)]
pub(crate) type Joined = Pgid;
#[cfg(windows)]
pub(crate) type Joined = GroupHandle;

/// The placement operation applied at birth.
#[derive(Clone, Debug)]
pub(super) enum Step {
    Inherit,
    NewLeader,
    NewSession,
    Join(Joined),
}

impl Step {
    /// Whether a failed birth must kill the child's whole fresh group.
    pub(super) const fn leads(&self) -> bool {
        matches!(self, Self::NewLeader | Self::NewSession)
    }
}

/// A pipeline group joined, and the stage scope whose every cause the
/// group's owner delivers to the whole group.
#[derive(Clone, Debug)]
pub(crate) struct Membership {
    group: Joined,
    stage: Scope,
}

impl Membership {
    pub(crate) const fn new(group: Joined, stage: Scope) -> Self {
        Self { group, stage }
    }

    pub(crate) const fn group(&self) -> &Joined {
        &self.group
    }

    /// Only what struck beneath the stage is the member's own to open.
    pub(crate) fn owes(&self, cause: CancelCause) -> bool {
        self.stage.cause() < Some(cause)
    }
}

/// The process group a child or pipeline landed in, and so who signals it.
#[derive(Clone, Debug)]
pub(crate) enum Group {
    /// Its own, led by the child or the pipeline's anchor: signalled and
    /// killed whole through a handle the collector mints from that leader's
    /// watch.
    Owns,
    /// A confining envelope's payload's, which the envelope's session keeps
    /// apart from every group ral addresses: signalled and killed whole.  The
    /// envelope itself is nobody's to address.
    #[cfg(target_os = "linux")]
    Enveloped(GroupHandle),
    /// A pipeline's, whose owner delivers what the stage holds.
    Joins(Membership),
    /// ral's own: never signalled whole, so its children go by pid.
    Shares,
}

impl Group {
    /// An envelope's payload group, which no signal to another group reaches.
    pub(crate) const fn enveloped(&self) -> Option<&GroupHandle> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Enveloped(payload) => Some(payload),
            Self::Owns | Self::Joins(_) | Self::Shares => None,
        }
    }

    /// Whether this holder's own teardown must open: always for an owner; for
    /// a member, what its stage does not hold; in ral's own group, all but the
    /// interrupt, the tty's Ctrl-C having reached that group whole.
    pub(crate) fn owes(&self, cause: CancelCause) -> bool {
        match self {
            Self::Owns => true,
            #[cfg(target_os = "linux")]
            Self::Enveloped(_) => true,
            Self::Joins(m) => m.owes(cause),
            Self::Shares => cause != CancelCause::Interrupted,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::process::cancel::DurableRoot;
    use strum::VariantArray as _;

    fn membership(stage: &Scope) -> Membership {
        Membership::new(Pgid::from_raw(1).expect("1 is positive"), stage.clone())
    }

    #[test]
    fn a_member_owes_only_what_its_stage_does_not_hold() {
        let stage = DurableRoot::default().child();
        let member = membership(&stage);
        assert!(
            CancelCause::VARIANTS.iter().all(|&c| member.owes(c)),
            "an unstruck stage leaves every cause to the member"
        );

        stage.cancel(CancelCause::TimedOut);
        for cause in [
            CancelCause::ReaderGone,
            CancelCause::Interrupted,
            CancelCause::Cancelled,
            CancelCause::TimedOut,
        ] {
            assert!(!member.owes(cause), "{cause:?} is the owner's to deliver");
        }

        let own = stage.child();
        own.cancel(CancelCause::Terminated);
        let cause = own.cause().expect("struck");
        assert!(
            member.owes(cause),
            "a cause beyond the stage's is the member's"
        );
    }

    #[test]
    fn strike_order_does_not_change_what_a_member_owes() {
        let stage = DurableRoot::default().child();
        let own = stage.child();
        own.cancel(CancelCause::Terminated);
        stage.cancel(CancelCause::TimedOut);
        let member = membership(&stage);
        assert!(member.owes(CancelCause::Terminated));
        assert!(!member.owes(CancelCause::TimedOut));
    }
}
