//! Child placement and terminal handoff.

use super::{Launch, Spawned, Unstarted};

use crate::process::group::Step;
use crate::process::{Group, LeaderGroup, Placement, Scope, TerminalGuard};

impl Launch {
    /// Spawn under the requested placement. A program takes the terminal it is
    /// lent before `execve`, so no key pressed once it runs is ral's. To a
    /// trampoline ral hands it over, after the startup report.
    #[allow(
        clippy::result_large_err,
        reason = "the request retains captured terminal state until the failed child is reaped"
    )]
    pub(crate) fn spawn(
        self,
        placement: Placement,
        scope: &Scope,
    ) -> Result<Spawned<Group>, Unstarted> {
        let step = match &placement {
            #[cfg(unix)]
            Placement::Tenant(snapshot) if self.launcher.is_none() => {
                Step::Foreground(snapshot.terminal())
            }
            _ => placement.step(),
        };
        self.born(
            &step,
            placement,
            scope,
            |placement, leader, _| match placement {
                #[cfg(unix)]
                Placement::Tenant(snapshot) if matches!(step, Step::Foreground(_)) => {
                    Ok((Group::Owns, snapshot.lent()))
                }
                placement => placement.land(leader),
            },
        )
    }

    /// A child leading a fresh group in ral's own session, which its
    /// unreaped child pins.
    pub(crate) fn spawn_leader(self, scope: &Scope) -> Result<Spawned<()>, Unstarted> {
        self.born(&Step::NewLeader, (), scope, |(), _, _| {
            Ok(((), TerminalGuard::default()))
        })
    }
}

impl Placement {
    #[allow(
        clippy::result_large_err,
        reason = "the request retains captured terminal state until the failed child is reaped"
    )]
    fn land(self, leader: LeaderGroup<'_>) -> Result<(Group, TerminalGuard), (Self, Unstarted)> {
        let group = match self {
            Self::Inherit => Group::Shares,
            Self::NewSession => Group::Owns,
            Self::Join(membership) => Group::Joins(membership),
            Self::Tenant(snapshot) => {
                return match snapshot.lend(leader) {
                    Ok(terminal) => Ok((Group::Owns, terminal)),
                    Err((snapshot, error)) => Err((
                        Self::Tenant(snapshot),
                        Unstarted::Refused(super::handover_refused(leader, &error)),
                    )),
                };
            }
        };
        Ok((group, TerminalGuard::default()))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::process::{Membership, SessionScope, StdioSpec};
    use std::io::{Read, Write};
    use std::sync::mpsc;
    use std::time::Duration;

    const CHILD: &str = "process::launch::landing::tests::landing_child";
    const WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn landing_child() {
        if std::env::var("RAL_LANDING_CHILD").as_deref() != Ok("1") {
            return;
        }
        std::io::stdout().write_all(b"!").unwrap();
        std::io::stdout().flush().unwrap();
        let mut release = [0];
        std::io::stdin().read_exact(&mut release).unwrap();
        assert_eq!(release, [b'G']);
    }

    fn launch() -> (Launch, os_pipe::PipeWriter) {
        let (reader, writer) = crate::process::cloexec_pipe().unwrap();
        let mut launch = Launch::new(std::env::current_exe().unwrap());
        launch
            .args(["--exact", CHILD, "--nocapture", "--test-threads=1"])
            .env("RAL_LANDING_CHILD", "1")
            .stdin(StdioSpec::from_owned(reader))
            .stdout(StdioSpec::Piped)
            .stderr(StdioSpec::Null);
        (launch, writer)
    }

    /// The child stays pinned through all assertions; its drop kills the
    /// group it leads through that pin, then the child, and reaps it.
    struct Pending<G> {
        spawned: Option<Spawned<G>>,
        leads: bool,
    }

    impl<G> Pending<G> {
        fn new(spawned: Spawned<G>, leads: bool) -> Self {
            Self {
                spawned: Some(spawned),
                leads,
            }
        }

        fn spawned(&mut self) -> &mut Spawned<G> {
            self.spawned.as_mut().expect("pending until dropped")
        }

        fn ready(&mut self) {
            let mut stdout = self.spawned().child.take_stdout().unwrap();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut byte = [0];
                while stdout.read_exact(&mut byte).is_ok() {
                    if byte == *b"!" {
                        tx.send(()).unwrap();
                        return;
                    }
                }
            });
            rx.recv_timeout(WAIT)
                .expect("the landed child must become ready");
        }
    }

    impl<G> Drop for Pending<G> {
        fn drop(&mut self) {
            let Some(Spawned { child, .. }) = self.spawned.take() else {
                return;
            };
            #[cfg(windows)]
            if let Some(job) = child.group().filter(|_| self.leads) {
                job.kill();
            }
            let (tx, _ended) = mpsc::channel();
            let watch = child.into_watch(tx, std::convert::identity);
            #[cfg(unix)]
            if self.leads {
                watch.leader_group().kill();
            }
            watch.kill();
            let _ = watch.reap();
        }
    }

    #[test]
    fn placement_lands_the_group_its_step_implies() {
        crate::test_helper::subprocess::isolated(
            "process::launch::landing::tests::placement_lands_the_group_its_step_implies",
            || {
                let scope = SessionScope::default().child();
                let (launch, mut leader_release) = launch();
                let mut leader = Pending::new(launch.spawn_leader(&scope).unwrap(), true);
                leader.ready();
                #[cfg(unix)]
                let joined = crate::process::Pgid::of_child(leader.spawned().child.id());
                #[cfg(windows)]
                let joined = leader
                    .spawned()
                    .child
                    .group()
                    .expect("a leader holds its Job");
                for placement in [
                    Placement::Inherit,
                    Placement::NewSession,
                    Placement::Join(Membership::new(joined, Scope::clone(&scope))),
                ] {
                    let leads = placement.step().leads();
                    let (launch, mut release) = self::launch();
                    let mut child = Pending::new(launch.spawn(placement, &scope).unwrap(), leads);
                    child.ready();
                    let spawned = child.spawned();
                    assert_eq!(matches!(spawned.group, Group::Owns), leads);
                    #[cfg(windows)]
                    assert_eq!(spawned.child.group().is_some(), leads);
                    #[cfg(unix)]
                    {
                        let pid = i32::try_from(spawned.child.id()).unwrap();
                        let expected = match &spawned.group {
                            Group::Shares => unsafe { libc::getpgrp() },
                            Group::Owns => pid,
                            Group::Joins(membership) => {
                                assert_eq!(*membership.group(), joined);
                                joined.as_raw()
                            }
                            #[cfg(target_os = "linux")]
                            Group::Wrapped(_) => {
                                panic!("a direct launch cannot have a wrapped payload group")
                            }
                        };
                        assert_eq!(unsafe { libc::getpgid(pid) }, expected);
                        let session = unsafe { libc::getsid(pid) };
                        assert_eq!(
                            session,
                            if leads {
                                pid
                            } else {
                                unsafe { libc::getsid(0) }
                            }
                        );
                    }
                    release.write_all(b"G").unwrap();
                }
                leader_release.write_all(b"G").unwrap();
            },
        );
    }

    #[test]
    fn spawn_leader_heads_a_group_in_ral_s_session() {
        crate::test_helper::subprocess::isolated(
            "process::launch::landing::tests::spawn_leader_heads_a_group_in_ral_s_session",
            || {
                let scope = SessionScope::default().child();
                let (launch, mut release) = launch();
                let mut child = Pending::new(launch.spawn_leader(&scope).unwrap(), true);
                child.ready();
                let spawned = child.spawned();
                #[cfg(unix)]
                {
                    let pid = i32::try_from(spawned.child.id()).unwrap();
                    assert_eq!(unsafe { libc::getpgid(pid) }, pid);
                    assert_eq!(unsafe { libc::getsid(pid) }, unsafe { libc::getsid(0) });
                }
                #[cfg(windows)]
                assert!(spawned.child.group().is_some(), "a leader holds its Job");
                assert_eq!(spawned.terminal.reported_cause(), None);
                release.write_all(b"G").unwrap();
            },
        );
    }
}
