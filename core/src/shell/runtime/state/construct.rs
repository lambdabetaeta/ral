//! The one session constructor.  A shell's state has three sources: the
//! binary ([`Runtime`]), the parent or nothing ([`Image`]), and the process
//! itself, made inside [`Shell::construct`].

use super::bindings::{BindingLease, BindingLedger};
use super::hooks::HookTable;
use super::{Context, DEFAULT_STACK_LIMIT, LocalState, SessionState, Shell};
use crate::authority::policy::{Baseline, GrantStack};
use crate::builtin::{BuiltinEntry, BuiltinTable, Set};
use crate::environ::EnvVars;
use crate::fact::{IoOperation, IoSubject, StandardStream};
use crate::io::terminal::TerminalState;
use crate::io::{Io, Source, SourceReader};
use crate::path::CwdPath;
use crate::process::{DurableRoot, Scope, TerminalLease};
use crate::shell::concurrency::{Cradle, Roster};
use crate::shell::grant::{GrantNarrower, SpawnGrant};
use crate::shell::runtime::handler::{HandlerFrame, HandlerStack};
use crate::shell::runtime::{Audit, Convention, Env, Error, ExitHints, Signature, Value};
use crate::source::SourceDb;
use crate::ty::Fixings;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// The process half of a session: what the binary supplies through the
/// installer.  Shared through its `Arc`s by every session an engine
/// constructs in process; a child engine derives its own.
#[derive(Clone)]
pub struct Runtime {
    pub(crate) sig: Arc<Signature>,
    pub(crate) builtins: BuiltinTable,
    /// The base handler layer the builtin table's argv half installs.
    pub(crate) base: Vec<BuiltinEntry>,
    pub(crate) library_docs: HashMap<String, String>,
    pub(crate) terminal: TerminalState,
    /// fd 0 as the process found it: `Terminal` at a tty, else a reader over
    /// one close-on-exec duplicate, `Empty` where fd 0 is closed.  Every
    /// run's inherited stdin is minted from it.
    stdin: Arc<Source>,
    /// Host system reads and boot-image protection, outside the grant stack.
    baseline: Baseline,
}

impl Runtime {
    /// No builtins, no prelude, no docs, over the baseline of this host.
    ///
    /// # Errors
    /// A system read that is malformed or whose walk fails, named: a host
    /// that cannot resolve its own baseline cannot run anything. Also fails
    /// if acquiring stdin fails for any reason other than closed stdin.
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
            base: Vec::new(),
            library_docs: HashMap::new(),
            terminal,
            stdin: Arc::new(stdin),
            baseline,
        }
    }

    /// A run's inherited stdin: the terminal, or a duplicate of fd 0's reader.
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

    /// Install `set`, then its natives into Σ and its argv half into `base`,
    /// unless it was already here.
    pub(crate) fn install_set(&mut self, set: &Set) {
        if self.builtins.install(set.clone()) {
            let (natives, base) = natives_and_base(set);
            Arc::make_mut(&mut self.sig).install_natives(natives);
            self.base.extend(base);
        }
    }

    pub fn install_library_docs(&mut self, entries: Vec<(String, String)>) {
        self.library_docs.extend(entries);
    }
}

/// fd 0 as a [`Source`], once, so `Terminal` means a terminal.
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
    // A detached process may have no standard handle. Do not borrow an invalid
    // sentinel as a live handle; classify it just like DuplicateHandle's refusal.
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

/// Freshly installed `entries` split by the manifest's two halves: a value
/// row is a native for Σ, an argv row a base handler.  Each row says which it
/// is ([`Convention`]); the one place either is populated.
pub(super) fn natives_and_base(
    entries: &[BuiltinEntry],
) -> (Vec<(String, Value)>, Vec<BuiltinEntry>) {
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
    let base = entries
        .iter()
        .filter(|entry| matches!(entry.decl.convention, Convention::Argv))
        .cloned()
        .collect();
    (natives, base)
}

/// Session policy: one type in memory and on the wire, so a term added here
/// reaches both seats or the build fails.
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
    /// A fresh session's: the compile-time stack cap, the ambient root as its
    /// ceiling, and nothing armed; the recipe arms what it wants.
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

    /// This session's, as it stands.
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

/// What only a console-owning session holds, beside its image.
pub(crate) struct Console {
    hooks: HookTable,
    terminal_lease: Option<TerminalLease>,
}

impl Console {
    /// An empty hook table, and the lease the terminal's startup foreground
    /// mints.
    fn minted(terminal: TerminalState) -> Self {
        Self {
            hooks: HookTable::default(),
            terminal_lease: TerminalLease::mint_at_startup(terminal.startup_foreground),
        }
    }
}

/// A session's own state: exactly what a child can inherit, and what a fresh
/// session starts from empty.
pub(crate) struct Image {
    pub(crate) env: Env,
    /// Handler frames only; the base layer is the runtime's.
    pub(crate) context: Context<Vec<HandlerFrame>>,
    pub(crate) sources: SourceDb,
    pub(crate) terms: Terms,
    pub(crate) fixings: Fixings,
}

impl Image {
    /// Empty scope at `cwd`, root grants, no sources, `Terms::fresh()`, no
    /// fixings.
    fn empty(cwd: CwdPath) -> Self {
        Self {
            env: Env::new(),
            context: Context {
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

impl Shell {
    /// The one session literal, written without `..`.  `console` is `Some` for
    /// a console-owning session and `None` otherwise.
    fn construct(runtime: Arc<Runtime>, image: Image, console: Option<Console>) -> Self {
        let Image {
            env,
            context,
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
        let (hooks, terminal_lease, console_stdin) = match console {
            Some(Console {
                hooks,
                terminal_lease,
            }) => (Some(hooks), terminal_lease, true),
            None => (None, None, false),
        };
        let durable = DurableRoot::new();
        let workers = Roster::default();
        if let Some(retention) = retention {
            workers.arm_retention(retention);
        }
        let mut bindings = BindingLedger::default();
        if let Some(lease) = lease {
            let baseline = env
                .all_bindings(&runtime.sig)
                .into_iter()
                .map(|(name, _)| name);
            bindings.arm(lease, baseline);
        }
        let anchor = Scope::clone(&durable.child());
        let cradle = Cradle::loose(Scope::clone(&durable));
        Self {
            env,
            context: context
                .map_handlers(|frames| HandlerStack::over(runtime.base.clone(), frames)),
            io: Io::default(),
            scope: anchor.clone(),
            session: SessionState {
                anchor,
                root: durable,
                sources,
                exit_hints: Arc::new(exit_hints),
                scratch,
                fixings: Arc::new(fixings),
                runtime,
                terminal_lease,
                console_stdin,
                ceiling_len,
                stack_limit,
                child_limits,
                hooks,
                workers,
                bindings,
            },
            local: LocalState {
                audit: Audit::default(),
                cradle,
                machine_depth: 0,
                interactive: false,
                stage: None,
            },
        }
    }

    /// This session's image and `grant`, every live handle written as its title.
    ///
    /// # Errors
    /// The cwd is not Unicode.
    pub fn marshal(&self, grant: &SpawnGrant) -> Result<crate::protocol::Marshalled, Error> {
        let image = Image {
            env: self.env.clone(),
            context: self
                .context
                .with_handlers(self.context.handlers.iter().cloned().collect::<Vec<_>>()),
            sources: self.session.sources.clone(),
            terms: Terms::of(self),
            fixings: self.session.fixings.snapshot(),
        };
        crate::marshal::write(image, grant)
    }

    /// A child on either seat: no recipe runs; the grant's layer is pushed last,
    /// frozen against the child's own cwd.
    ///
    /// # Errors
    /// The parent does not read back, or the grant's narrowing refuses it.
    pub(crate) fn child_of(
        runtime: Arc<Runtime>,
        parent: &crate::protocol::Marshalled,
        narrow: GrantNarrower,
    ) -> Result<Self, Error> {
        let (image, grant) = crate::marshal::read(&runtime, parent)?;
        let mut child = Self::construct(runtime, image, None);
        grant.narrow_onto(&mut child, narrow)?;
        Ok(child)
    }

    /// A parentless session over `runtime` at `cwd`: no env, no recipe.
    ///
    /// `console` lends inherited stdin, the hook table, and any startup
    /// foreground terminal lease; `false` withholds all three.
    ///
    /// The session faces no signals: its host forwards them as `Control`.
    pub fn fresh(runtime: Arc<Runtime>, cwd: CwdPath, console: bool) -> Self {
        let console = console.then(|| Console::minted(runtime.terminal));
        Self::construct(runtime, Image::empty(cwd), console)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fd0_caches_empty_only_for_closed_stdin() {
        #[cfg(unix)]
        let code = libc::EBADF;
        #[cfg(windows)]
        let code = windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE.cast_signed();

        let source = fd0(TerminalState::default(), || {
            Err(std::io::Error::from_raw_os_error(code))
        })
        .expect("closed stdin is empty");
        let runtime = Runtime::bare_on(Baseline::default(), TerminalState::default(), source);
        assert!(matches!(runtime.stdin(), Ok(Source::Empty)));
        assert!(matches!(runtime.stdin(), Ok(Source::Empty)));
    }

    #[test]
    fn fd0_preserves_acquisition_failures_instead_of_caching_eof() {
        #[cfg(unix)]
        let codes = [libc::EMFILE, libc::ENFILE, libc::EACCES, libc::EINTR];
        #[cfg(windows)]
        let codes = {
            use windows_sys::Win32::Foundation::{
                ERROR_ACCESS_DENIED, ERROR_NOT_ENOUGH_MEMORY, ERROR_TOO_MANY_OPEN_FILES,
            };
            [
                ERROR_TOO_MANY_OPEN_FILES.cast_signed(),
                ERROR_NOT_ENOUGH_MEMORY.cast_signed(),
                ERROR_ACCESS_DENIED.cast_signed(),
            ]
        };

        for code in codes {
            let error = fd0(TerminalState::default(), || {
                Err(std::io::Error::from_raw_os_error(code))
            })
            .err()
            .expect("an acquisition failure must prevent initialization");
            assert_eq!(error.raw_os_error(), Some(code));
        }
        let error = fd0(TerminalState::default(), || {
            Err(std::io::Error::other("stdin acquisition failed"))
        })
        .err()
        .expect("an unclassified error is not closed stdin");
        assert_eq!(error.to_string(), "stdin acquisition failed");
    }

    #[test]
    fn fd0_readers_preserve_input_after_acquisition() {
        use std::io::{Read, Seek, Write};

        let mut file = tempfile::tempfile().expect("stdin file");
        file.write_all(b"ab").expect("stdin bytes");
        file.rewind().expect("rewind stdin");
        let source = fd0(TerminalState::default(), || Ok(file)).expect("acquire stdin");
        let runtime = Runtime::bare_on(Baseline::default(), TerminalState::default(), source);
        for expected in *b"ab" {
            let Source::Reader(mut reader) = runtime.stdin().expect("inherit stdin") else {
                panic!("acquired stdin must stay a reader");
            };
            let mut byte = [0];
            reader.read_exact(&mut byte).expect("read stdin byte");
            assert_eq!(byte, [expected]);
        }
    }

    /// A run's inherited stdin is the terminal only at a tty; any other valid
    /// fd 0 is a reader, minted afresh per run.
    #[test]
    fn fd0_is_the_terminal_only_at_a_tty() {
        let at_tty = TerminalState {
            startup_stdin_tty: true,
            ..TerminalState::default()
        };
        assert!(matches!(
            fd0(at_tty, || panic!("terminal stdin is not duplicated")),
            Ok(Source::Terminal)
        ));
        let source = fd0(TerminalState::default(), tempfile::tempfile).expect("acquire stdin");
        let runtime = Runtime::bare_on(Baseline::default(), TerminalState::default(), source);
        assert!(matches!(runtime.stdin(), Ok(Source::Reader(_))));
        assert!(matches!(runtime.stdin(), Ok(Source::Reader(_))));
    }
}
