//! Source text to a checked [`Toplevel`]: parse, elaborate, typecheck.

use crate::diagnostic::{Label, Rejection, Report};
use crate::elaborator::{ElaborateError, Loader, Refusal, UsePath, elaborate};
use crate::error::Error;
use crate::fact::{IoKind, IoLeaf, IoOperation, IoSubject, Reason};
use crate::ir::{Module, Toplevel};
use crate::process::{Cancellation, Scope};
use crate::source::{FileId, Source, SourceOrigin, Span};
use crate::syntax::parser::{ParseError, parse_with};
use crate::typecheck::{SessionSchemes, TypeError, Unit, typecheck};
use std::path::Path;
use std::sync::Arc;

/// A parse, elaboration, type, or module-loading failure from
/// [`compile_and_typecheck`].
#[derive(Debug, Clone)]
pub enum CompileError {
    Parse(ParseError),
    Elaborate(Vec<ElaborateError>),
    Types(Vec<TypeError>),
    Use {
        at: Span,
        refusal: UseRefusal,
    },
    Stopped(Cancellation),
    /// The check's own thread could not start.
    Thread(Box<Error>),
}

impl From<ParseError> for CompileError {
    fn from(error: ParseError) -> Self {
        Self::Parse(error)
    }
}

impl From<Refusal<UseRefusal>> for CompileError {
    fn from(refusal: Refusal<UseRefusal>) -> Self {
        match refusal {
            Refusal::Static(errors) => Self::Elaborate(errors),
            Refusal::Use { at, refusal } => Self::Use { at, refusal },
        }
    }
}

/// Why a written module path could not be checked.
#[derive(Debug, Clone, thiserror::Error)]
pub enum UseRefusal {
    #[error("{error}")]
    Read { error: Box<Error> },
    #[error("module {} could not be checked", .0.source.name())]
    Compile(Box<Rejection>),
    #[error("module load cycle: {}", arrows(.chain))]
    Cycle { chain: Vec<SourceOrigin> },
    #[error("module load depth exceeds {limit}: {}", arrows(.chain))]
    Depth {
        chain: Vec<SourceOrigin>,
        limit: usize,
    },
    #[error("module loading is unavailable: {reason}")]
    Unavailable { reason: &'static str },
}

impl From<Error> for UseRefusal {
    fn from(error: Error) -> Self {
        let error = Box::new(error);
        Self::Read { error }
    }
}

fn arrows(chain: &[SourceOrigin]) -> String {
    let chain: Vec<_> = chain.iter().map(ToString::to_string).collect();
    chain.join(" → ")
}

impl UseRefusal {
    fn report(&self, at: Span) -> Report {
        let (code, label, hints) = match self {
            Self::Read { error } => {
                let mut hints = error
                    .hints()
                    .iter()
                    .map(ToString::to_string)
                    .chain(error.reason.advice())
                    .collect::<Vec<_>>();
                if let Reason::Io(io) = &error.reason
                    && let IoLeaf::Os(os) = io.cause.leaf.as_ref()
                    && os.raw.is_some()
                    && let Some(detail) = &os.detail
                    && !error.describe().contains(detail)
                {
                    hints.push(detail.clone());
                }
                let label = match &error.reason {
                    Reason::Denied(_) => "reading this module was denied",
                    Reason::Io(io)
                        if io.operation == IoOperation::Read
                            && matches!(io.cause.leaf.as_ref(), IoLeaf::Os(os)
                                if os.kind == IoKind::InvalidData) =>
                    {
                        "this module is not valid UTF-8"
                    }
                    _ => "this module could not be read",
                };
                ("U0001", label, hints)
            }
            Self::Compile(_) => ("U0002", "this module could not be checked", Vec::new()),
            Self::Cycle { .. } => ("U0003", "this import closes a module cycle", Vec::new()),
            Self::Depth { .. } => (
                "U0004",
                "this import exceeds the module depth limit",
                Vec::new(),
            ),
            Self::Unavailable { .. } => ("U0005", "module loading is unavailable here", Vec::new()),
        };
        Report {
            code,
            message: self.to_string(),
            at: Some(Label {
                span: Some(at),
                text: label.into(),
            }),
            also: None,
            hint: (!hints.is_empty()).then(|| hints.join("\n")),
        }
    }
}

/// A loader for compilation contexts that cannot read modules.
pub(crate) fn no_modules(
    _: Span,
    _: UsePath<'_>,
    _: Option<&Path>,
) -> Result<Arc<Module>, UseRefusal> {
    Err(UseRefusal::Unavailable {
        reason: "this compilation context has no module loader",
    })
}

/// A parse or module failure, or elaboration or type errors on separate lines.
impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(e) => write!(f, "{e}"),
            Self::Use { refusal, .. } => write!(f, "{refusal}"),
            Self::Stopped(stop) => write!(f, "the check was stopped: {stop}"),
            Self::Thread(error) => f.write_str(&error.describe()),
            Self::Elaborate(errors) => {
                let lines: Vec<String> = errors.iter().map(|e| e.item.message()).collect();
                f.write_str(&lines.join("\n"))
            }
            Self::Types(errors) => {
                let lines: Vec<String> = errors.iter().map(TypeError::message).collect();
                f.write_str(&lines.join("\n"))
            }
        }
    }
}

impl CompileError {
    /// The reports, drawn against `source`.
    pub fn reject(self, source: impl Into<Arc<Source>>) -> Rejection {
        let source = source.into();
        let (reports, nested) = match self {
            Self::Parse(e) => (vec![e.report(&source)], None),
            Self::Elaborate(errors) => (errors.iter().map(ElaborateError::report).collect(), None),
            Self::Types(errs) => (errs.iter().map(TypeError::report).collect(), None),
            Self::Use { at, refusal } => {
                let report = refusal.report(at);
                let nested = match refusal {
                    UseRefusal::Compile(rejection) => Some(rejection),
                    _ => None,
                };
                (vec![report], nested)
            }
            Self::Stopped(_) | Self::Thread(_) => {
                let code = if matches!(self, Self::Stopped(_)) {
                    "U0006"
                } else {
                    "U0007"
                };
                let report = Report {
                    code,
                    message: self.to_string(),
                    at: None,
                    also: None,
                    hint: None,
                };
                (vec![report], None)
            }
        };
        Rejection {
            source,
            reports,
            nested,
        }
    }
}

/// The front-end stack also accommodates IR depth from flat source forms.
const COMPILE_STACK: usize = 64 << 20;

/// Run `f` on a thread with the front-end stack size.
///
/// # Errors
/// If the thread cannot be spawned.
///
/// # Panics
/// A panic in `f` resumes here.
pub fn on_compile_stack<R: Send>(f: impl FnOnce() -> R + Send) -> std::io::Result<R> {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("compile".into())
            .stack_size(COMPILE_STACK)
            .spawn_scoped(s, f)?
            .join()
            .map_or_else(|panic| std::panic::resume_unwind(panic), Ok)
    })
}

/// Parse, elaborate, and typecheck `source` against the live session.
///
/// `schemes` supplies bound names for command dispatch and types for inference:
/// Σ's schemes for a closed unit, live bindings for a session unit.
///
/// Pass the `SourceDb` id for `source`; spans with `FileId::DUMMY` render
/// without source context. `script` names the file behind that text (`None`
/// for a virtual source) and fixes the value of `$SCRIPT` at elaboration.
///
/// `loader` checks written module paths at their `use` sites. A stop on `scope`
/// ends the check wherever it is.
///
/// # Errors
/// That stop, a parse or module-loading error, or the collected elaboration or
/// type errors.
///
/// # Panics
/// If the compile thread cannot be spawned or the parser's source-length invariant fails.
pub fn compile_and_typecheck(
    source: &str,
    schemes: SessionSchemes,
    file: FileId,
    script: Option<&Path>,
    unit: Unit,
    scope: &Scope,
    loader: Loader<'_, UseRefusal>,
) -> Result<Toplevel, CompileError> {
    scope.poll().map_err(CompileError::Stopped)?;
    on_compile_stack(|| {
        let ast = parse_with(source, file).map_err(CompileError::Parse)?;
        let comp = elaborate(
            &ast,
            schemes.bindings.iter().map(|(name, _)| name.clone()),
            script,
            loader,
        )?;
        typecheck(&comp, schemes, unit, scope).map_err(|mut errors| {
            if let Err(stop) = scope.poll() {
                return CompileError::Stopped(stop);
            }
            for error in &mut errors {
                error.read_parentheses(source);
            }
            if comp.is_empty() {
                let eof = Span::point(
                    file,
                    u32::try_from(source.len()).expect("source length checked"),
                );
                for error in &mut errors {
                    error.pos.get_or_insert(eof);
                }
            }
            CompileError::Types(errors)
        })
    })
    .map_err(|e| {
        let subject = IoSubject::Thread("compile".into());
        CompileError::Thread(Box::new(Error::io(IoOperation::StartThread, subject, &e)))
    })?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::SessionScope;
    use crate::source::{SourceDb, SourceOrigin};
    use crate::test_helper::core_schemes;
    use crate::typecheck::TypeErrorKind;
    use crate::typecheck::table::RC;

    fn compile(
        text: &str,
        unit: Unit,
        load: Loader<'_, UseRefusal>,
    ) -> Result<Toplevel, CompileError> {
        compile_and_typecheck(
            text,
            core_schemes(),
            FileId::DUMMY,
            None,
            unit,
            &SessionScope::default().child(),
            load,
        )
    }

    fn refused(text: &str) -> CompileError {
        compile(text, Unit::Script, &mut no_modules).expect_err(text)
    }

    fn source(text: &str) -> Source {
        Source::from_text(SourceOrigin::named("<test>"), text)
    }

    #[test]
    fn an_unbound_parenthesised_name_is_answered_as_a_command() {
        for (text, says) in [
            ("echo $(date)", "write `!{date}`"),
            ("echo \"on $(date)\"", "write `!{date}`"),
            ("echo !$(date)", "write `!{date}`"),
            (
                "let data = $[1]; echo $(date)",
                "`!{date}`; did you mean `$data`?",
            ),
            ("echo $(git-log)", "write `!{git-log}`"),
            ("echo $date", "did you mean `$"),
            ("echo $(HOME)", "`!{env}[HOME]`"),
        ] {
            let CompileError::Types(errors) = refused(text) else {
                panic!("{text}: expected a type error");
            };
            let hint = errors[0].hint().unwrap();
            assert!(hint.contains(says), "{text}: {hint}");
        }
    }

    #[test]
    fn expression_use_is_refused_before_compilation_can_load_a_module() {
        for written in ["$['lib.ral']", "$[1]", "$[1 + 1]"] {
            let text = format!("use {written}");
            let error = compile(&text, Unit::Script, &mut |_, _, _| panic!("{text} loads"));
            let Err(CompileError::Parse(error)) = error else {
                panic!("expected a syntax refusal: {error:?}");
            };
            assert_eq!(error.message, crate::syntax::USE_WRITTEN_PATH);
        }
    }

    #[test]
    fn every_elaboration_error_of_a_unit_is_reported_in_source_order() {
        let text = "let SCRIPT = $[1]\n\
                    let f = { |x| return $x }; f ...[$[1]]\n\
                    if true !{mk} else { () }\n\
                    return $[[x: 1, x: 2]]";
        let rejection = refused(text).reject(source(text));
        let codes: Vec<_> = rejection.reports.iter().map(|r| r.code).collect();
        assert_eq!(codes, ["E0003", "E0006", "E0005", "E0007"]);
    }

    #[test]
    fn a_use_with_no_loader_is_refused_at_its_written_path() {
        let text = "use 'library.ral'";
        let error = refused(text);
        let CompileError::Use {
            at,
            refusal: UseRefusal::Unavailable { .. },
        } = &error
        else {
            panic!("expected an unavailable use: {error:?}");
        };
        assert!(text[at.range()].contains("library.ral"));
        let rejection = error.reject(source(text));
        assert!(rejection.nested.is_none());
        assert!(rejection.render().contains("no module loader"));
    }

    /// `)`, refused as the module it is.
    fn nested() -> Rejection {
        let error = compile(")", Unit::Module, &mut no_modules).unwrap_err();
        error.reject(source(")"))
    }

    #[test]
    fn use_rejections_retain_nested_source() {
        let text = "use 'library.ral'";
        let error = compile(text, Unit::Script, &mut |_, _, _| {
            Err(UseRefusal::Compile(Box::new(nested())))
        });
        let rejection = error.unwrap_err().reject(source(text));
        assert_eq!(*rejection.nested.unwrap().source, source(")"));
    }

    fn unread(os: &std::io::Error) -> Error {
        let path = crate::text::quote_native("library.ral".as_ref());
        Error::io(IoOperation::Open, crate::fact::IoSubject::Path(path), os)
    }

    #[test]
    fn use_reports_distinguish_refusals() {
        let at = Span {
            file: FileId::DUMMY,
            start: 4,
            end: 17,
        };
        let chain = Vec::new;
        let denied = unread(&std::io::Error::from_raw_os_error(13));
        for (refusal, code, label) in [
            (
                UseRefusal::Read {
                    error: Box::new(denied),
                },
                "U0001",
                "read",
            ),
            (UseRefusal::Compile(Box::new(nested())), "U0002", "checked"),
            (UseRefusal::Cycle { chain: chain() }, "U0003", "cycle"),
            (
                UseRefusal::Depth {
                    chain: chain(),
                    limit: 100,
                },
                "U0004",
                "depth",
            ),
            (
                no_modules(at, UsePath::Text("library.ral"), None).unwrap_err(),
                "U0005",
                "unavailable",
            ),
        ] {
            let report = refusal.report(at);
            assert_eq!(report.code, code);
            let place = report.at.unwrap();
            assert_eq!(place.span, Some(at));
            assert!(place.text.contains(label), "{}", place.text);
        }
    }

    /// The hint holds what the error stores, and the OS's words only when the
    /// message lacks them.
    #[test]
    fn a_read_refusal_keeps_the_os_detail_and_its_stored_advice() {
        let report = |error| {
            let refusal = UseRefusal::Read {
                error: Box::new(error),
            };
            refusal.report(Span::point(FileId::DUMMY, 0))
        };
        let os = std::io::Error::from_raw_os_error(13);
        let told = report(unread(&os).with_hint("first hint").with_hint("second hint"));
        let hint = told.hint.unwrap();
        assert!(format!("{} {hint}", told.message).contains(&os.to_string()));
        assert!(hint.contains("first hint") && hint.contains("second hint"));

        let kind_only = unread(&std::io::ErrorKind::NotFound.into());
        assert_eq!(report(kind_only.clone()).hint, None);
        let advised = report(kind_only.with_hint("a hint"));
        assert_eq!(advised.hint.as_deref(), Some("a hint"));
    }

    #[test]
    fn module_exports_instantiate_polymorphically_and_hide_private_names() {
        let library = "let id = { |x| return $x }; let _private = $[1]";
        let module = Arc::new(Module {
            top: (compile(library, Unit::Module, &mut no_modules).unwrap()).into(),
            origin: SourceOrigin::named("library.ral"),
        });
        let using = |text: &str| {
            let text = format!("let m = use 'library.ral'; {text}");
            compile(&text, Unit::Script, &mut |_, _, _| Ok(Arc::clone(&module)))
        };
        using("let n = $m[id] $[1]; let s = $m[id] 'a'").expect("each use has its own instance");
        let private = using("return $m[_private]").unwrap_err();
        assert!(matches!(private, CompileError::Types(_)));
    }

    #[test]
    fn empty_host_sources_anchor_missing_options_at_eof() {
        for text in ["", " \t\n", "# café", "# comment\n \t"] {
            let source = Source::from_text(SourceOrigin::named("empty-rc"), text);
            let file = SourceDb::default().register(Arc::new(source.clone()));
            let unit = Unit::Host(&RC);
            let compiled = compile_and_typecheck(
                text,
                core_schemes(),
                file,
                None,
                unit,
                &SessionScope::default().child(),
                &mut no_modules,
            );
            let Err(CompileError::Types(errors)) = compiled else {
                panic!("expected missing rc options for {text:?}");
            };
            let [error] = &errors[..] else {
                panic!("expected one error for {text:?}: {errors:?}");
            };
            assert!(matches!(
                &error.kind,
                TypeErrorKind::OptionsMissing { form: "rc", missing, .. } if !missing.is_empty()
            ));
            let end = u32::try_from(text.len()).unwrap();
            assert_eq!(error.pos, Some(Span::point(file, end)));
            let report = error.report();
            let rendered = report.render(&source);
            for part in ["[T0081]", "empty-rc:", report.hint.as_deref().unwrap()] {
                assert!(rendered.contains(part), "{rendered}");
            }
        }
    }
}
