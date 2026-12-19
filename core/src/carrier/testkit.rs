//! Engines for core's own tests, booted as every engine is.

use super::IdentityTransport;
use crate::engine::EngineDefinition;
use crate::error::Error;
use crate::io::terminal::TerminalState;
use crate::path::EnginePath;
use crate::protocol::{Attach, EngineSpec, Report, Run};
use crate::shell::runtime::Runtime;
use crate::source::SourceOrigin;

/// An engine definition that refuses child grant profiles.
pub(crate) const fn definition(
    tag: &'static str,
    runtime: fn(&EngineSpec) -> Result<Runtime, Error>,
    boot: crate::engine::Boot,
) -> EngineDefinition {
    EngineDefinition {
        tag,
        runtime,
        boot,
        resolve_profile: |_, _| {
            Err(Error::new(crate::fact::Reason::State(Box::new(
                crate::fact::StateFailure::NoChildEngines,
            ))))
        },
    }
}

/// A runtime with no prelude and no surface.
pub(crate) static BARE: [EngineDefinition; 1] = [definition(
    "bare",
    |_| crate::HostSurface::default().runtime(TerminalState::default()),
    |_, _| Ok(None),
)];

/// Attach the first definition, in the temporary directory.
pub(crate) fn attach(definitions: &[EngineDefinition]) -> Attach {
    let temp = std::env::temp_dir();
    Attach::new(
        definitions[0].tag,
        EnginePath::Host(temp.clone()),
        EnginePath::Host(temp),
    )
}

/// Boot `attach` in this process.
pub(crate) fn boot_at(
    definitions: &'static [EngineDefinition],
    attach: &Attach,
) -> IdentityTransport {
    IdentityTransport::boot(definitions, attach).expect("a test engine boots")
}

pub(crate) fn boot(definitions: &'static [EngineDefinition]) -> IdentityTransport {
    boot_at(definitions, &attach(definitions))
}

/// Dispatch `src` under the mute host.
pub(crate) fn eval(transport: &IdentityTransport, src: &str) -> Report {
    super::dispatch_to_report(
        transport,
        Run::captured(src, SourceOrigin::named("<test>")),
        std::sync::Arc::new(()),
        None,
    )
    .expect("an identity transport answers synchronously")
}

/// Report-only host state which neither carrier may import into the engine.
pub(crate) fn host_error(reason: crate::fact::Reason) -> Error {
    use crate::source::{FileId, Span};
    let span = Span::new(FileId::DUMMY, 0, 1);
    let mut error = Error::new(reason)
        .with_context("inner")
        .with_context("outer")
        .with_hints(["first", "second", "first", ""])
        .with_witness(Some(span))
        .abandoning_tail()
        .discarded(17);
    error.provenance = Some(crate::error::Provenance::live("host", span));
    error
}

pub(crate) fn assert_normalized(original: &Error, received: &Error) {
    use crate::fact::FailureCode as _;
    assert_eq!(received.reason, original.reason);
    assert_eq!(received.describe(), original.describe());
    assert_eq!(received.reason.advice(), original.reason.advice());
    let mut presentation =
        Error::new(original.reason.clone()).with_hints(original.hints().iter().cloned());
    if let Some(context) = original.context() {
        presentation = presentation.with_context(context);
    }
    assert_eq!(received.plain(), presentation.plain());
    assert_eq!(received.failure_code(), original.failure_code());
    assert_eq!(received.context(), original.context());
    assert_eq!(received.hints(), original.hints());
    assert!(received.provenance.is_none());
    assert!(received.witness().is_none());
    assert_eq!(received.unwound(), crate::error::Unwound::default());
}

/// A real engine-side enquiry builtin, for provenance/report fixtures.
pub(crate) fn enquiring_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    use crate::builtin::{BuiltinBody, BuiltinEntry};
    use crate::shell::runtime::Value;
    use crate::typecheck::builtins::{pure, thunk};
    let mut runtime = crate::HostSurface::default().runtime(spec.terminal)?;
    let entry = BuiltinEntry::new(
        std::borrow::Cow::Borrowed("ask-host"),
        |_| thunk(pure(crate::ty::Ty::unit())),
        "test-only: ask the host",
        BuiltinBody::Captured(std::sync::Arc::new(|_, mooring, shell| {
            shell.enquire(mooring, crate::data::FOValue::Unit)?;
            Ok(Value::UNIT)
        })),
    );
    runtime.install_captured_builtins(&vec![entry].into());
    Ok(runtime)
}

pub(crate) fn assert_enquiry_report(report: &Report, reason: &crate::fact::Reason) {
    use crate::fact::FailureCode as _;
    let Report::Ran(crate::protocol::Ran {
        ending: crate::protocol::Ending::Err(record),
        rendered,
        ..
    }) = report
    else {
        panic!("an enquiry refusal is an evaluated error report: {report:?}");
    };
    assert_eq!(record.reason(), reason);
    assert_eq!(record.reason().describe(), reason.describe());
    assert_eq!(record.reason().advice(), reason.advice());
    assert!(rendered.contains(reason.describe().as_ref()));
    let mut remaining = rendered.as_str();
    for advice in reason.advice() {
        let at = remaining.find(&advice).expect("ordered intrinsic advice");
        remaining = &remaining[at + advice.len()..];
    }
    assert_eq!(record.reason().failure_code(), reason.failure_code());
    assert_eq!(record.frame(), "ask-host");
    assert_eq!(record.site().script.as_ref(), "engine.ral");
    assert_eq!((record.site().line, record.site().col), (1, 1));
    assert!(rendered.contains("outer: inner"));
    let first = rendered.find("first").expect("first stored hint");
    let second = rendered[first + 5..]
        .find("second")
        .expect("second stored hint")
        + first
        + 5;
    assert!(rendered[second + 6..].contains("first"));
}
