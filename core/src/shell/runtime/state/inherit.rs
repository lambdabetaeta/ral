//! In-process shell inheritance for workers, pipeline stages and REPL asides.

use super::bindings::BindingLedger;
use super::{LocalState, Mooring, SessionState, Shell};
use crate::fact::{IoOperation, IoSubject};
use crate::io::{Io, Sink, Source, Streams};
use crate::process::{Membership, Scope, SessionScope};
use crate::shell::concurrency::{WorkerParent, WorkerRegistryHandle};
use crate::shell::runtime::{Audit, Error, ThreadMooring};
use std::sync::Arc;

struct Holding {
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
    fn child(&self, holding: Holding) -> Self {
        let Holding {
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
            dynamic_env: self.dynamic_env.clone(),
            io,
            scope: scope.clone(),
            session: SessionState {
                root,
                anchor: scope,
                sources: self.session.sources.fork(),
                exit_hints: Arc::clone(&self.session.exit_hints),
                scratch: self.session.scratch.clone(),
                fixings: Arc::clone(&self.session.fixings),
                runtime: Arc::clone(&self.session.runtime),
                terminal_lease: None,
                console_stdin,
                ceiling_len: self.session.ceiling_len,
                stack_limit: self.session.stack_limit,
                child_limits: self.session.child_limits,
                hooks: None,
                workers,
                bindings: BindingLedger::default(),
            },
            local: LocalState {
                audit: Audit::dispatched_from(self.local.audit.call_site().clone()),
                worker_parent,
                machine_depth: 0,
                interactive,
                stage,
            },
        }
    }

    /// Create an aside with a fresh, owned worker registry and the parent's
    /// session scope and anchor. Dropping the aside drains its own registry.
    /// Its runs are siblings of the parent's, so run-local interrupts stay local.
    pub fn join_session(&self) -> Self {
        let root = self.session.root.clone();
        let worker_parent = WorkerParent::loose(Scope::clone(&root));
        self.child(Holding {
            root,
            scope: self.session.anchor.clone(),
            workers: self.session.workers.fresh(),
            worker_parent,
            child_io: ChildIo {
                io: Io {
                    stdin: Source::Empty,
                    stdout: self.io.stdout.clone(),
                    stderr: self.io.stderr.clone(),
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
        let child = self.child(Holding {
            root: self.session.root.clone(),
            scope: Scope::clone(&mooring.home),
            workers: self.session.workers.share(),
            worker_parent: self.local.worker_parent.clone(),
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
    use crate::shell::runtime::state::DEFAULT_STACK_LIMIT;
    use crate::shell::runtime::{DefaultPolicy, HookName, HookSig, block_over};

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

    /// Hooks are session state: a worker, a stage and an aside each
    /// start without them, and with an `Empty` stdin, so none can foreground
    /// whoever owns the real terminal.
    #[test]
    fn a_child_holds_no_hooks_and_reads_no_terminal() {
        let mut parent = crate::test_helper::core_shell();
        let body = block_over(&parent.env);
        parent
            .register_hook(
                HookName::session("prompt"),
                body,
                HookSig::Block,
                DefaultPolicy::denied(),
            )
            .expect("register a hook");
        assert!(parent.has_hook(&HookName::session("prompt")));
        let aside = parent.join_session();
        assert!(!aside.has_hook(&HookName::session("prompt")));
        assert!(matches!(aside.io.stdin, crate::io::Source::Empty));
        let join = parent
            .spawn_worker(thread_mooring(), inherited(), |_, child| {
                (
                    child.has_hook(&HookName::session("prompt")),
                    matches!(child.io.stdin, crate::io::Source::Empty),
                )
            })
            .expect("spawn_worker");
        assert_eq!(join.join().expect("worker thread"), (false, true));
    }

    /// A worker starts noninteractive and outside the parent's process group.
    /// A stage and an aside inherit the parent's interactivity.
    /// Unix alone: a Windows membership holds a live Job, not a label.
    #[cfg(unix)]
    #[test]
    fn a_worker_is_born_isolated_and_a_stage_joins_its_group() {
        let mut parent = crate::test_helper::core_shell();
        parent.set_interactive(true);
        let group = crate::process::Pgid::from_raw(1).expect("1 is positive");
        parent.local.stage = Some(Membership::new(group, parent.scope.clone()));
        let place = |child: &Shell| (child.local.interactive, child.local.stage.is_some());

        let worker = parent
            .spawn_worker(thread_mooring(), inherited(), move |_, child| place(child))
            .expect("spawn_worker");
        assert_eq!(worker.join().expect("worker thread"), (false, false));

        let membership = Membership::new(group, parent.scope.clone());
        let stage = parent
            .spawn_stage(
                thread_mooring(),
                Io::default(),
                membership,
                move |_, child| place(child),
            )
            .expect("spawn_stage");
        assert_eq!(stage.join().expect("stage thread"), (true, true));

        assert_eq!(place(&parent.join_session()), (true, true));
    }

    /// An rc `recursion-limit:` key or a `--recursion-limit` flag configures
    /// the session as `session.stack_limit`, so a `spawn` / `par` / `watch`
    /// body must not silently fall back to the compile-time default.
    #[test]
    fn spawned_worker_inherits_the_stack_limit() {
        let mut parent = crate::test_helper::core_shell();
        parent.set_stack_limit(DEFAULT_STACK_LIMIT + 7);
        let join = parent
            .spawn_worker(thread_mooring(), inherited(), |_, child| {
                child.session.stack_limit
            })
            .expect("spawn_worker");

        let stack_limit = join.join().expect("worker thread");
        assert_eq!(stack_limit, DEFAULT_STACK_LIMIT + 7);
    }

    /// A worker inherits source text so diagnostics can resolve its spans.
    #[test]
    fn spawned_worker_renders_errors_against_the_parents_source() {
        let mut parent = crate::test_helper::core_shell();
        let file = parent.install_script_context(
            &crate::source::SourceOrigin::File(
                crate::source::SourceFile::new("worker.ral").expect("UTF-8"),
            ),
            "one\ntwo\nbad\n",
        );
        let span = crate::source::Span::new(file, 8, 11);
        let join = parent
            .spawn_worker(thread_mooring(), inherited(), move |_, child| {
                let mut error =
                    crate::shell::runtime::Error::new(crate::fact::Reason::raised("boom"));
                error.provenance = Some(crate::shell::runtime::Provenance::live("fail", span));
                error.render(&child.session.sources, None, child.exit_hints())
            })
            .expect("spawn_worker");

        let rendered = join.join().expect("worker thread");
        assert!(
            rendered.contains("worker.ral"),
            "the worker's error must resolve against the parent's source: {rendered}"
        );
    }

    /// An aside is the same session for cancellation: its root and anchor are
    /// the session's, so its frames are siblings of the session's runs.
    #[test]
    fn an_aside_shares_the_session_root_and_anchor() {
        let parent = crate::test_helper::core_shell();
        let aside = parent.join_session();
        assert_eq!(aside.session.root.id(), parent.session.root.id());
        assert_eq!(aside.session.anchor.id(), parent.session.anchor.id());
        assert_eq!(aside.scope.id(), parent.session.anchor.id());
    }

    /// The live-thread ticket must outlive both `child` and `mooring` teardown
    /// on normal return and when `f` unwinds (such as a completion-delivery panic).
    #[test]
    fn live_ticket_outlives_child_and_mooring_teardown_on_return_and_unwind() {
        use crate::data::FOValue;
        use crate::shell::runtime::EventSink;
        use crate::sync::LockExt as _;
        use std::sync::Mutex;
        use std::sync::mpsc::{self, Receiver, SyncSender};
        use std::time::Duration;

        struct Gate {
            entered: SyncSender<()>,
            release: Mutex<Receiver<()>>,
        }

        impl Gate {
            fn pair() -> (Arc<Self>, Receiver<()>, SyncSender<()>) {
                let (entered_tx, entered_rx) = mpsc::sync_channel(1);
                let (release_tx, release_rx) = mpsc::sync_channel(1);
                (
                    Arc::new(Self {
                        entered: entered_tx,
                        release: Mutex::new(release_rx),
                    }),
                    entered_rx,
                    release_tx,
                )
            }

            fn wait(&self) {
                let _ = self.entered.send(());
                let _ = self.release.lock_ignore_poison().recv();
            }
        }

        struct GatedDrop(Arc<Gate>);
        impl Drop for GatedDrop {
            fn drop(&mut self) {
                self.0.wait();
            }
        }

        struct GatedSurface(Arc<Gate>);
        impl EventSink for GatedSurface {
            fn emit(&self, _: FOValue) {}
        }
        impl Drop for GatedSurface {
            fn drop(&mut self) {
                self.0.wait();
            }
        }

        struct ReleaseOnDrop(Vec<SyncSender<()>>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                for tx in &self.0 {
                    let _ = tx.try_send(());
                }
            }
        }

        for should_panic in [false, true] {
            let parent = crate::test_helper::core_shell();
            let probe = parent.session.workers.live_ticket();
            // `parent` holds 1, `probe` holds 1 -> baseline strong_count is 2.
            let baseline = Arc::strong_count(&probe);

            let (child_gate, child_entered, child_release) = Gate::pair();
            let (mooring_gate, mooring_entered, mooring_release) = Gate::pair();
            let _guard = ReleaseOnDrop(vec![child_release.clone(), mooring_release.clone()]);

            let mooring = Mooring::adrift();
            let worker = mooring.for_thread(
                mooring.home.clone(),
                Some(Arc::new(GatedSurface(mooring_gate))),
            );

            let join = parent
                .spawn_worker(worker, inherited(), move |_, child| {
                    let on_drop = GatedDrop(child_gate);
                    child.io.stdout = Sink::Watch {
                        line: Arc::new(move |_| {
                            let _keep = &on_drop;
                        }),
                        pending: Vec::new(),
                    };
                    assert!(!should_panic, "simulated completion delivery panic");
                    42usize
                })
                .expect("spawn_worker");

            child_entered
                .recv_timeout(Duration::from_secs(2))
                .expect("child destructor must enter");
            assert!(
                Arc::strong_count(&probe) > baseline,
                "live ticket must still be held while child shell is dropping (panic={should_panic})"
            );
            child_release.send(()).expect("release child destructor");

            mooring_entered
                .recv_timeout(Duration::from_secs(2))
                .expect("mooring destructor must enter");
            assert!(
                Arc::strong_count(&probe) > baseline,
                "live ticket must still be held while mooring is dropping (panic={should_panic})"
            );
            mooring_release
                .send(())
                .expect("release mooring destructor");

            let res = join.join();
            assert_eq!(res.is_err(), should_panic);
            assert_eq!(
                Arc::strong_count(&probe),
                baseline,
                "live ticket must be released once thread exits (panic={should_panic})"
            );
        }
    }
}
