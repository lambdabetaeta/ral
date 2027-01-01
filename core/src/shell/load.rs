//! Check-time module linking, and the host's session and closed-unit entry points.

pub mod profile;

use crate::compile::{CompileError, UseRefusal, compile_and_typecheck};
use crate::diagnostic::{Rejection, unquoted_line};
use crate::elaborator::UsePath;
use crate::error::under_context;
use crate::fact::{Denial, InvalidCause, IoOperation, IoSubject, Reason};
use crate::ir::{Module, Node, Toplevel};
use crate::path::{CwdPath, LeafMode, Located, Reading, walk_lenient};
use crate::process::Scope;
use crate::shell::evaluator::machine::NESTED_MACHINE_LIMIT;
use crate::shell::evaluator::{Mode, PhraseRun, run_phrases};
use crate::shell::runtime::{
    Break, Env, Error, ExitHints, Mooring, Runtime, Settled, Shell, Value, final_poll,
};
use crate::source::{FileId, Source, SourceFile, SourceOrigin, Span};
use crate::typecheck::{SessionSchemes, Table, Unit};
use std::borrow::Cow;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

/// Each `use` runs on a machine nested in its importer's, and the run has one.
const MAX_SOURCE_DEPTH: usize = NESTED_MACHINE_LIMIT - 1;

/// Why loading a source unit failed: either it did not compile (carrying its
/// full [`Rejection`]), or evaluating it failed or escaped.
#[derive(Debug, Clone)]
pub enum LoadError {
    Compile {
        context: Option<String>,
        rejection: Box<Rejection>,
    },
    Run(Break),
}

const _: () = assert!(
    std::mem::size_of::<LoadError>() < 128,
    "LoadError must stay under clippy's result_large_err threshold"
);

impl From<Break> for LoadError {
    fn from(b: Break) -> Self {
        Self::Run(b)
    }
}

impl From<Error> for LoadError {
    fn from(e: Error) -> Self {
        Self::Run(Break::Error(e))
    }
}

impl LoadError {
    /// Prepend `ctx` to this load failure's context chain; escapes pass through.
    pub fn with_context(self, ctx: impl fmt::Display) -> Self {
        match self {
            Self::Compile { context, rejection } => Self::Compile {
                context: Some(match context {
                    Some(inner) => format!("{ctx}: {inner}"),
                    None => ctx.to_string(),
                }),
                rejection,
            },
            Self::Run(b) => Self::Run(b.map_error(|e| e.with_context(ctx))),
        }
    }

    /// Render this failure for terminal display with `exit_hints`.
    #[must_use]
    pub fn render(&self, exit_hints: &ExitHints) -> String {
        match self {
            Self::Compile { context, rejection } => {
                under_context(context.as_deref(), &rejection.render()).into_owned()
            }
            Self::Run(b) => b.render(exit_hints),
        }
    }

    /// Uncoloured diagnostic text: ANSI-stripped compile report under context,
    /// or `Error::plain()` / escape description.
    #[must_use]
    pub fn plain(&self) -> String {
        match self {
            Self::Compile { context, rejection } => {
                let rendered = crate::io::ansi::strip(&rejection.render());
                under_context(context.as_deref(), rendered.trim_end()).into_owned()
            }
            Self::Run(Break::Error(e)) => e.plain(),
            Self::Run(Break::Escape(escape)) => escape.to_string(),
        }
    }

    /// Where the source failed and what kind of failure it was, quoting none of
    /// it: for a source that may hold a secret.
    #[must_use]
    pub fn unquoted(&self) -> String {
        match self {
            Self::Compile { rejection, .. } => rejection.unquoted(),
            Self::Run(Break::Error(error)) => {
                let what = match &error.reason {
                    Reason::Denied(why) => match &**why {
                        // A variable's name that is set is no secret.
                        Denial::Env { name, .. } => &format!(
                            "'{name}' is set outside, and this file sees only the variables that every grant gives"
                        ),
                        _ => "what this does is denied by active grant",
                    },
                    Reason::Raised(_) => "the file raised this failure itself",
                    _ => "evaluating this failed",
                };
                error.provenance.as_ref().map_or_else(
                    || what.into(),
                    |provenance| {
                        let site = provenance.site();
                        unquoted_line((site.line, site.col), "R0001", what)
                    },
                )
            }
            Self::Run(Break::Escape(escape)) => escape.to_string(),
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile { .. } => f.write_str(&self.plain()),
            Self::Run(b) => b.fmt(f),
        }
    }
}

impl std::error::Error for LoadError {}

/// Check `source` against the session and run it there; its `let`s join the session.
///
/// # Errors
/// A compile refusal or the file's own failure.
pub fn extend_session(
    mooring: &Mooring,
    shell: &mut Shell,
    source: &str,
    origin: &SourceOrigin,
    options: Option<&'static Table>,
) -> Result<Value, LoadError> {
    let ran = run_over_session(mooring, shell, source, origin, options)?;
    shell.env = ran.env;
    ran.outcome.map_err(LoadError::Run)
}

/// A session extension's `let`s, held back until its host accepts its value.
#[must_use = "dropping the staged environment discards the source's `let`s"]
pub struct Staged(Env);

impl Staged {
    /// Make the staged environment the session's.
    pub fn publish(self, shell: &mut Shell) {
        shell.env = self.0;
    }
}

/// Run `body` until the next interrupt, which stops it and not its caller.
fn interruptibly<T>(
    mooring: &Mooring,
    shell: &mut Shell,
    body: impl FnOnce(&Mooring, &mut Shell) -> Result<T, LoadError>,
) -> Result<T, LoadError> {
    let mooring = Mooring {
        home: shell.scope().until_interrupted(),
        ..mooring.clone()
    };
    let settled = match shell.with_control(
        |control| control.scope = Scope::clone(&mooring.home),
        |shell| body(&mooring, shell),
    ) {
        Ok(value) => Ok(value),
        Err(LoadError::Run(ended)) => Err(ended),
        Err(refused @ LoadError::Compile { .. }) => return Err(refused),
    };
    final_poll(settled, &mooring.home).map_err(LoadError::Run)
}

/// [`extend_session`], its `let`s staged for the caller to publish or drop. An
/// interrupt stops the source alone.
///
/// # Errors
/// A compile refusal, the file's own failure or a stop; nothing is staged.
pub fn stage_session(
    mooring: &Mooring,
    shell: &mut Shell,
    source: &str,
    origin: &SourceOrigin,
    options: Option<&'static Table>,
) -> Result<(Staged, Value), LoadError> {
    interruptibly(mooring, shell, |mooring, shell| {
        let ran = run_over_session(mooring, shell, source, origin, options)?;
        ran.outcome
            .map(|value| (Staged(ran.env), value))
            .map_err(LoadError::Run)
    })
}

fn run_over_session(
    mooring: &Mooring,
    shell: &mut Shell,
    source: &str,
    origin: &SourceOrigin,
    options: Option<&'static Table>,
) -> Result<PhraseRun, LoadError> {
    let env = shell.env.clone();
    let top = check_source(source, origin, &env, shell, options)?;
    Ok(run_phrases(&top, env, Mode::Local, mooring, shell))
}

/// A shell in `cwd` that throws away all that it writes.
///
/// # Errors
/// The discard device does not open.
pub fn unheard_shell(runtime: Runtime, cwd: CwdPath) -> Result<Shell, Error> {
    let discard = crate::path::open_discard().map_err(|e| {
        let device = IoSubject::Path("the discard device".into());
        Error::io(IoOperation::Open, device, &e)
    })?;
    let sink = crate::io::Sink::File(Arc::new(discard));
    let mut shell = Shell::fresh(runtime.into(), cwd, true);
    let io = shell.control_mut().io_mut();
    io.stdout = sink.clone();
    io.stderr = sink;
    Ok(shell)
}

/// Check `source` against Σ and run it under Σ; its value is its tail.
///
/// Closed both ways: its definitions, `cd`s and workers end with it, and it
/// reads none of the session's input.
///
/// # Errors
/// A compile refusal or the file's own failure.
pub fn evaluate_closed(
    mooring: &Mooring,
    shell: &mut Shell,
    source: &str,
    origin: &SourceOrigin,
    options: Option<&'static Table>,
) -> Result<Value, LoadError> {
    let top = check_source(source, origin, &Env::new(), shell, options)?;
    let cwd = shell.cwd.clone();
    let fresh = shell.session.workers.fresh();
    let workers = std::mem::replace(&mut shell.session.workers, fresh);
    let ran = shell.bracketed(
        |shell| {
            shell.with_control(
                |control| control.io_mut().stdin = crate::io::Source::Empty,
                |shell| run_closed(&top, mooring, shell),
            )
        },
        |shell| {
            shell.session.workers = workers;
            shell.cwd = cwd;
        },
    );
    ran.outcome.map_err(LoadError::Run)
}

fn run_closed(top: &Toplevel, mooring: &Mooring, shell: &mut Shell) -> PhraseRun {
    run_phrases(top, Env::new(), Mode::Local, mooring, shell)
}

/// Run a linked module under Σ and return its public bindings as a record.
pub(crate) fn run_module(module: &Module, mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let ran = run_closed(module.top.shape(), mooring, shell);
    ran.outcome.map_err(|b| {
        b.map_error(|error| {
            if error.context().is_none() {
                error.with_context("use")
            } else {
                error
            }
        })
    })?;
    let exports = crate::ir::public_exports(&module.top.shape().phrases)
        .into_keys()
        .map(|name| {
            let value = ran
                .env
                .get(name)
                .expect("a checked module's successful definition is bound")
                .clone();
            (name.clone(), value)
        })
        .collect();
    Ok(Value::from_map(exports))
}

/// What the modules of one check share.
pub(crate) struct Check {
    scope: Scope,
    /// Each module linked so far, and the files of its longest chain, its own
    /// included.
    linked: Vec<(Arc<Module>, usize)>,
}

impl Check {
    pub(crate) fn under(scope: &Scope) -> Self {
        Self {
            scope: scope.clone(),
            linked: Vec::new(),
        }
    }
}

/// Resolve, read, check against Σ and link the module `written` names, below
/// the files in `chain`; or take it as this check linked it before. Also
/// returns the files of its longest chain.
pub(crate) fn load_module(
    at: Span,
    written: UsePath<'_>,
    script: Option<&Path>,
    chain: &[SourceOrigin],
    check: &mut Check,
    shell: &mut Shell,
) -> Result<(Arc<Module>, usize), UseRefusal> {
    let written = match written {
        UsePath::Text(path) => Cow::Borrowed(path),
        UsePath::Abbrev(abbrev) => Cow::Owned(shell.dynamic.ambient.expand(abbrev)?),
    };
    let written = written.as_ref();
    let resolver = shell.resolver();
    let path = match script {
        Some(script) => resolver
            .resolve_in_script(written, script)
            .map_err(|error| Error::invalid("use", InvalidCause::Path((&error).into())))?,
        None => resolver.resolve(written),
    };
    let located = shell
        .at_site("use", Some(at), |shell| shell.locate::<Reading>(&path))
        .map_err(|failure| {
            let Break::Error(error) = failure else {
                unreachable!("path judgment neither evaluates nor polls cancellation")
            };
            error
        })?;
    let file = SourceFile::new(located.real().as_path().to_path_buf())
        .map_err(|error| Error::invalid("use", InvalidCause::Path((&error).into())))?;
    let origin = SourceOrigin::File(file);
    let nested = chain
        .iter()
        .cloned()
        .chain([origin.clone()])
        .collect::<Vec<_>>();
    if chain.contains(&origin) {
        return Err(UseRefusal::Cycle { chain: nested });
    }
    // One that now makes too long a chain is linked again, for the refusal to name it.
    if let Some(linked) = (check.linked.iter())
        .find(|(module, files)| module.origin == origin && chain.len() + files <= MAX_SOURCE_DEPTH)
    {
        return Ok(linked.clone());
    }
    if chain.len() >= MAX_SOURCE_DEPTH {
        return Err(UseRefusal::Depth {
            chain: nested,
            limit: MAX_SOURCE_DEPTH,
        });
    }
    let text = Source::from_text(origin.clone(), &read_source(&located, path.as_path())?);
    let text = Arc::new(text);
    drop(located);
    let file = shell.session.sources.register(Arc::clone(&text));
    let schemes = shell.schemes_over(&Env::new());
    let scope = check.scope.clone();
    let mut below = 0;
    let top = compile_and_typecheck(
        text.as_str(),
        schemes,
        file,
        origin.file(),
        Unit::Module,
        &scope,
        &mut |at, written, script| {
            let (module, files) = load_module(at, written, script, &nested, check, shell)?;
            below = below.max(files);
            Ok(module)
        },
    )
    .map_err(|error| UseRefusal::Compile(Box::new(error.reject(Arc::clone(&text)))))?;
    let top = Node::from(top.holding(&text));
    top.hold(&text);
    let linked = (Arc::new(Module { top, origin }), below + 1);
    check.linked.push(linked.clone());
    Ok(linked)
}

fn read_source(located: &Located<Reading>, path: &Path) -> Result<String, Error> {
    let failed = |operation, error: std::io::Error| {
        let path = crate::text::quote_native(path.as_os_str());
        Error::io(operation, IoSubject::Path(path), &error)
    };
    let reader = located
        .read_regular()
        .map_err(|error| failed(IoOperation::Open, error))?;
    crate::io::read_text(reader).map_err(|error| failed(IoOperation::Read, error))
}

/// Preserve the written origin, using resolved identity for cycle detection.
/// The source text remains usable after its file disappears.
pub(crate) fn compile_source(
    source: &Arc<Source>,
    file: FileId,
    schemes: SessionSchemes,
    unit: Unit,
    scope: &Scope,
    shell: &mut Shell,
) -> Result<Toplevel, CompileError> {
    let origin = source.origin();
    let chain = origin
        .file()
        .map(|path| {
            let path = shell.resolver().anchor(path);
            walk_lenient(&path, LeafMode::Follow)
                .ok()
                .and_then(|trace| SourceFile::new(trace.real().as_path().to_path_buf()).ok())
                .map_or_else(|| origin.clone(), SourceOrigin::File)
        })
        .into_iter()
        .collect::<Vec<_>>();
    let mut check = Check::under(scope);
    compile_and_typecheck(
        source.as_str(),
        schemes,
        file,
        origin.file(),
        unit,
        scope,
        &mut |at, written, script| {
            load_module(at, written, script, &chain, &mut check, shell).map(|(module, _)| module)
        },
    )
    .map(|top| top.holding(source))
}

/// Register and check a host file against `env`, linking its written imports.
fn check_source(
    source: &str,
    origin: &SourceOrigin,
    env: &Env,
    shell: &mut Shell,
    options: Option<&'static Table>,
) -> Result<Toplevel, LoadError> {
    let text = Arc::new(Source::from_text(origin.clone(), source));
    let file = shell.session.sources.register(Arc::clone(&text));
    let schemes = shell.schemes_over(env);
    let scope = shell.scope().clone();
    compile_source(
        &text,
        file,
        schemes,
        options.map_or(Unit::File, Unit::Host),
        &scope,
        shell,
    )
    .map_err(|error| match scope.poll() {
        // It outranks a refusal, which may be its own.
        Err(stop) => LoadError::Run(stop.into()),
        Ok(()) => LoadError::Compile {
            context: None,
            rejection: Box::new(error.reject(text)),
        },
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::process::{Ambient, CancelCause, SessionScope};
    use crate::shell::runtime::Escape;

    #[test]
    fn check_source_returns_compile_rejection_with_context_and_plain_rendering() {
        for (source, code) in [("let = ", "P0001"), ("$[1 + true]", "T0074")] {
            let mut shell = crate::test_helper::core_shell();
            let origin = SourceOrigin::named("<load-summary>");
            let error = check_source(source, &origin, &Env::new(), &mut shell, None)
                .expect_err("source must fail compilation")
                .with_context("inner")
                .with_context("outer");
            let LoadError::Compile { context, rejection } = &error else {
                panic!("expected compile rejection: {error:?}");
            };
            assert_eq!(context.as_deref(), Some("outer: inner"));
            assert_eq!(rejection.source.origin(), &origin);
            assert_eq!(rejection.source.as_str(), source);
            let rendered = error.render(shell.exit_hints());
            assert!(rendered.starts_with("outer: inner: "), "{rendered}");
            assert!(rendered.contains(code), "{rendered}");
            let plain = error.plain();
            assert!(plain.starts_with("outer: inner: "), "{plain}");
            assert!(plain.contains(code), "{plain}");
            assert!(!plain.contains('\x1b'), "{plain:?}");
            assert_eq!(error.to_string(), plain);
        }
    }

    fn import_site(shell: &mut Shell) -> Span {
        let origin = SourceOrigin::named("<importer>");
        let file = shell.install_script_context(&origin, "use 'module.ral'");
        Span::new(file, 4, 16)
    }

    #[test]
    fn module_linking_normalizes_registers_and_never_rereads_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let path = root.join("module.ral");
        std::fs::write(
            &path,
            "\u{feff}let exported = $[7]\r\nlet _hidden = $[8]\r\n",
        )
        .unwrap();
        let mut shell = crate::test_helper::core_shell();
        let at = import_site(&mut shell);
        let previous = shell.dynamic.control.site.clone();
        let module = load_module(
            at,
            UsePath::Text("module.ral"),
            Some(&root.join("importer.ral")),
            &[],
            &mut Check::under(&SessionScope::default().child()),
            &mut shell,
        )
        .expect("link module")
        .0;
        assert_eq!(shell.dynamic.control.site, previous);
        assert_eq!(module.origin.file(), Some(path.as_path()));
        let source = shell
            .session
            .sources
            .get(module.top.shape().phrases[0].span.unwrap().file)
            .expect("module source registered");
        assert_eq!(source.as_str(), "let exported = $[7]\nlet _hidden = $[8]\n");
        std::fs::write(
            &path,
            "fail [status: 1, message: 'must not read this source']",
        )
        .unwrap();
        let value = run_module(&module, &Mooring::adrift(), &mut shell).expect("linked module");
        assert_eq!(value, Value::map(vec![("exported".into(), Value::int(7))]));
        assert!(shell.env.get("exported").is_none());
    }

    /// The refusal to link `path`, and the report an importer draws of it.
    fn unlinked(shell: &mut Shell, path: &Path) -> (Error, crate::diagnostic::Report) {
        let at = import_site(shell);
        let mut check = Check::under(&SessionScope::default().child());
        let written = UsePath::Text(path.to_str().unwrap());
        let refusal = load_module(at, written, None, &[], &mut check, shell).unwrap_err();
        let UseRefusal::Read { error } = &refusal else {
            panic!("{} is a read refusal: {refusal:?}", path.display())
        };
        let error = error.clone();
        let importer = Source::from_text(SourceOrigin::named("<importer>"), "use 'module.ral'");
        let rejection = CompileError::Use { at, refusal }.reject(importer);
        (*error, rejection.reports[0].clone())
    }

    #[cfg(unix)]
    #[test]
    fn a_module_that_may_never_end_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        for path in [&fifo, Path::new("/dev/zero")] {
            let (error, _) = unlinked(&mut crate::test_helper::core_shell(), path);
            assert!(error.to_string().contains("not a regular file"), "{error}");
        }
    }

    #[test]
    fn a_module_of_any_size_is_not_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("holes.ral");
        let holes = std::fs::File::create(&path).unwrap();
        holes.set_len(crate::io::TEXT_LIMIT as u64 + 1).unwrap();
        let (error, _) = unlinked(&mut crate::test_helper::core_shell(), &path);
        assert!(error.to_string().contains("larger than 64 MiB"), "{error}");
    }

    #[test]
    fn an_unreadable_module_keeps_the_operating_systems_failure() {
        use crate::fact::{IoKind, IoLeaf};
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("binary.ral"), [0xff]).unwrap();
        for (name, kind, words) in [
            ("missing.ral", IoKind::NotFound, "no such file"),
            ("binary.ral", IoKind::InvalidData, "UTF-8"),
            #[cfg(unix)]
            (".", IoKind::IsADirectory, "directory"),
        ] {
            let mut shell = crate::test_helper::core_shell();
            let (error, report) = unlinked(&mut shell, &dir.path().join(name));
            let Reason::Io(io) = &error.reason else {
                panic!("{name}: {error:?}")
            };
            let IoLeaf::Os(os) = io.cause.leaf.as_ref() else {
                panic!("{name}: {io:?}")
            };
            assert_eq!(os.kind, kind, "{name}");
            assert!(report.message.contains(words), "{name}: {report:?}");
        }
    }

    #[test]
    fn a_denied_module_keeps_its_reason_and_advice() {
        use crate::authority::grant::value::{Grant, Side, listed};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.ral");
        let mut shell = crate::test_helper::core_shell();
        shell.push_session_capabilities(crate::test_helper::layer(Grant {
            allow: Side {
                read: listed([]),
                ..Side::default()
            },
            deny: Side {
                read: listed([crate::test_helper::absolute(&path)]),
                ..Side::default()
            },
        }));
        let (error, report) = unlinked(&mut shell, &path);
        assert!(matches!(error.reason, Reason::Denied(_)), "{error:?}");
        assert_eq!(report.code, "U0001");
        assert!(report.at.as_ref().unwrap().text.contains("denied"));
        let help = report.hint.expect("the denial's advice");
        let advice = error.reason.advice();
        assert!(
            !advice.is_empty() && advice.iter().all(|hint| help.contains(hint)),
            "{help}"
        );
    }

    #[test]
    fn root_cycles_use_real_identity_without_reading_the_root_again() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        let path = real.join("root.ral");
        std::fs::write(&path, [0xff]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("root.ral", real.join("alias.ral")).unwrap();
        for spelling in ["root.ral", "./root.ral"]
            .into_iter()
            .chain(cfg!(unix).then_some("alias.ral"))
        {
            let origin = SourceOrigin::File(SourceFile::new(spelling).unwrap());
            let source = "use './root.ral'";
            for host_load in [false, true] {
                let mut shell = crate::test_helper::core_shell();
                shell.seed_cwd(crate::path::CwdPath::new(real.clone()).unwrap());
                let before = shell.sources().next_id();
                let rejection = if host_load {
                    match check_source(source, &origin, &Env::new(), &mut shell, None) {
                        Err(LoadError::Compile { rejection, .. }) => *rejection,
                        _ => panic!("a host root's self-import must fail"),
                    }
                } else {
                    match crate::shell::run::compile_run(
                        &mut shell,
                        source,
                        &origin,
                        &SessionScope::default().child(),
                    ) {
                        Err(refused) => match *refused {
                            crate::shell::run::StaticDiagnostics::Compile(rejection) => rejection,
                            crate::shell::run::StaticDiagnostics::Host(error) => panic!("{error}"),
                        },
                        Ok(_) => panic!("a run root's self-import must fail"),
                    }
                };
                assert_eq!(rejection.source.origin(), &origin);
                assert_eq!(rejection.reports[0].code, "U0003");
                assert!(rejection.nested.is_none(), "caught at the root's import");
                assert_eq!(shell.sources().next_id().0, before.0 + 1);
            }
        }
    }

    #[test]
    fn checking_already_read_root_text_does_not_request_root_read_authority() {
        use crate::authority::grant::value::{Grant, Side, listed};
        use crate::test_helper::absolute;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("root.ral");
        std::fs::write(&path, [0xff]).unwrap();
        let origin = SourceOrigin::File(SourceFile::new(path.clone()).unwrap());
        let mut shell = crate::test_helper::core_shell();
        shell.push_session_capabilities(crate::test_helper::layer(Grant {
            allow: Side {
                read: listed([]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(&path)]),
                ..Side::default()
            },
        }));
        check_source("return 1", &origin, &Env::new(), &mut shell, None)
            .expect("root text is already held");
        crate::shell::run::compile_run(
            &mut shell,
            "return 1",
            &origin,
            &SessionScope::default().child(),
        )
        .unwrap_or_else(|_| panic!("root text is already held"));
    }

    #[test]
    fn a_stop_is_heard_before_a_module_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("module.ral");
        std::fs::write(&path, "let answer = 7").unwrap();
        let source = format!("use '{}'", path.to_str().unwrap());
        let origin = SourceOrigin::named("<importer>");
        let mut shell = crate::test_helper::core_shell();
        let home = SessionScope::default().child();
        shell.control_mut().scope = Scope::clone(&home);
        home.cancel(CancelCause::TimedOut);
        let before = shell.sources().next_id().0;
        let checked = check_source(&source, &origin, &Env::new(), &mut shell, None);
        assert!(matches!(checked, Err(LoadError::Run(Break::Escape(_)))));
        assert_eq!(
            shell.sources().next_id().0,
            before + 1,
            "the importer alone"
        );
    }

    #[test]
    fn a_panic_in_a_closed_evaluation_leaves_no_cwd_worker_or_stdin_behind() {
        let mut shell = crate::test_helper::shell_with(&crate::test_helper::BOOM);
        let before = shell.cwd().to_path_buf();
        shell.control_mut().io_mut().stdin = crate::io::Source::Terminal;
        let origin = SourceOrigin::named("<closed>");
        let source = "cd ..\nlet _worker = spawn { return () }\nboom";
        let run = std::panic::AssertUnwindSafe(|| {
            evaluate_closed(&Mooring::adrift(), &mut shell, source, &origin, None)
        });
        assert!(std::panic::catch_unwind(run).is_err());
        assert_eq!(shell.cwd(), before);
        assert!(shell.workers().is_empty());
        assert!(matches!(shell.io().stdin, crate::io::Source::Terminal));
    }

    #[test]
    fn closed_evaluation_keeps_definitions_out_of_the_session() {
        let mut shell = crate::test_helper::core_shell();
        let value = evaluate_closed(
            &Mooring::adrift(),
            &mut shell,
            "let private = $[7]; return $private",
            &SourceOrigin::named("<closed>"),
            None,
        )
        .expect("closed unit");
        assert_eq!(value, Value::int(7));
        assert!(shell.env.get("private").is_none());
    }

    #[test]
    fn session_extension_keeps_definitions_before_a_failure() {
        let mut shell = crate::test_helper::core_shell();
        let outcome = extend_session(
            &Mooring::adrift(),
            &mut shell,
            "let installed = $[7]; fail [status: 1, message: 'stop']",
            &SourceOrigin::named("<session-extension>"),
            None,
        );
        assert!(outcome.is_err());
        assert_eq!(shell.env.get("installed"), Some(&Value::int(7)));
        assert!(shell.env.binding("installed").unwrap().scheme.is_some());
    }

    /// Its caller goes on, and only an `exit` stands before the stop.
    #[test]
    fn an_interrupt_stops_the_body_alone_whatever_the_body_answers() {
        let _serial = crate::process::cancel::REQUEST_SERIAL.lock();
        let failure = Error::new(crate::fact::StateFailure::NoEnquiryHandler);
        for (answer, exits) in [
            (Ok(()), false),
            (Err(failure.into()), false),
            (Err(Break::from(Escape::Exit(3)).into()), true),
        ] {
            let mut shell = crate::test_helper::core_shell();
            let ran = interruptibly(&Mooring::adrift(), &mut shell, |mooring, shell| {
                assert!(shell.poll().is_ok());
                Ambient::Interrupt.raise();
                assert!(shell.poll().is_err() && mooring.home.is_cancelled());
                answer
            });
            let Err(LoadError::Run(Break::Escape(end))) = ran else {
                panic!("not stopped: {ran:?}")
            };
            match end {
                Escape::Exit(code) => assert!(exits && code == 3),
                Escape::Stopped(stop) => {
                    assert!(!exits && stop.cause == CancelCause::Interrupted);
                }
            }
            assert!(shell.poll().is_ok(), "the caller is stopped too");
        }
    }

    #[test]
    fn a_staged_extension_publishes_its_definitions_only_when_told() {
        let _serial = crate::process::cancel::REQUEST_SERIAL.lock();
        let mut shell = crate::test_helper::core_shell();
        let origin = SourceOrigin::named("<staged>");
        let stage = |shell: &mut Shell, source: &str| {
            stage_session(&Mooring::adrift(), shell, source, &origin, None)
        };
        assert!(
            stage(
                &mut shell,
                "let lost = $[7]; fail [status: 1, message: 'stop']"
            )
            .is_err()
        );
        assert!(shell.env.get("lost").is_none());
        let (staged, value) = stage(&mut shell, "let held = $[7]; return $held").expect("staged");
        assert_eq!(value, Value::int(7));
        assert!(shell.env.get("held").is_none());
        staged.publish(&mut shell);
        assert_eq!(shell.env.get("held"), Some(&Value::int(7)));
        assert!(shell.env.binding("held").unwrap().scheme.is_some());
    }
}
