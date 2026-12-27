//! External command lookup, admission, and launch.

use super::redirect::with_redirects;
use crate::authority::guard::{Denial, check_exec, check_exec_name};
use crate::authority::policy::{self, Admitted, Baseline, GrantStack};
use crate::authority::sandbox::{Confinement, Denials, Image, ProgramLaunch};
use crate::error::Error;
use crate::fact::{Failure, NotRunnable, PrepareStep, Reason, Unrunnable};
use crate::io::Source;
use crate::io::child::{Connection, Drains};
use crate::ir::{CommandName, Exec};
use crate::path::{self, Candidate, CwdPath, Kind, Unreached};
#[cfg(seccomp)]
use crate::process::jail::Identity;
use crate::process::launch::nul_free;
use crate::process::{
    CancelCause, Group, Ownership, Placement, Scope, Spawned, Unstarted, WaitOutcome,
};
use crate::shell::runtime::{
    Break, CommandOrigin, DynamicEnv, Mooring, Settled, Shell, Value, View,
};
use crate::source::Span;
use crate::syntax::Redirects;
use crate::ty::RefusedArg;
use crate::typecheck::builtins::{ArgvAdmits, Convention, Decl};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

#[cfg(seccomp)]
mod apt;
#[cfg(seccomp)]
pub(in crate::shell) use apt::apt;

#[cfg(unix)]
mod detach;
#[cfg(unix)]
pub(in crate::shell) use detach::detach;

/// An external command with its state at each launch phase.
#[derive(Debug)]
pub(crate) struct Command<S> {
    /// The name used in messages.
    pub(crate) shown: String,
    origin: Origin,
    state: S,
}

impl<S> Command<S> {
    pub(crate) fn state(&self) -> &S {
        &self.state
    }
}

// ── Lookup ──────────────────────────────────────────────────────────────

/// Lookup input captured at dispatch without filesystem access.
#[derive(Debug)]
pub(crate) enum Request {
    /// A tool built into ral.
    Tool(&'static str),
    /// A path, made absolute against the cwd.
    Path(PathBuf),
    /// A `~` path with no home directory.
    NoHome,
    /// A bare name with PATH and cwd captured at dispatch.
    Search { path: Option<String>, cwd: CwdPath },
}

impl Request {
    /// How the program this request looks up was named.
    fn origin(&self) -> Origin {
        match self {
            Self::Tool(_) | Self::Search { .. } => Origin::Bare,
            Self::Path(_) | Self::NoHome => Origin::Path,
        }
    }
}

/// The program found, or why none was.
pub(crate) type Lookup = Result<Admitted, LookupFailure>;

/// A found program and the arguments it is called with, as text.
pub(crate) type Call<'a> = (Admitted, Vec<Cow<'a, str>>);

/// Why lookup failed.
pub(crate) enum LookupFailure {
    Missing(Missing),
    /// A grant refused the program at `at`.
    Refused {
        at: String,
        denial: Box<Denial>,
        no_allowed_directory: bool,
    },
}

/// A program lookup failure reported after the run begins.
pub(crate) enum Missing {
    /// Nothing is there. On Windows, may suggest an extension, e.g. `.exe`.
    NotFound {
        suggested_extension: Option<&'static str>,
    },
    /// A `~` path with no home directory.
    NoHome,
    /// The path exists but is not runnable.
    NotRunnable(NotRunnable),
}

impl LookupFailure {
    const ABSENT: Self = Self::Missing(Missing::NotFound {
        suggested_extension: None,
    });

    /// Nothing is there.
    fn is_absent(&self) -> bool {
        matches!(self, Self::Missing(Missing::NotFound { .. }))
    }
}

impl From<Missing> for LookupFailure {
    fn from(missing: Missing) -> Self {
        Self::Missing(missing)
    }
}

impl Missing {
    /// A directory or non-executable file.
    pub(crate) fn names_no_program(&self) -> bool {
        matches!(
            self,
            Self::NotRunnable(NotRunnable {
                why: Unrunnable::Directory | Unrunnable::NotExecutable,
                ..
            })
        )
    }

    /// The error reporting this for the command `shown`.
    fn into_error(self, shown: &str) -> Error {
        match self {
            Self::NotFound {
                suggested_extension,
            } => Error::new(Reason::process(shown, Failure::NotFound)).with_hints(
                suggested_extension.map(|ext| format!("did you mean '{shown}.{ext}'?")),
            ),
            Self::NoHome => Error::new(Reason::process(shown, Failure::NotFound))
                .with_hint("no home directory is set"),
            Self::NotRunnable(details) => {
                Error::new(Reason::process(shown, Failure::NotRunnable(details)))
            }
        }
    }
}

impl Command<Request> {
    /// Record what to look up.
    pub(crate) fn from_name(name: &CommandName, dynamic_env: &DynamicEnv) -> Self {
        let (shown, state) = match name {
            CommandName::Bare(bare) => (
                bare.to_string(),
                crate::uutils::bundled_name(OsStr::new(bare.as_ref())).map_or_else(
                    || Request::Search {
                        path: dynamic_env.env_overrides().get_or_host("PATH"),
                        cwd: dynamic_env.cwd().clone(),
                    },
                    Request::Tool,
                ),
            ),
            CommandName::Path(path) => (
                path.clone(),
                Request::Path(dynamic_env.resolver().for_launch(path)),
            ),
            CommandName::Abbrev(path) => match path.base.dir(dynamic_env.env_overrides()) {
                Some(dir) => (
                    path.shown(&dir),
                    Request::Path(dynamic_env.resolver().for_launch(path.expand(&dir))),
                ),
                None => (path.to_literal(), Request::NoHome),
            },
        };
        Self {
            shown,
            origin: state.origin(),
            state,
        }
    }

    /// Find the program and check that the grants let it run. Reports
    /// nothing.
    pub(crate) fn lookup(self, grants: &GrantStack, baseline: &Baseline) -> Command<Lookup> {
        let Self {
            shown,
            origin,
            state,
        } = self;
        let state = match state {
            Request::Tool(tool) => {
                check_exec(grants, baseline, &shown, policy::Program::Tool(tool)).map_err(
                    |denial| LookupFailure::Refused {
                        at: shown.clone(),
                        denial,
                        no_allowed_directory: false,
                    },
                )
            }
            Request::Path(file) => lookup_path(&file, &shown, grants, baseline),
            Request::NoHome => Err(Missing::NoHome.into()),
            Request::Search { path, cwd } => {
                path::search(&shown, path.as_deref(), Some(&cwd), |file| {
                    try_file(file, Origin::Bare, &shown, grants, baseline)
                        .map_or_else(ControlFlow::Continue, ControlFlow::Break)
                })
                .map_err(search_error)
            }
        };
        Command {
            shown,
            origin,
            state,
        }
    }
}

/// How the user named a program.
#[derive(Debug, Clone, Copy)]
enum Origin {
    /// By a path.
    Path,
    /// By a bare name: a bundled tool, or a PATH search.
    Bare,
}

impl Origin {
    /// Report the written spelling for explicit paths and the found path
    /// for PATH lookups.
    fn found(self, shown: &str, arg0: &Path) -> String {
        match self {
            Self::Path => shown.to_owned(),
            Self::Bare => path::shown(arg0),
        }
    }

    /// The program `shown`, found at `arg0`, cannot run for `why`.
    fn not_runnable(self, shown: &str, arg0: &Path, why: Unrunnable) -> Missing {
        Missing::NotRunnable(NotRunnable {
            found: self.found(shown, arg0),
            why,
        })
    }

    /// Why a non-executable object of `kind` cannot run. `None` means
    /// treat it as missing: a PATH search skips anything that is not a file.
    fn unrunnable(self, kind: Option<Kind>) -> Option<Unrunnable> {
        match (self, kind?) {
            (_, Kind::File) => Some(Unrunnable::NotExecutable),
            (Self::Bare, _) => None,
            (Self::Path, Kind::Dir) => Some(Unrunnable::Directory),
            (Self::Path, _) => Some(Unrunnable::NotExecutable),
        }
    }
}

/// Look up a path the user typed. On Windows, if it is missing, suggest an
/// extension that would find it.
fn lookup_path(file: &Path, shown: &str, grants: &GrantStack, baseline: &Baseline) -> Lookup {
    let lookup = Candidate::walk(file).map_or(Err(LookupFailure::ABSENT), |file| {
        try_file(file, Origin::Path, shown, grants, baseline)
    });
    #[cfg(windows)]
    if lookup.as_ref().is_err_and(LookupFailure::is_absent) {
        let suggested_extension = path::with_exec_extensions(file).find_map(|(ext, file)| {
            try_file(file, Origin::Path, shown, grants, baseline)
                .is_ok()
                .then_some(ext)
        });
        return Err(Missing::NotFound {
            suggested_extension,
        }
        .into());
    }
    lookup
}

/// Check grants before using the walk result, so refusal does not reveal
/// whether the path exists.
fn try_file(
    file: Candidate,
    origin: Origin,
    shown: &str,
    grants: &GrantStack,
    baseline: &Baseline,
) -> Lookup {
    let Candidate { spelled, walked } = file;
    let at = path::shown(spelled.as_path());
    let located = match walked {
        Ok(located) => located,
        Err(Unreached { error, trace }) => {
            if let Some(trace) = trace {
                check_exec_name(grants, baseline, shown, spelled.as_path(), &trace).map_err(
                    |denial| LookupFailure::Refused {
                        at,
                        denial,
                        no_allowed_directory: false,
                    },
                )?;
            }
            return Err(match error.kind() {
                ErrorKind::NotFound | ErrorKind::NotADirectory => LookupFailure::ABSENT,
                _ => origin
                    .not_runnable(shown, spelled.as_path(), Unrunnable::from_io(&error))
                    .into(),
            });
        }
    };
    let admitted = check_exec(
        grants,
        baseline,
        shown,
        policy::Program::File {
            arg0: spelled.as_path().to_path_buf(),
            located: Box::new(located),
        },
    )
    .map_err(|denial| LookupFailure::Refused {
        at,
        denial,
        no_allowed_directory: false,
    })?;
    // Inspect executability after grant admission.
    if let policy::Program::File { arg0, located } = admitted.program()
        && !located.is_executable()
    {
        return Err(origin
            .unrunnable(located.trace().kind())
            .map_or(LookupFailure::ABSENT, |why| {
                origin.not_runnable(shown, arg0, why).into()
            }));
    }
    Ok(admitted)
}

/// Pick the first failure other than absence. If every candidate was absent
/// or lacked an allowance, add a no-allowed-directory hint to the refusal.
fn search_error(failures: Vec<LookupFailure>) -> LookupFailure {
    let nowhere = failures.iter().all(|failure| {
        failure.is_absent()
            || matches!(failure, LookupFailure::Refused { denial, .. } if denial.missing_allowance())
    });
    match failures.into_iter().find(|failure| !failure.is_absent()) {
        None => LookupFailure::ABSENT,
        Some(LookupFailure::Refused { at, denial, .. }) if nowhere => LookupFailure::Refused {
            at,
            denial,
            no_allowed_directory: true,
        },
        Some(failure) => failure,
    }
}

// ── Admission ───────────────────────────────────────────────────────────

impl Command<Request> {
    /// Look the program up and judge it. A refusal fails here; a missing
    /// program fails in `prepare`, within the command's record.
    pub(crate) fn judge(
        self,
        exec: &Exec,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Command<Result<Admitted, Error>>> {
        let offer = |e| offer_path_as_text(e, exec);
        let command = self.lookup(&shell.dynamic_env.grants, shell.baseline());
        let names_no_program = matches!(
            &command.state,
            Err(LookupFailure::Missing(missing)) if missing.names_no_program()
        );
        Ok(command
            .admit(mooring, shell)
            .map_err(|b| b.map_error(offer))?
            .map_lookup_error(|e| if names_no_program { offer(e) } else { e }))
    }
}

/// `e`, offering a path head given no arguments as text: it was most likely
/// meant as such.
fn offer_path_as_text(e: Error, exec: &Exec) -> Error {
    match exec.head.name() {
        path @ (CommandName::Path(_) | CommandName::Abbrev(_)) if exec.argv.is_empty() => e
            .with_hint(format!(
                "to use the path as text, write `#'{}'#`",
                path.written()
            )),
        _ => e,
    }
}

impl Command<Lookup> {
    /// Report a refusal at once.
    ///
    /// [`Command::called_with`] reports a missing program, once audit has started.
    pub(crate) fn admit(
        self,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Command<Result<Admitted, Error>>> {
        let Self {
            shown,
            origin,
            state,
        } = self;
        let state = match state {
            Ok(admitted) => Ok(admitted),
            Err(LookupFailure::Missing(missing)) => Err(missing.into_error(&shown)),
            Err(LookupFailure::Refused {
                denial,
                no_allowed_directory,
                ..
            }) => {
                let refusal = shell.exec_refused(*denial, mooring);
                return Err(if no_allowed_directory {
                    refusal.map_error(|error| {
                        error.with_hint(format!(
                            "'{shown}' is not in any PATH directory the grant allows; a link there is \
                             judged by where it leads, so a grant names that file: \
                             `` `absolute '/path/to/it' ``"
                        ))
                    })
                } else {
                    refusal
                });
            }
        };
        Ok(Command {
            shown,
            origin,
            state,
        })
    }
}

/// `Ok` iff the bare command `name` would launch here: bundled or found on
/// `PATH`, and admitted by the grants in force. Returns the error the run
/// would raise.
pub(crate) fn would_run(name: &str, mooring: &Mooring, shell: &mut Shell) -> Settled<()> {
    let command = Command::from_name(&CommandName::Bare(name.into()), &shell.dynamic_env)
        .lookup(&shell.dynamic_env.grants, shell.baseline())
        .admit(mooring, shell)?;
    command.state.map(drop)?;
    let overrides = shell.dynamic_env.env_overrides();
    let confined = shell.has_active_capabilities();
    let env = overrides.for_child(shell.dynamic_env.cwd(), confined);
    crate::process::launch::passable(&env).map_err(Break::from)
}

// ── Preparation ─────────────────────────────────────────────────────────

impl Command<Result<Admitted, Error>> {
    pub(crate) fn map_lookup_error(mut self, map: impl FnOnce(Error) -> Error) -> Self {
        self.state = self.state.map_err(map);
        self
    }

    /// Judge the call before any of its redirects opens a file: a missing
    /// program first, then a bad argument.
    pub(crate) fn called_with(self, args: &[Value]) -> Settled<Command<Call<'_>>> {
        let state = (self.state?, check_argv(&self.shown, args)?);
        Ok(Command {
            shown: self.shown,
            origin: self.origin,
            state,
        })
    }
}

impl Command<Call<'_>> {
    /// Build the launch, after the call's redirects: the confinement names the
    /// files that exist. `ownership` controls whether the session keeps the
    /// child. Cancellation is checked at start.
    pub(crate) fn prepare(self, ownership: Ownership, shell: &Shell) -> Settled<Prepared> {
        let Self {
            shown,
            origin,
            state: (admitted, args),
        } = self;
        let confinement = Confinement::of(&shell.dynamic_env.grants, shell.baseline(), &admitted);
        let interpreter = crate::authority::sandbox::interpreter_of(&admitted);
        let image = Image::from(admitted);
        let mut launch = confinement.launch(&image, &args, ownership, shell.dynamic_env.cwd())?;
        launch.launch_mut().situate(
            &shell
                .dynamic_env
                .env_overrides()
                .for_child(shell.dynamic_env.cwd(), shell.has_active_capabilities()),
        )?;
        #[cfg(unix)]
        launch
            .launch_mut()
            .limit_session(shell.session.child_limits);
        // Grant limits apply after session limits.
        if shell.has_active_capabilities() {
            launch.launch_mut().limit_resources()?;
        }
        #[cfg(seccomp)]
        confinement.apply_guest_jail(
            launch.launch_mut(),
            Identity::Work,
            ownership,
            shell.dynamic_env.grants.offline(),
            &shown,
            &args,
        )?;
        Ok(Prepared {
            launch,
            confinement,
            program: Program {
                shown,
                origin,
                image,
                interpreter,
            },
        })
    }
}

/// Check the base command's argument rules before opening redirects, even under a handler.
pub(crate) fn check_base_argv(base: &Decl, args: &[Value]) -> Result<(), Error> {
    let cmd = &*base.name;
    if matches!(base.convention, Convention::Argv(ArgvAdmits::Words)) {
        return check_argv(cmd, args).map(drop);
    }
    let Some(index) = args.iter().position(|arg| matches!(arg.view(), View::Unit)) else {
        return Ok(());
    };
    Err(Error::new(Reason::Invalid(Box::new(
        crate::fact::InvalidFailure::new(cmd.into(), crate::fact::InvalidCause::EchoUnit)
            .index(index.into()),
    ))))
}

/// Validate and convert argv, including shapes not known to the type checker.
pub(crate) fn check_argv<'a>(cmd: &str, args: &'a [Value]) -> Result<Vec<Cow<'a, str>>, Error> {
    args.iter()
        .enumerate()
        .map(|(index, arg)| {
            if let Some(refused) = arg.heads().first().copied().and_then(RefusedArg::of_head) {
                return Err(Error::new(Reason::Invalid(Box::new(
                    crate::fact::InvalidFailure::new(
                        cmd.into(),
                        crate::fact::InvalidCause::Argv {
                            found: arg.found(),
                            refused,
                        },
                    )
                    .index(index.into()),
                ))));
            }
            let text = match arg.view() {
                View::String(text) => Cow::Borrowed(text.as_ref()),
                _ => Cow::Owned(arg.to_string()),
            };
            nul_free(
                OsStr::new(text.as_ref()),
                PrepareStep::Argument((index + 1).into()),
            )?;
            Ok(text)
        })
        .collect()
}

// ── Starting ────────────────────────────────────────────────────────────

/// A launch, ready except for its streams.
pub(crate) struct Prepared {
    launch: ProgramLaunch,
    confinement: Confinement,
    program: Program,
}

impl Prepared {
    /// Run the command on the shell's streams and wait for it.
    pub(crate) fn run(self, mooring: &Mooring, shell: &Shell) -> Settled<Value> {
        if shell.is_interactive() {
            shell.terminal().set_title(&self.program.shown);
        }
        let placement = Placement::command(shell.group_owner(mooring));
        self.run_placed(placement, &shell.io.stdin, shell)
    }

    /// Run the command where `placement` says, with `stdin` for the shell's own.
    fn run_placed(self, placement: Placement, stdin: &Source, shell: &Shell) -> Settled<Value> {
        let io = Connection::new(
            stdin.offered(placement.input()),
            &shell.io.stdout,
            &shell.io.stderr,
        )
        .map_err(|e| self.connection_error(&e))?;
        self.start(io, placement, &shell.scope)
            .map_err(|failure| failure.settle(&shell.scope))?
            .collect(shell)
            .map(|()| Value::UNIT)
    }

    /// Connect the streams, start the output drains, then spawn. If a drain
    /// fails to start, no child is spawned. A failed start transfers its drains
    /// to the caller: owner teardown must precede their settlement.
    pub(crate) fn start(
        self,
        io: Connection,
        placement: Placement,
        scope: &Scope,
    ) -> Result<Started, StartFailure> {
        let Self {
            launch,
            confinement,
            program,
        } = self;
        let (launch, drains) = launch
            .connect(io, placement)
            .map_err(|e| Break::from(program.connection_error(&e)))?;
        let drains = drains.start(scope).map_err(|e| {
            Break::from(
                Error::io(
                    crate::fact::IoOperation::StartThread,
                    crate::fact::IoSubject::Thread("output drain".into()),
                    &e,
                )
                .with_context(format!("starting program '{}'", program.shown)),
            )
        })?;
        let begun = Denials::begin();
        let spawned = match launch.spawn(scope) {
            Ok(spawned) => spawned,
            Err(why) => {
                return Err(StartFailure {
                    reason: Box::new(program.unstarted(why, &confinement)),
                    drains,
                });
            }
        };
        let denials = confinement.denials(begun, &spawned);
        Ok(Started {
            shown: program.shown,
            spawned,
            denials,
            drains,
        })
    }

    pub(super) fn connection_error(&self, e: &std::io::Error) -> Error {
        self.program.connection_error(e)
    }
}

/// A running child, waiting to be collected.
#[must_use = "collect or register the started command so its child is reaped"]
pub(crate) struct Started {
    pub(crate) shown: String,
    pub(crate) spawned: Spawned<Group>,
    pub(crate) denials: Option<Denials>,
    pub(super) drains: Drains,
}

// ── Failure to start ────────────────────────────────────────────────────

/// A failed start still owns its output. The caller tears down any enclosing
/// owner before settling: a joined child's descendants may hold these pipes.
#[derive(Debug)]
#[must_use = "settle failed-start drains after owner teardown"]
pub(crate) struct StartFailure {
    pub(super) reason: Box<Break>,
    pub(super) drains: Drains,
}

impl From<Break> for StartFailure {
    fn from(reason: Break) -> Self {
        Self {
            reason: Box::new(reason),
            drains: Drains::default(),
        }
    }
}

impl StartFailure {
    pub(super) fn settle(self, scope: &Scope) -> Break {
        // The launch reaped its child; only the enclosing owner can pin the group.
        let _ = self.drains.join_under(scope, || {});
        *self.reason
    }
}

/// Program details retained for diagnostics after the launch is consumed.
struct Program {
    shown: String,
    origin: Origin,
    image: Image,
    /// The `#!` interpreter, read before the file handle was closed.
    interpreter: Option<PathBuf>,
}

impl Program {
    /// The error for streams that could not be connected to this command.
    fn connection_error(&self, e: &std::io::Error) -> Error {
        let step = PrepareStep::ProgramStreams(self.shown.clone());
        crate::process::launch::prepare_io(step, e)
    }

    /// Pass refusals and stops through; explain `execve` errors with confinement context.
    fn unstarted(&self, why: Unstarted, confinement: &Confinement) -> Break {
        match why {
            Unstarted::Refused(refusal) => refusal.into(),
            Unstarted::Stopped(stop) => stop.into(),
            Unstarted::Program(e) => self
                .exec_error(&e, || {
                    let interpreter = self.interpreter.as_deref()?;
                    confinement.interpreter_hint(interpreter)
                })
                .into(),
        }
    }

    /// The program location as named by lookup.
    fn found(&self) -> String {
        match &self.image {
            Image::File { arg0, .. } => self.origin.found(&self.shown, arg0),
            Image::Tool(_) => self.shown.clone(),
        }
    }

    /// Explain why `execve` of this program failed with `e`.
    ///
    /// A sandbox that hides the interpreter gives EACCES or ENOENT, so
    /// `hint` is only called for those. Otherwise, ENOENT for a file that
    /// still exists means its interpreter or loader is missing.
    fn exec_error(&self, e: &std::io::Error, hint: impl FnOnce() -> Option<String>) -> Error {
        use crate::site::{Silent, site};
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        let failed = |why| {
            let found = self.found();
            Error::new(Reason::process(
                &self.shown,
                Failure::not_runnable(found, why),
            ))
        };
        let denied = matches!(e.kind(), PermissionDenied | NotFound)
            .then(hint)
            .flatten();
        match (denied, e.kind(), &self.image) {
            (Some(hint), ..) => failed(Unrunnable::PermissionDenied).with_hint(hint),
            (None, NotFound, Image::File { real, .. })
                if site!(
                    Silent::SpawnedImageStat,
                    std::fs::symlink_metadata(real.as_path())
                )
                .is_ok() =>
            {
                failed(Unrunnable::MissingInterpreter(
                    self.interpreter.as_deref().map(crate::path::shown),
                ))
            }
            (None, NotFound, _) => Error::new(Reason::process(&self.shown, Failure::NotFound)),
            (None, ..) => failed(Unrunnable::from_io(e)),
        }
    }
}

// ── Ending ──────────────────────────────────────────────────────────────

/// Attribute a matching death to cancellation; attach sandbox-denial hints
/// to other failures.
///
/// A program writing the run's own output writes where ral cannot see, so its
/// failure after that output lost its reader is the closed-stdout stop.
pub(crate) fn ending(
    name: &str,
    outcome: WaitOutcome,
    cause: Option<CancelCause>,
    scope: &Scope,
    denials: Option<&Denials>,
    abandoned: bool,
) -> Settled<()> {
    if let Some(cause) = outcome.cancelled_by(cause) {
        return Err(Break::cancelled(cause, scope));
    }
    match outcome.failure() {
        None => Ok(()),
        Some(_) if abandoned => Err(Break::stopped(CancelCause::ReaderGone, None)),
        Some(failure) => Err(exit_error(name, failure, denials).into()),
    }
}

/// A confined failure can carry a denial hint, or resource-limit advice on macOS.
fn exit_error(name: &str, failure: Failure, denials: Option<&Denials>) -> Error {
    let hint = denials.and_then(|d| d.hint(&failure).or_else(|| fork_brake_hint(&failure)));
    Error::new(Reason::process(name, failure)).with_hints(hint)
}

fn fork_brake_hint(failure: &Failure) -> Option<String> {
    match *failure {
        Failure::Exited(code) => crate::process::limits::failure_hint(code),
        _ => None,
    }
}

// ── Running alone ───────────────────────────────────────────────────────

impl Command<Result<Admitted, Error>> {
    /// Run and collect an external under `redirects`, recording it in the
    /// command frame at `span`.
    pub(crate) fn run(
        self,
        args: &[Value],
        redirects: &Redirects<String>,
        span: Option<Span>,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Value> {
        let origin = CommandOrigin::External;
        self.with_record(args, origin, span, mooring, shell, |command, shell| {
            let call = command.called_with(args)?;
            with_redirects(redirects, span, mooring, shell, |shell| {
                call.prepare(Ownership::Kept, shell)?.run(mooring, shell)
            })
        })
    }
}

impl Shell {
    /// Run `^program args…` from the host without handlers, redirects, or a
    /// source span.
    ///
    /// # Errors
    /// Admission, argument, launch, child failure or cancellation.
    pub fn run_external(
        &mut self,
        program: &str,
        args: &[Value],
        mooring: &Mooring,
    ) -> Settled<Value> {
        Command::from_name(&CommandName::of(program), &self.dynamic_env)
            .lookup(&self.dynamic_env.grants, self.baseline())
            .admit(mooring, self)?
            .run(args, &Redirects::default(), None, mooring, self)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(super) mod tests;
