//! Engine fixtures for core tests.

use super::IdentityTransport;
use crate::authority::policy::GrantStack;
use crate::data::FOValue;
use crate::engine::EngineDefinition;
use crate::error::Error;
use crate::io::terminal::TerminalState;
use crate::path::EnginePath;
use crate::process::{Scope, SessionScope};
#[cfg(unix)]
use crate::protocol::PROTOCOL_VERSION;
use crate::protocol::{Attach, EngineSpec, Report, Run};
use crate::shell::runtime::{Runtime, SessionHost, Surfaced};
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
        named_profile: |_| Err(Error::new(crate::fact::StateFailure::NoChildEngines)),
    }
}

/// A runtime with no prelude and no surface.
pub(crate) static BARE: [EngineDefinition; 1] = [definition(
    "bare",
    |_| crate::Builtins::default().runtime(TerminalState::default()),
    |_, _| Ok(GrantStack::default()),
)];

/// A host and session host that answers as `.0` does.
#[derive(Clone)]
pub(crate) struct Answers<F>(pub(crate) F);

impl<F: Fn(FOValue, &Scope) -> Result<FOValue, Error> + Send + Sync> SessionHost for Answers<F> {
    fn deliver(&self, _: &Scope, _: Vec<Surfaced>) -> std::io::Result<()> {
        Ok(())
    }

    fn enquire(&self, request: FOValue, scope: &Scope) -> Result<FOValue, Error> {
        (self.0)(request, scope)
    }
}

impl<F: Fn(FOValue, &Scope) -> Result<FOValue, Error>> super::Host for Answers<F> {
    fn surface(&mut self, _: Surfaced, _: &Scope) {}

    fn enquire(&mut self, request: FOValue, scope: &Scope) -> Result<FOValue, Error> {
        (self.0)(request, scope)
    }
}

/// Attach the first definition, in the temporary directory.
pub(crate) fn attach(definitions: &[EngineDefinition]) -> Attach {
    let temp = std::env::temp_dir();
    Attach::new(definitions[0].tag, EnginePath::Host(temp))
}

/// A frame of the next protocol version, whose body has no meaning in this one.
#[cfg(unix)]
pub(crate) fn foreign_frame() -> Vec<u8> {
    let body = br#"{"tag":"greet"}"#;
    let len = u32::try_from(body.len()).unwrap();
    [
        &(PROTOCOL_VERSION + 1).to_le_bytes()[..],
        &len.to_le_bytes(),
        body,
    ]
    .concat()
}

/// Boot `attach` in this process.
pub(crate) fn boot_at(
    definitions: &'static [EngineDefinition],
    attach: Attach,
) -> IdentityTransport {
    IdentityTransport::boot(definitions, attach, SessionScope::default())
        .expect("a test engine boots")
}

pub(crate) fn boot(definitions: &'static [EngineDefinition]) -> IdentityTransport {
    boot_at(definitions, attach(definitions))
}

/// Dispatch `src` under the mute host.
pub(crate) fn eval(transport: &IdentityTransport, src: &str) -> Report {
    super::dispatch_to_report(
        transport,
        Run::captured(src, SourceOrigin::named("<test>")),
        &mut (),
        &SessionScope::default(),
    )
    .expect("an identity transport answers synchronously")
}

/// A host's error, with all that must not leave its process.
pub(crate) fn host_error(reason: crate::fact::Reason) -> Error {
    let at = crate::test_helper::passage("host", "x", 0..1);
    let mut error = Error::new(reason)
        .with_context("inner")
        .with_context("outer")
        .with_hints(["first", "second", "first", ""])
        .with_witness(Some(at.clone()))
        .abandoning_tail()
        .discarded(17);
    error.provenance = Some(crate::error::Provenance::live("host", at));
    error
}

/// `received` is `original` but for its provenance, witness and unwinding.
pub(crate) fn assert_normalized(original: &Error, received: &Error) {
    assert_eq!(received.reason, original.reason);
    assert_eq!(received.context(), original.context());
    assert_eq!(received.hints(), original.hints());
    assert!(received.provenance.is_none());
    assert!(received.witness().is_none());
    assert_eq!(received.unwound(), crate::error::Unwound::default());
}

/// A runtime whose `ask-host`, `ask-one` and `ask-two` ask a unit, a 1 and a 2, and return
/// the host's `Int`.
#[cfg(unix)]
pub(crate) fn enquiring_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    use crate::builtin::{BuiltinBody, BuiltinEntry};
    use crate::shell::runtime::Value;
    use crate::typecheck::builtins::{pure, thunk};
    let mut runtime = crate::Builtins::default().runtime(spec.terminal)?;
    let asking = |name, asked: FOValue| {
        BuiltinEntry::new(
            std::borrow::Cow::Borrowed(name),
            |_| thunk(pure(crate::ty::Ty::int())),
            "test-only: ask the host",
            BuiltinBody::Captured(std::sync::Arc::new(move |_, mooring, shell| {
                let answer = shell.enquire(mooring, asked.clone())?;
                Ok(Value::from_datum(answer))
            })),
        )
    };
    let entries = vec![
        asking("ask-host", FOValue::Unit),
        asking("ask-one", FOValue::Int { value: 1 }),
        asking("ask-two", FOValue::Int { value: 2 }),
    ];
    runtime.install_captured_builtins(&entries.into());
    Ok(runtime)
}
