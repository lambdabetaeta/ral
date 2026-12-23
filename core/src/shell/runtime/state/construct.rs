//! Runtime installation and session construction.

use super::bindings::{BindingLease, BindingLedger};
use super::{DEFAULT_STACK_LIMIT, DynamicEnv, LocalState, SessionState, Shell};
use crate::authority::policy::{Baseline, GrantStack};
use crate::builtin::{BuiltinEntry, BuiltinTable, Set};
use crate::environ::EnvVars;
use crate::fact::{IoOperation, IoSubject, StandardStream};
use crate::io::terminal::TerminalState;
use crate::io::{Io, Source, SourceReader};
use crate::path::CwdPath;
use crate::process::{Scope, SessionScope, TerminalLease};
use crate::shell::concurrency::{WorkerParent, WorkerRegistryHandle};
use crate::shell::grant::{ProfileResolver, SpawnGrant};
use crate::shell::runtime::handler::{HandlerFrame, HandlerStack};
use crate::shell::runtime::{Audit, Convention, Env, Error, ExitHints, Signature, Value};
use crate::source::SourceDb;
use crate::ty::Fixings;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Process-local runtime shared by the engine's sessions.
#[derive(Clone)]
pub struct Runtime {
    pub(crate) sig: Arc<Signature>,
    pub(crate) builtins: BuiltinTable,
    argv_builtins: Vec<BuiltinEntry>,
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
            argv_builtins: Vec::new(),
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
            Source::Reader(r) => Source::Reader(r.try_clone()?),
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
            let (natives, argv_builtins) = split_builtins(set);
            Arc::make_mut(&mut self.sig).install_natives(natives);
            self.argv_builtins.extend(argv_builtins);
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
        Ok(file) => Ok(Source::Reader(SourceReader::file(file))),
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

/// Value builtins enter Σ; argv builtins enter the handler stack.
fn split_builtins(entries: &[BuiltinEntry]) -> (Vec<(String, Value)>, Vec<BuiltinEntry>) {
    let natives = entries
        .iter()
        .filter(|entry| matches!(entry.decl.convention, Convention::Value(_)))
        .map(|entry| {
            (
                entry.decl.name.clone().into_owned(),
                Value::builtin(Arc::new(entry.clone())),
            )
        })
        .collect();
    let argv_builtins = entries
        .iter()
        .filter(|entry| matches!(entry.decl.convention, Convention::Argv))
        .cloned()
        .collect();
    (natives, argv_builtins)
}

/// Session policy inherited across marshalling.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Terms {
    pub(crate) stack_limit: usize,
    pub(crate) child_limits: crate::process::ChildLimits,
    pub(crate) exit_hints: ExitHints,
    /// The spelling of the session's scratch directory, if its front end made
    /// one: what a `scratch` place anchors to.
    pub(crate) scratch: Option<String>,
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
            lease: shell.session.bindings.lease(),
            retention: shell.session.workers.retention(),
            ceiling_len: shell.session.ceiling_len,
        }
    }
}

/// Session state carried in a marshalled parent image.
pub(crate) struct Image {
    pub(crate) env: Env,
    /// Inherited handlers exclude argv builtins, which come from the runtime.
    pub(crate) dynamic_env: DynamicEnv<Vec<HandlerFrame>>,
    pub(crate) sources: SourceDb,
    pub(crate) terms: Terms,
    pub(crate) fixings: Fixings,
}

impl Image {
    fn empty(cwd: CwdPath) -> Self {
        Self {
            env: Env::new(),
            dynamic_env: DynamicEnv {
                env_overrides: EnvVars::default(),
                cwd,
                grants: GrantStack::root(),
                handlers: Vec::new(),
                args: Vec::new(),
            },
            sources: SourceDb::default(),
            terms: Terms::fresh(),
            fixings: Fixings::default(),
        }
    }
}

pub(super) fn visible_names<'a>(
    env: &'a Env,
    sig: &'a Signature,
) -> impl Iterator<Item = String> + 'a {
    let unshadowed = sig
        .prelude_names()
        .filter(move |name| env.binding(name).is_none());
    env.names()
        .map(AsRef::as_ref)
        .chain(unshadowed)
        .map(str::to_owned)
}

impl Shell {
    /// A console session gets a hook table, inherited stdin and any startup
    /// terminal lease.
    fn construct(runtime: Arc<Runtime>, image: Image, console: bool) -> Self {
        let Image {
            env,
            dynamic_env,
            sources,
            terms,
            fixings,
        } = image;
        let Terms {
            stack_limit,
            child_limits,
            exit_hints,
            scratch,
            lease,
            retention,
            ceiling_len,
        } = terms;
        let hooks = console.then(HashMap::new);
        let terminal_lease = TerminalLease::mint_at_startup(console, &runtime.terminal);
        let root = SessionScope::new();
        let workers = WorkerRegistryHandle::default();
        if let Some(retention) = retention {
            workers.arm_retention(retention);
        }
        let mut bindings = BindingLedger::default();
        if let Some(lease) = lease {
            bindings.arm(lease, visible_names(&env, &runtime.sig));
        }
        let anchor = Scope::clone(&root.child());
        let worker_parent = WorkerParent::loose(Scope::clone(&root));
        Self {
            env,
            dynamic_env: dynamic_env
                .map_handlers(|frames| HandlerStack::over(runtime.argv_builtins.clone(), frames)),
            io: Io::default(),
            scope: anchor.clone(),
            session: SessionState {
                anchor,
                root,
                sources,
                exit_hints: Arc::new(exit_hints),
                scratch,
                fixings: Arc::new(fixings),
                runtime,
                terminal_lease,
                console_stdin: console,
                ceiling_len,
                stack_limit,
                child_limits,
                hooks,
                workers,
                bindings,
            },
            local: LocalState {
                audit: Audit::default(),
                worker_parent,
                machine_depth: 0,
                interactive: false,
                stage: None,
            },
        }
    }

    /// Encode the session image and `grant`. A live handle crosses as its title.
    pub fn marshal(&self, grant: &SpawnGrant) -> crate::protocol::Marshalled {
        let image = Image {
            env: self.env.clone(),
            dynamic_env: self.dynamic_env.with_handlers(
                self.dynamic_env
                    .handlers
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            sources: self.session.sources.clone(),
            terms: Terms::of(self),
            fixings: self.session.fixings.snapshot(),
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
        resolve_profile: ProfileResolver,
    ) -> Result<Self, Error> {
        let (image, grant) = crate::marshal::read(&runtime, parent)?;
        let mut child = Self::construct(runtime, image, false);
        grant.push_onto(&mut child, resolve_profile)?;
        Ok(child)
    }

    /// Construct an empty session at `cwd`.
    ///
    /// `console` enables inherited stdin, the hook table and eligibility for a
    /// startup foreground terminal lease. The host forwards signals as `Control`.
    pub fn fresh(runtime: Arc<Runtime>, cwd: CwdPath, console: bool) -> Self {
        Self::construct(runtime, Image::empty(cwd), console)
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
