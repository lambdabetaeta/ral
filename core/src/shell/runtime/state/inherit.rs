//! In-process shell inheritance for workers, pipeline stages and REPL asides.

use super::bindings::BindingLedger;
use super::{Control, Dynamic, LocalState, Mooring, SessionState, Shell};
use crate::fact::{IoOperation, IoSubject};
use crate::io::{Io, Sink, Source, Streams};
use crate::process::{Membership, Scope, SessionScope};
use crate::shell::concurrency::{WorkerParent, WorkerRegistryHandle};
use crate::shell::runtime::{Audit, Error, ThreadMooring};
use std::sync::Arc;

struct InheritedState {
    root: SessionScope,
    /// Initial node for both the child's anchor and current scope.
    scope: Scope,
    workers: WorkerRegistryHandle,
    worker_parent: WorkerParent,
    child_io: ChildIo,
}

/// A child's streams and its place among the session's processes.
struct ChildIo {
    io: Io,
    console_stdin: bool,
    interactive: bool,
    stage: Option<Membership>,
}

impl Shell {
    /// Children start with fresh control state and no hooks or terminal lease.
    fn child(&self, holding: InheritedState) -> Self {
        let InheritedState {
            root,
            scope,
            workers,
            worker_parent,
            child_io:
                ChildIo {
                    io,
                    console_stdin,
                    interactive,
                    stage,
                },
        } = holding;
        Self {
            env: self.env.clone(),
            cwd: self.cwd.clone(),
            dynamic: Arc::new(Dynamic {
                ambient: Arc::clone(&self.dynamic.ambient),
                control: Control {
                    io: Arc::new(io),
                    site: self.dynamic.control.site.clone(),
                    scope: scope.clone(),
                    workers: worker_parent,
                },
            }),
            session: SessionState {
                root,
                anchor: scope,
                sources: self.session.sources.clone(),
                exit_hints: Arc::clone(&self.session.exit_hints),
                scratch: self.session.scratch.clone(),
                written_before: self.session.written_before.clone(),
                runtime: Arc::clone(&self.session.runtime),
                terminal_lease: None,
                console_stdin,
                ceiling_len: self.session.ceiling_len,
                stack_limit: self.session.stack_limit,
                child_limits: self.session.child_limits,
                hooks: None,
                workers,
                bindings: BindingLedger::default(),
                args: self.session.args.clone(),
            },
            local: LocalState {
                audit: Audit::default(),
                machine_depth: 0,
                interactive,
                stage,
            },
        }
    }

    /// Create an aside with a fresh, owned worker registry and the parent's
    /// session scope and anchor. Dropping the aside drains its own registry.
    /// Its runs are siblings of the parent's, so run-local interrupts stay local.
    pub(crate) fn join_session(&self) -> Self {
        let root = self.session.root.clone();
        let worker_parent = WorkerParent::loose(Scope::clone(&root));
        self.child(InheritedState {
            root,
            scope: self.session.anchor.clone(),
            workers: self.session.workers.fresh(),
            worker_parent,
            child_io: ChildIo {
                io: Io {
                    stdin: Source::Empty,
                    stdout: self.dynamic.control.io.stdout.clone(),
                    stderr: self.dynamic.control.io.stderr.clone(),
                },
                console_stdin: self.session.console_stdin,
                interactive: self.local.interactive,
                stage: self.local.stage.clone(),
            },
        })
    }

    /// A worker thread uses empty stdin and writes to `out`. Its externals
    /// start separate sessions.
    ///
    /// # Errors
    /// Returns `Err` if the OS refuses to start the thread.
    pub(crate) fn spawn_worker<F, R>(
        &self,
        mooring: ThreadMooring,
        out: Streams<Sink>,
        f: F,
    ) -> Result<std::thread::JoinHandle<R>, Error>
    where
        F: FnOnce(&Mooring, &mut Self) -> R + Send + 'static,
        R: Send + 'static,
    {
        let Streams { stdout, stderr } = out;
        let child_io = ChildIo {
            io: Io {
                stdin: Source::Empty,
                stdout,
                stderr,
            },
            console_stdin: false,
            interactive: false,
            stage: None,
        };
        self.spawn_thread(mooring, child_io, "worker", f)
    }

    /// A pipeline stage's thread, on `io`, its externals joining `membership`.
    ///
    /// # Errors
    /// Returns `Err` if the OS refuses to start the thread.
    pub(crate) fn spawn_stage<F, R>(
        &self,
        mooring: ThreadMooring,
        io: Io,
        membership: Membership,
        f: F,
    ) -> Result<std::thread::JoinHandle<R>, Error>
    where
        F: FnOnce(&Mooring, &mut Self) -> R + Send + 'static,
        R: Send + 'static,
    {
        let child_io = ChildIo {
            io,
            console_stdin: false,
            interactive: self.local.interactive,
            stage: Some(membership),
        };
        self.spawn_thread(mooring, child_io, "pipeline stage", f)
    }

    /// Thread children hold `Shared` registry handles. Dropping a `Shared`
    /// handle leaves workers running; dropping the `Owned` handle cancels and
    /// drains them.
    fn spawn_thread<F, R>(
        &self,
        mooring: ThreadMooring,
        child_io: ChildIo,
        kind: &str,
        f: F,
    ) -> Result<std::thread::JoinHandle<R>, Error>
    where
        F: FnOnce(&Mooring, &mut Self) -> R + Send + 'static,
        R: Send + 'static,
    {
        let child = self.child(InheritedState {
            root: self.session.root.clone(),
            scope: Scope::clone(&mooring.home),
            workers: self.session.workers.share(),
            worker_parent: self.dynamic.control.workers.clone(),
            child_io,
        });
        let live = self.session.workers.live_ticket();
        std::thread::Builder::new()
            .name(format!("ral {kind}"))
            .stack_size(8 << 20)
            .spawn(move || {
                // The live-thread ticket outlasts child and mooring teardown,
                // including during unwind.
                let result = {
                    let mooring = mooring.into_mooring();
                    let mut child = child;
                    f(&mooring, &mut child)
                };
                drop(live);
                result
            })
            .map_err(|e| Error::io(IoOperation::StartThread, IoSubject::Thread(kind.into()), &e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::runtime::{DefaultPolicy, HookName, HookSignature, block_over};
    use crate::test_helper::core_shell;

    fn thread_mooring() -> ThreadMooring {
        let mooring = Mooring::adrift();
        mooring.for_thread(mooring.home.clone(), None)
    }

    fn inherited() -> Streams<Sink> {
        Streams {
            stdout: Sink::Stdout,
            stderr: Sink::Stderr,
        }
    }

    /// Run `read` in a worker of `parent`.
    fn in_worker<T: Send + 'static>(
        parent: &Shell,
        read: impl FnOnce(&mut Shell) -> T + Send + 'static,
    ) -> T {
        let worker =
            parent.spawn_worker(thread_mooring(), inherited(), move |_, child| read(child));
        worker.expect("spawn_worker").join().expect("worker thread")
    }

    /// Hooks are session state: a worker and an aside each start without
    /// them, and with an `Empty` stdin, so neither can foreground whoever owns
    /// the terminal. A worker keeps the session's stack limit and sources.
    #[test]
    fn a_child_holds_no_hooks_and_reads_no_terminal() {
        fn holds(shell: &mut Shell) -> (bool, bool, usize) {
            let hooked = shell.has_hook(&HookName::session("prompt"));
            let empty = matches!(shell.dynamic.control.io.stdin, crate::io::Source::Empty);
            (hooked, empty, shell.stack_limit())
        }
        let mut parent = core_shell();
        parent.set_stack_limit(77);
        let body = block_over(&parent.env);
        let name = HookName::session("prompt");
        parent
            .register_hook(name, body, HookSignature::Block, DefaultPolicy::denied())
            .unwrap();
        assert!(holds(&mut parent).0);
        assert_eq!(holds(&mut parent.join_session()), (false, true, 77));
        assert_eq!(in_worker(&parent, holds), (false, true, 77));
    }

    /// A worker starts noninteractive and outside the parent's process group.
    /// A stage and an aside inherit the parent's interactivity.
    /// Unix alone: a Windows membership holds a live Job, not a label.
    #[cfg(unix)]
    #[test]
    fn a_worker_is_born_isolated_and_a_stage_joins_its_group() {
        fn place(child: &mut Shell) -> (bool, bool) {
            (child.local.interactive, child.local.stage.is_some())
        }
        let mut parent = core_shell();
        parent.set_interactive(true);
        let group = crate::process::Pgid::from_raw(1).expect("1 is positive");
        parent.local.stage = Some(Membership::new(group, parent.dynamic.control.scope.clone()));
        assert_eq!(in_worker(&parent, place), (false, false));
        let membership = Membership::new(group, parent.dynamic.control.scope.clone());
        let stage = parent
            .spawn_stage(thread_mooring(), Io::default(), membership, |_, child| {
                place(child)
            })
            .expect("spawn_stage");
        assert_eq!(stage.join().expect("stage thread"), (true, true));
        assert_eq!(place(&mut parent.join_session()), (true, true));
    }

    #[test]
    fn a_worker_reads_the_parents_sources() {
        let mut parent = core_shell();
        let origin = crate::source::SourceOrigin::named("worker.ral");
        let file = parent.install_script_context(&origin, "one\ntwo\nbad\n");
        let span = crate::source::Span::new(file, 8, 11);
        let line = in_worker(&parent, move |child| {
            child.sources().passage(span).map(|at| at.site().line)
        });
        assert_eq!(line, Some(3));
    }

    /// An aside is the same session for cancellation: its root and anchor are
    /// the session's, so its frames are siblings of the session's runs.
    #[test]
    fn an_aside_shares_the_session_root_and_anchor() {
        let parent = core_shell();
        let aside = parent.join_session();
        assert_eq!(aside.session.root.id(), parent.session.root.id());
        assert_eq!(aside.session.anchor.id(), parent.session.anchor.id());
        assert_eq!(aside.dynamic.control.scope.id(), parent.session.anchor.id());
    }

    /// A worker thread's ticket is dropped last, after the shell and the
    /// mooring it ran on, whether it returns or unwinds.
    #[test]
    fn a_live_ticket_outlives_its_workers_shell_and_mooring() {
        use crate::shell::runtime::EventSink;
        use std::sync::mpsc;

        /// Reports, as it is dropped, whether the ticket is still held.
        struct Probe(std::sync::Weak<()>, mpsc::Sender<bool>);
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.1.send(self.0.strong_count() > 1);
            }
        }
        impl EventSink for Probe {
            fn emit(&self, _: crate::shell::runtime::Surfaced, _: &crate::process::Scope) {}
        }

        for unwinds in [false, true] {
            let parent = core_shell();
            let ticket = Arc::downgrade(&parent.session.workers.live_ticket());
            let (tx, held) = mpsc::channel();
            let probe = || Probe(ticket.clone(), tx.clone());
            let mooring = Mooring::adrift();
            let mooring = mooring.for_thread(mooring.home.clone(), Some(Arc::new(probe())));
            let in_shell = probe();
            let worker = parent.spawn_worker(mooring, inherited(), move |_, child| {
                child.control_mut().io_mut().stdout = Sink::heard_by(move |_| {
                    let _ = &in_shell;
                });
                assert!(!unwinds, "a panic delivering the worker's end");
            });
            assert_eq!(worker.expect("spawn_worker").join().is_err(), unwinds);
            assert_eq!(
                held.try_iter().collect::<Vec<_>>(),
                [true, true],
                "{unwinds}"
            );
            assert!(parent.session.workers.is_drained());
        }
    }
}
