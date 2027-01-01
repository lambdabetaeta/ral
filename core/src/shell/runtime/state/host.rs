//! Host operations on a session.

use super::bindings::BindingLease;
use super::{Mooring, Scratch, Shell};
use crate::authority::grant::freeze::{PathBase, anchored, position};
use crate::builtin::BuiltinEntry;
use crate::environ::EnvVars;
use crate::error::Error;
use crate::fact::{DecodeCause, IoOperation, IoSubject, unix_secs};
use crate::io::Sink;
use crate::io::terminal::TerminalState;
use crate::path::GrantSpelling;
use crate::process::{Scope, SessionScope, TargetGroup};
use crate::protocol::probe::{WorkerRow, WorkerState};
use crate::shell::concurrency::Sample;
use crate::shell::runtime::ExitHints;
use crate::shell::runtime::visible;
use crate::shell::runtime::{ReapNotice, WorkerEntry};
use crate::source::SourceDb;
use std::sync::Arc;

impl Shell {
    /// The texts that the session's spans name.
    pub fn sources(&self) -> &SourceDb {
        &self.session.sources
    }

    /// Clone the session cancellation scope. Cancellation reaches the active run
    /// at its poll points and also stops the session's workers.
    pub fn cancel_handle(&self) -> SessionScope {
        self.session.root.clone()
    }

    /// End with `scope` what this shell evaluates outside a run, which has its own.
    ///
    /// # Errors
    /// The thread that cuts a blocked call could not be started.
    pub fn held_to(mut self, scope: Scope) -> Result<Self, Error> {
        crate::io::start_watcher().map_err(|e| {
            let thread = IoSubject::Thread("ral-io-watch".into());
            Error::io(IoOperation::StartThread, thread, &e)
        })?;
        self.control_mut().scope = scope;
        Ok(self)
    }

    /// A cancel handle for a run the host has not started yet, to be passed back
    /// as [`Shell::run_under`]'s `under`.
    ///
    /// The run's first poll sees cancellation requested before dispatch.
    /// The handle descends from the session anchor, so session teardown reaches it.
    #[cfg(unix)]
    pub(crate) fn run_cancel_handle(&self) -> crate::process::ScopeNode {
        self.session.anchor.child()
    }

    pub fn exit_hints(&self) -> &ExitHints {
        &self.session.exit_hints
    }

    pub fn set_exit_hints(&mut self, hints: ExitHints) {
        self.session.exit_hints = Arc::new(hints);
    }

    /// The spelling of the directory the session's front end made for it,
    /// which a `scratch` place anchors to; `None` where it made none.
    pub fn scratch(&self) -> Option<&str> {
        self.session.scratch.as_ref().map(|s| s.spelled.as_str())
    }

    /// Set the grant's `scratch` base from the host's directory record at boot.
    /// Children inherit it independently of environment overlays.
    ///
    /// # Errors
    /// A path that is not absolute, or whose walk fails.
    pub fn set_scratch(&mut self, scratch: impl Into<String>) -> Result<(), Error> {
        let spelled = scratch.into();
        let real = position(anchored(PathBase::Scratch, GrantSpelling::new(&spelled))?.as_str())?;
        self.session.scratch = Some(Scratch { spelled, real });
        Ok(())
    }

    /// An earlier run may have written the folder that this session starts in, wherever the
    /// shell moves to since.
    ///
    /// # Errors
    /// A working folder whose walk fails.
    pub fn set_written_before(&mut self) -> Result<(), Error> {
        self.session.written_before = Some(position(self.cwd())?);
        Ok(())
    }

    /// Terminal state probed once at startup (isatty / ANSI / mode bits).
    pub fn terminal(&self) -> TerminalState {
        self.session.runtime.terminal
    }

    pub fn is_interactive(&self) -> bool {
        self.local.interactive
    }

    /// Mark the shell interactive — the REPL sets it at boot so external
    /// commands and prompts behave as a live session.
    pub fn set_interactive(&mut self, interactive: bool) {
        self.local.interactive = interactive;
    }

    /// Every installed builtin's name, for tab completion.
    pub fn builtin_names(&self) -> impl Iterator<Item = &str> {
        self.session.runtime.builtins.manifest().names()
    }

    pub fn lookup_builtin(&self, name: &str) -> Option<BuiltinEntry> {
        self.session.runtime.builtins.get(name)
    }

    /// Snapshot non-consumed workers in ID order, pruning consumed entries.
    pub fn workers(&self) -> Vec<WorkerEntry> {
        self.session.workers.snapshot()
    }

    /// Project a coherent worker snapshot without claiming it. Return `None`
    /// for a consumed entry.
    pub(crate) fn worker_row(&self, entry: &WorkerEntry) -> Option<WorkerRow> {
        let h = &entry.handle;
        let snap = h.snapshot(|c| c.done.clone());
        let (state, retention_left) = match snap.state {
            Sample::Running(()) => (WorkerState::Running, None),
            Sample::Stopping => (WorkerState::Stopping, None),
            Sample::Ready(done) => (
                WorkerState::Ready(done),
                self.session.workers.retention_left(entry.settled_epoch),
            ),
            Sample::Consumed => return None,
        };
        Some(WorkerRow {
            id: h.id().0,
            title: h.title().to_owned(),
            owner: entry.owner,
            state,
            started: unix_secs(h.started().wall),
            elapsed: snap.elapsed.into(),
            settled: snap.ended.map(|s| unix_secs(s.wall)),
            retention_left,
        })
    }

    pub fn worker_count(&self) -> usize {
        self.session.workers.count()
    }

    /// Drain notices for retention expiry.
    pub(crate) fn take_worker_reap_notices(&self) -> Vec<ReapNotice> {
        self.session.workers.take_reap_notices()
    }

    /// Enable expiry of eligible workers `retention` ral calls after a sweep
    /// first sees them settled. Expiry emits a
    /// [`ReapCause::Retention`](crate::fact::ReapCause::Retention)
    /// notice. Expiry is disabled by default.
    pub fn arm_worker_retention(&mut self, retention: u64) {
        self.session.workers.arm_retention(retention);
    }

    /// Shorten teardown's wait for workers that ignore cancellation.
    #[cfg(any(test, feature = "test-util"))]
    pub fn set_worker_drain_grace(&mut self, grace: std::time::Duration) {
        self.session.workers.set_drain_grace(grace);
    }

    /// Count distinct visible names without reading values or renewing leases.
    pub(crate) fn binding_count(&self) -> usize {
        visible(&self.env, self.sig()).count()
    }

    /// Names the binding-lease ledger tracks — non-baseline only, so a
    /// narrower read than [`Self::binding_count`], and `0` when unarmed.
    pub(crate) fn leased_binding_count(&self) -> usize {
        self.session.bindings.leased_count()
    }

    /// Arm the binding-lease ledger and seal the baseline: every name visible
    /// in the scope chain right now — prelude, agent library, rc bindings, host
    /// seed vars — becomes permanently exempt from expiry.  A re-arm discards
    /// the prior ledger and reseals; a host that never arms sees no expiry.
    pub fn arm_binding_lease(&mut self, lease: BindingLease) {
        let baseline = visible(&self.env, self.sig()).map(|(name, _)| name.to_owned());
        self.session.bindings.arm(lease, baseline.collect());
    }

    /// Gather group ownership and terminal authority once, before capture.
    /// A peer in ral's group would lose keys to ral, which reads them for a
    /// confined command.
    pub(crate) fn target_group<'a>(&'a self, mooring: &'a Mooring<'_>) -> TargetGroup<'a> {
        match &self.local.stage {
            Some(stage) => TargetGroup::Stage(stage.clone()),
            None => TargetGroup::Session {
                permit: mooring
                    .terminal_access
                    .reach(self.session.terminal_lease.as_ref(), &mooring.home)
                    .filter(|permit| {
                        permit.lends(
                            matches!(self.dynamic.control.io.stdout, Sink::Stdout)
                                && !self.confines(),
                        )
                    }),
                interactive: self.local.interactive,
            },
        }
    }

    /// The cap on evaluator frames.
    pub fn stack_limit(&self) -> usize {
        self.session.stack_limit
    }

    /// Set that ceiling — rc `recursion-limit:` and `--recursion-limit`.
    pub fn set_stack_limit(&mut self, n: usize) {
        self.session.stack_limit = n;
    }

    /// Set the soft resource ceilings for subsequently launched children.
    pub fn set_child_limits(&mut self, limits: crate::process::ChildLimits) {
        self.session.child_limits = limits;
    }

    /// The invocation positionals (`args`) a CLI host passes after
    /// the program path.
    pub fn set_args(&mut self, args: Vec<String>) {
        self.session.args = args;
    }

    /// The acting principal: `USER` from the dynamic env, with no host-env
    /// fallback, so it names nobody until a front end seeds it.
    pub fn principal(&self) -> Option<String> {
        self.dynamic.ambient.principal()
    }

    /// Set a session env-var override. Scoped overrides installed by
    /// `within [env: …]` are restored on exit.
    ///
    /// # Errors
    /// The pair cannot be bound.
    ///
    /// # Panics
    /// If a machine is running.
    pub fn set_env_var(
        &mut self,
        k: impl Into<String>,
        v: impl Into<String>,
    ) -> Result<(), DecodeCause> {
        self.session_ambient().set_env_var(k, v)
    }

    /// Merge `over` into the session's env-var overrides; its bindings win.
    ///
    /// # Panics
    /// If a machine is running.
    pub fn overlay_env(&mut self, over: &EnvVars) {
        self.session_ambient().overlay_env(over);
    }

    /// Read an env var through the dynamic overlay, falling back to the host
    /// process environment — the overlay-on-process rule `within [env: …]`
    /// obeys.  A host driving command completion reads `PATH` here.  A host
    /// variable that the grants do not give reads as unset.
    pub fn env_var(&self, name: &str) -> Option<String> {
        let env = self.env_overrides();
        let shown = env.get(name).is_some() || self.gives_env(name);
        shown.then(|| env.get_or_host(name)).flatten()
    }

    /// Whether the grants in force give the host's variable `name`.
    pub fn gives_env(&self, name: &str) -> bool {
        self.dynamic.ambient.grants.gives(name.as_ref())
    }

    /// The dynamic overlay itself, for an overlay-aware host helper.
    pub fn env_overrides(&self) -> &EnvVars {
        self.dynamic.ambient.env_overrides()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{TerminalAccess, TerminalLease};
    use crate::shell::runtime::{End, Owner, Value, WorkerId};

    /// A session launch borrows the terminal if the session holds a lease that
    /// lends and the run may use it, wherever its output goes unless ral writes to
    /// a pipe; a ral in the background and a stage's mooring never do, and a stage
    /// launches in its own group.
    #[test]
    fn target_group_gates_the_session_lease_and_preserves_stages() {
        use TerminalAccess::{Denied, Leased};
        let check = |terminal: std::fs::File| {
            let mut shell = crate::test_helper::core_shell();
            let lease = || TerminalLease::new(terminal.try_clone().unwrap());
            for (case, (lease, access, to_terminal, permitted)) in [
                (Some(lease()), Leased, true, true),
                (Some(lease()), Leased, false, true),
                (Some(lease()), Denied, true, false),
                (Some(lease().piped()), Leased, true, true),
                (Some(lease().piped()), Leased, false, false),
                (Some(lease().unlent()), Leased, true, false),
                (None, Leased, true, false),
            ]
            .into_iter()
            .enumerate()
            {
                shell.session.terminal_lease = lease;
                shell.control_mut().io_mut().stdout = if to_terminal {
                    Sink::Stdout
                } else {
                    crate::io::new_buffer().0
                };
                let mooring = Mooring {
                    terminal_access: access,
                    ..Mooring::adrift()
                };
                let node = SessionScope::default().child();
                let staged = mooring.for_thread(node, None).into_mooring();
                for interactive in [false, true] {
                    shell.local.interactive = interactive;
                    for (mooring, permitted) in [(&mooring, permitted), (&staged, false)] {
                        let TargetGroup::Session {
                            permit,
                            interactive: seen,
                            ..
                        } = shell.target_group(mooring)
                        else {
                            panic!("the session owns a launch outside a stage")
                        };
                        assert_eq!(
                            (permit.is_some(), seen),
                            (permitted, interactive),
                            "case {case}"
                        );
                    }
                }
            }
            // A Windows membership holds a live Job; the label stands in here.
            #[cfg(unix)]
            {
                let group = crate::process::Pgid::from_raw(1).expect("positive group");
                shell.session.terminal_lease = Some(lease());
                let membership =
                    crate::process::Membership::new(group, shell.dynamic.control.scope.clone());
                shell.local.stage = Some(membership);
                let mooring = Mooring {
                    terminal_access: Leased,
                    ..Mooring::adrift()
                };
                let owner = shell.target_group(&mooring);
                assert!(matches!(owner, TargetGroup::Stage(m) if *m.group() == group));

                shell.local.stage = None;
                let lent = |shell: &Shell| {
                    matches!(
                        shell.target_group(&mooring),
                        TargetGroup::Session {
                            permit: Some(_),
                            ..
                        }
                    )
                };
                assert!(lent(&shell));
                let mut sleep = crate::process::Launch::new("/bin/sleep");
                sleep.args(["30"]);
                let mut other = sleep
                    .spawn_leader(&SessionScope::default().child())
                    .expect("another group")
                    .child;
                let holder = other.leader_group().label().as_pid();
                rustix::termios::tcsetpgrp(&terminal, holder).unwrap();
                let lent = lent(&shell);
                other.leader_group().kill();
                other.reap().expect("reap the other group");
                assert!(!lent, "a ral in the background lent the terminal");
            }
        };
        #[cfg(unix)]
        crate::test_helper::terminal::isolated(
            "shell::runtime::state::host::tests::target_group_gates_the_session_lease_and_preserves_stages",
            crate::test_helper::terminal::Mode::Controlling,
            |pty| check(pty.slave().try_clone().unwrap()),
        );
        #[cfg(windows)]
        crate::isolated!(
            target_group_gates_the_session_lease_and_preserves_stages,
            || check(tempfile::tempfile().expect("a stand-in"))
        );
    }

    /// Only a ready worker's row counts down its retention, though a stamp
    /// stands on another; a consumed one has no row.
    #[test]
    fn a_worker_row_counts_down_only_once_ready() {
        let mut shell = crate::test_helper::core_shell();
        shell.arm_worker_retention(4);
        let (handle, permit) = crate::shell::concurrency::HandleInner::new(
            WorkerId(1),
            "w".into(),
            SessionScope::default().child(),
            crate::io::Streams::default(),
        );
        let entry = WorkerEntry {
            handle: handle.clone(),
            owner: Owner::Session,
            settled_epoch: Some(0),
        };
        let row = |shell: &Shell| {
            let row = shell.worker_row(&entry)?;
            Some((row.settled.is_some(), row.retention_left))
        };
        assert_eq!(row(&shell), Some((false, None)));
        let _ = permit.finish(End::Ok(Value::UNIT), crate::shell::runtime::Done::Ok(()));
        assert_eq!(row(&shell), Some((true, Some(4))));
        let _ = handle.claim_ready();
        assert_eq!(row(&shell), None);
    }
}
