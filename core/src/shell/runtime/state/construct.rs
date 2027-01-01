//! Runtime installation and session construction.

use super::bindings::{BindingLease, BindingLedger};
use super::{
    Ambient, Context, Control, DEFAULT_STACK_LIMIT, Dynamic, Handlers, LocalState, Scratch,
    SessionState, Shell,
};
use crate::authority::policy::{Baseline, GrantStack};
use crate::builtin::{BuiltinEntry, BuiltinTable, Set};
use crate::environ::EnvVars;
use crate::error::Provenance;
use crate::fact::{IoOperation, IoSubject, StandardStream};
use crate::io::terminal::TerminalState;
use crate::io::{Source, SourceReader};
use crate::path::{CwdPath, RealPath};
use crate::process::{Scope, SessionScope, TerminalLease};
use crate::shell::concurrency::{WorkerParent, WorkerRegistryHandle};
use crate::shell::grant::{NamedProfile, SpawnGrant};
use crate::shell::runtime::visible;
use crate::shell::runtime::{Audit, Convention, Env, Error, ExitHints, Signature, Value};
use crate::source::{CallSite, SourceDb};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Process-local runtime shared by the engine's sessions.
#[derive(Clone)]
pub struct Runtime {
    pub(crate) sig: Arc<Signature>,
    pub(crate) builtins: BuiltinTable,
    pub(crate) library_docs: HashMap<String, String>,
    pub(crate) terminal: TerminalState,
    /// Startup stdin: `Terminal` at a tty, `Empty` if closed, otherwise a reader
    /// backed by a close-on-exec duplicate.
    stdin: Arc<Source>,
    /// Host system reads and boot-image protection, outside the grant stack.
    baseline: Baseline,
}

impl Runtime {
    /// Construct a runtime with empty builtin, prelude and documentation tables.
    ///
    /// # Errors
    /// Fails if the host baseline cannot be resolved or stdin cannot be acquired.
    /// Closed stdin is accepted as empty.
    pub fn bare(terminal: TerminalState) -> Result<Self, Error> {
        let baseline = Baseline::of_host()?;
        let stdin = fd0(terminal, dup_stdin).map_err(|e| {
            Error::io(
                IoOperation::Duplicate,
                IoSubject::Stream(StandardStream::Stdin),
                &e,
            )
        })?;
        Ok(Self::bare_on(baseline, terminal, stdin))
    }

    /// Assemble a bare runtime from a resolved baseline and acquired stdin.
    pub(crate) fn bare_on(baseline: Baseline, terminal: TerminalState, stdin: Source) -> Self {
        Self {
            sig: Arc::default(),
            builtins: BuiltinTable::default(),
            library_docs: HashMap::new(),
            terminal,
            stdin: Arc::new(stdin),
            baseline,
        }
    }

    /// A run's inherited stdin: terminal, empty, or a duplicate of the reader.
    ///
    /// # Errors
    /// Returns `Err` if duplicating the reader fails.
    pub(crate) fn stdin(&self) -> std::io::Result<Source> {
        Ok(match &*self.stdin {
            Source::Terminal => Source::Terminal,
            Source::Empty => Source::Empty,
            Source::Reader(r) => Source::Reader(Arc::new(r.try_clone()?)),
        })
    }

    /// Host facts supplied to every authority judgment.
    pub fn baseline(&self) -> &Baseline {
        &self.baseline
    }

    pub fn install_builtins(&mut self, entries: &'static [BuiltinEntry]) {
        self.install_set(&Set::Static(entries));
    }

    pub fn install_captured_builtins(&mut self, entries: &Arc<[BuiltinEntry]>) {
        self.install_set(&Set::Captured(Arc::clone(entries)));
    }

    pub(crate) fn install_set(&mut self, set: &Set) {
        if self.builtins.install(set.clone()) {
            let natives = set
                .iter()
                .filter(|entry| matches!(entry.decl.convention, Convention::Value(_)))
                .map(|entry| {
                    let name = entry.decl.name.clone().into_owned();
                    (name, Value::builtin(Arc::new(entry.clone())))
                });
            Arc::make_mut(&mut self.sig).install_natives(natives);
        }
    }

    pub fn install_library_docs(&mut self, entries: Vec<(String, String)>) {
        self.library_docs.extend(entries);
    }
}

/// Classify startup stdin; only a closed descriptor becomes `Empty`.
fn fd0(
    terminal: TerminalState,
    duplicate: impl FnOnce() -> std::io::Result<std::fs::File>,
) -> std::io::Result<Source> {
    if terminal.startup_stdin_tty {
        return Ok(Source::Terminal);
    }
    match duplicate() {
        Ok(file) => Ok(Source::Reader(Arc::new(SourceReader::file(file)))),
        Err(e) if closed_stdin(&e) => Ok(Source::Empty),
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn closed_stdin(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(libc::EBADF)
}

#[cfg(windows)]
fn closed_stdin(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE.cast_signed())
}

#[cfg(unix)]
fn dup_stdin() -> std::io::Result<std::fs::File> {
    use std::os::fd::AsFd;
    std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map(std::fs::File::from)
}

#[cfg(windows)]
fn dup_stdin() -> std::io::Result<std::fs::File> {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows_sys::Win32::Foundation::{ERROR_INVALID_HANDLE, INVALID_HANDLE_VALUE};

    let stdin = std::io::stdin();
    let handle = stdin.as_raw_handle();
    // Reject absent standard-handle sentinels before borrowing stdin.
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::from_raw_os_error(
            ERROR_INVALID_HANDLE.cast_signed(),
        ));
    }
    stdin
        .as_handle()
        .try_clone_to_owned()
        .map(std::fs::File::from)
}

/// Session policy inherited across marshalling.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Terms {
    pub(crate) stack_limit: usize,
    pub(crate) child_limits: crate::process::ChildLimits,
    pub(crate) exit_hints: ExitHints,
    /// The session's scratch directory, if its front end made one.
    #[serde(with = "crate::data::datum::as_datum")]
    pub(crate) scratch: Option<Scratch>,
    /// [`SessionState::written_before`].
    #[serde(with = "crate::data::datum::as_datum")]
    pub(crate) written_before: Option<RealPath>,
    pub(crate) lease: Option<BindingLease>,
    pub(crate) retention: Option<u64>,
    pub(crate) ceiling_len: usize,
}

impl Terms {
    fn fresh() -> Self {
        Self {
            stack_limit: DEFAULT_STACK_LIMIT,
            child_limits: crate::process::ChildLimits::default(),
            exit_hints: ExitHints::default(),
            scratch: None,
            written_before: None,
            lease: None,
            retention: None,
            ceiling_len: 1,
        }
    }

    pub(super) fn of(shell: &Shell) -> Self {
        Self {
            stack_limit: shell.session.stack_limit,
            child_limits: shell.session.child_limits,
            exit_hints: ExitHints::clone(&shell.session.exit_hints),
            scratch: shell.session.scratch.clone(),
            written_before: shell.session.written_before.clone(),
            lease: shell.session.bindings.lease(),
            retention: shell.session.workers.retention(),
            ceiling_len: shell.session.ceiling_len,
        }
    }
}

/// Session state carried in a marshalled parent image.
pub(crate) struct SessionImage {
    pub(crate) env: Env,
    pub(crate) context: Context,
    pub(crate) handlers: Handlers,
    pub(crate) sources: SourceDb,
    pub(crate) terms: Terms,
}

impl SessionImage {
    fn empty(cwd: CwdPath) -> Self {
        Self {
            env: Env::new(),
            context: Context {
                env_overrides: EnvVars::default(),
                cwd,
                grants: GrantStack::root(),
                args: Vec::new(),
            },
            handlers: Handlers::new(),
            sources: SourceDb::default(),
            terms: Terms::fresh(),
        }
    }
}

impl Shell {
    /// A console session gets a hook table, inherited stdin and any startup
    /// terminal lease.
    fn construct(
        runtime: Arc<Runtime>,
        image: SessionImage,
        console: bool,
        root: SessionScope,
    ) -> Self {
        let SessionImage {
            env,
            context,
            handlers,
            sources,
            terms,
        } = image;
        let Context {
            env_overrides,
            cwd,
            grants,
            args,
        } = context;
        let Terms {
            stack_limit,
            child_limits,
            exit_hints,
            scratch,
            written_before,
            lease,
            retention,
            ceiling_len,
        } = terms;
        let hooks = console.then(HashMap::new);
        let terminal_lease = TerminalLease::mint_at_startup(console, &runtime.terminal);
        let workers = WorkerRegistryHandle::default();
        if let Some(retention) = retention {
            workers.arm_retention(retention);
        }
        let mut bindings = BindingLedger::default();
        if let Some(lease) = lease {
            let names = visible(&env, &runtime.sig).map(|(name, _)| name.to_owned());
            bindings.arm(lease, names.collect());
        }
        let anchor = Scope::clone(&root.child());
        let worker_parent = WorkerParent::loose(Scope::clone(&root));
        Self {
            env,
            cwd,
            dynamic: Arc::new(Dynamic {
                ambient: Arc::new(Ambient {
                    env_overrides,
                    grants,
                    handlers,
                }),
                control: Control {
                    io: Arc::default(),
                    site: Provenance::resolved(
                        "session",
                        CallSite {
                            script: "<session>".into(),
                            line: 1,
                            col: 1,
                        },
                    ),
                    scope: anchor.clone(),
                    workers: worker_parent,
                },
            }),
            session: SessionState {
                anchor,
                root,
                sources,
                exit_hints: Arc::new(exit_hints),
                scratch,
                written_before,
                runtime,
                terminal_lease,
                console_stdin: console,
                ceiling_len,
                stack_limit,
                child_limits,
                hooks,
                workers,
                bindings,
                args,
            },
            local: LocalState {
                audit: Audit::default(),
                machine_depth: 0,
                interactive: false,
                stage: None,
            },
        }
    }

    /// Encode the session image and `grant`. A live handle crosses as its title.
    pub fn marshal(&self, grant: &SpawnGrant) -> crate::protocol::Marshalled {
        let image = SessionImage {
            env: self.env.clone(),
            context: Context {
                env_overrides: self.dynamic.ambient.env_overrides.clone(),
                cwd: self.cwd.clone(),
                grants: self.dynamic.ambient.grants.clone(),
                args: self.session.args.clone(),
            },
            handlers: self.dynamic.ambient.handlers.clone(),
            sources: self.session.sources.clone(),
            terms: Terms::of(self),
        };
        crate::marshal::write(image, grant)
    }

    /// The child's grant is resolved at its inherited cwd, then pushed last.
    ///
    /// # Errors
    /// The parent image cannot be decoded or the child's grant cannot be resolved.
    pub(crate) fn child_of(
        runtime: Arc<Runtime>,
        parent: &crate::protocol::Marshalled,
        named_profile: NamedProfile,
        root: SessionScope,
    ) -> Result<Self, Error> {
        let (image, grant) = crate::marshal::read(&runtime, parent)?;
        let mut child = Self::construct(runtime, image, false, root);
        grant.push_onto(&mut child, named_profile)?;
        Ok(child)
    }

    /// Construct an empty session at `cwd`.
    ///
    /// `console` enables inherited stdin, the hook table and eligibility for a
    /// startup foreground terminal lease.
    pub fn fresh(runtime: Arc<Runtime>, cwd: CwdPath, console: bool) -> Self {
        Self::fresh_under(runtime, cwd, console, SessionScope::default())
    }

    /// [`Self::fresh`], its runs and workers under `root`.
    pub(crate) fn fresh_under(
        runtime: Arc<Runtime>,
        cwd: CwdPath,
        console: bool,
        root: SessionScope,
    ) -> Self {
        Self::construct(runtime, SessionImage::empty(cwd), console, root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Seek as _, Write as _};

    fn os_error(code: i32) -> std::io::Error {
        std::io::Error::from_raw_os_error(code)
    }

    fn runtime(source: Source) -> Runtime {
        Runtime::bare_on(Baseline::default(), TerminalState::default(), source)
    }

    /// A run inherits the terminal only at a tty, nothing if fd 0 was closed,
    /// and else a reader minted afresh per run over one offset.
    #[test]
    fn fd0_is_the_terminal_nothing_or_a_reader() {
        let at_tty = TerminalState {
            startup_stdin_tty: true,
            ..TerminalState::default()
        };
        let terminal = fd0(at_tty, || panic!("terminal stdin is not duplicated"));
        assert!(matches!(terminal, Ok(Source::Terminal)));

        #[cfg(unix)]
        let closed = libc::EBADF;
        #[cfg(windows)]
        let closed = windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE.cast_signed();
        let empty = fd0(TerminalState::default(), || Err(os_error(closed))).unwrap();
        assert!(matches!(runtime(empty).stdin(), Ok(Source::Empty)));

        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"ab").unwrap();
        file.rewind().unwrap();
        let runtime = runtime(fd0(TerminalState::default(), || Ok(file)).unwrap());
        for expected in *b"ab" {
            let Source::Reader(reader) = runtime.stdin().unwrap() else {
                panic!("acquired stdin stays a reader")
            };
            let scope = crate::process::SessionScope::default().child();
            let reader = std::sync::Arc::into_inner(reader).expect("a fresh duplicate");
            let mut reader = reader.interruptible(crate::process::Scope::clone(&scope));
            let mut byte = [0];
            reader.read_exact(&mut byte).unwrap();
            assert_eq!(byte, [expected]);
        }
    }

    #[test]
    fn fd0_keeps_a_failure_to_acquire_it_instead_of_reading_eof() {
        #[cfg(unix)]
        let codes = [libc::EMFILE, libc::EACCES];
        #[cfg(windows)]
        let codes = {
            use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_TOO_MANY_OPEN_FILES};
            [ERROR_TOO_MANY_OPEN_FILES, ERROR_ACCESS_DENIED].map(u32::cast_signed)
        };
        for code in codes {
            let error = fd0(TerminalState::default(), || Err(os_error(code))).err();
            assert_eq!(error.and_then(|e| e.raw_os_error()), Some(code));
        }
    }
}
