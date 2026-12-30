//! An engine owns a session's [`Shell`] and the scopes that stop its runs.

use std::sync::{Arc, Mutex};

use crate::authority::policy::{GrantStack, Layer};
use crate::error::Error;
use crate::fact::{InvalidCause, InvalidFailure, PathFailure, ProtocolFailure};
use crate::path::CwdPath;
use crate::process::{CancelCause, RootCause, Scope, ScopeNode, SessionScope};
use crate::protocol::channel::WriteError;
use crate::protocol::{
    Attach, Control, DispatchId, EngineSpec, Event, FreshSession, Origin, RecordedGrants, Report,
};
use crate::shell::grant::ProfileResolver;
use crate::shell::run::RunRequest;
use crate::shell::runtime::{Runtime, Shell, SurfaceSink, Surfaced};
use crate::sync::LockExt as _;

pub(crate) mod probe;

/// Boot a fresh session, whose environment `shell` already has, and return the
/// layers of the host's ceiling, side by side; none for no ceiling.
pub type Boot = fn(&FreshSession, &mut Shell) -> Result<Vec<Layer>, Error>;

/// An engine definition compiled into its host binary and selected by tag.
pub struct EngineDefinition {
    pub tag: &'static str,
    /// Construct the runtime for a new engine process. In-process children
    /// share their parent's runtime.
    pub runtime: fn(&EngineSpec) -> Result<Runtime, Error>,
    /// Initialize a fresh session and return the ceiling that `host_config` states.
    pub boot: Boot,
    /// Resolve a profile named by a child's spawn grant.
    pub resolve_profile: ProfileResolver,
}

/// A session's shell and cancellation scopes.
pub(crate) struct Engine {
    pub(crate) shell: Shell,
    scopes: Arc<Scopes>,
}

/// Send a dispatch's events. An unencodable event returns `Unencodable`.
pub(crate) type DispatchEventSender =
    Arc<dyn Fn(DispatchId, Event) -> Result<(), WriteError> + Send + Sync>;

/// Attach the dispatch ID to every surfaced value.
struct Surface {
    id: DispatchId,
    send_event: DispatchEventSender,
}

pub(crate) fn surface(id: DispatchId, send_event: DispatchEventSender) -> SurfaceSink {
    Arc::new(Surface { id, send_event })
}

impl crate::shell::runtime::EventSink for Surface {
    fn emit(&self, ev: Surfaced) {
        if let Err(WriteError::Unencodable(e)) = (self.send_event)(self.id, Event::Surface(ev)) {
            crate::errln!("engine: dropped a surface value: {}", e.to_string());
        }
    }
}

fn resolve_definition<'a>(
    definitions: &'a [EngineDefinition],
    tag: &str,
) -> Result<&'a EngineDefinition, Error> {
    definitions
        .iter()
        .find(|definition| definition.tag == tag)
        .ok_or_else(|| Error::new(ProtocolFailure::UnknownDefinition(tag.to_owned())))
}

impl Shell {
    /// Push the session's `ceiling`, and above it what narrowed the session before.
    fn lay(&mut self, mut ceiling: GrantStack, recorded: &RecordedGrants) -> Result<(), Error> {
        // Filesystem holds do not cross the protocol.
        ceiling.rehold();
        self.push_session_stack(ceiling);
        self.session.ceiling_len = self.dynamic_env.grants.len();
        if !recorded.is_empty() {
            self.narrow_again(recorded.open()?)?;
        }
        Ok(())
    }
}

impl Engine {
    /// Attach under `house`, the ceiling of the engine's own machine: it holds whatever
    /// the attach asks for.
    ///
    /// # Errors
    /// An unknown definition, or session boot refusal.
    pub(crate) fn boot(
        definitions: &'static [EngineDefinition],
        house: &GrantStack,
        attach: Attach,
    ) -> Result<Self, Error> {
        let spec = &attach.engine;
        let definition = resolve_definition(definitions, &spec.definition)?;
        let runtime = Arc::new((definition.runtime)(spec)?);
        Self::make(runtime, definition, house, attach.origin)
    }

    /// # Errors
    /// A fresh session's invalid cwd, host boot refusal, or malformed recorded
    /// grants; a child's malformed parent or refused spawn grant.
    pub(crate) fn make(
        runtime: Arc<Runtime>,
        definition: &EngineDefinition,
        house: &GrantStack,
        origin: Origin,
    ) -> Result<Self, Error> {
        match origin {
            Origin::Fresh(session) => Self::from_fresh(runtime, definition, house, session),
            Origin::Child(parent) => {
                let mut shell = Shell::child_of(runtime, &parent, definition.resolve_profile)?;
                // Again, though an honest image already has it: the front-end wrote the image.
                shell.hold_beneath(house);
                Ok(Self::new(shell))
            }
        }
    }

    fn from_fresh(
        runtime: Arc<Runtime>,
        definition: &EngineDefinition,
        house: &GrantStack,
        session: FreshSession,
    ) -> Result<Self, Error> {
        let cwd = CwdPath::new(session.cwd.native().to_path_buf()).map_err(|e| {
            Error::new(InvalidFailure::new(
                "attach".into(),
                InvalidCause::Path(PathFailure::from(&e)),
            ))
        })?;
        let mut shell = Shell::fresh(runtime, cwd, session.console);
        shell.hold_beneath(house);
        crate::shell::boot::seed_host_env(&mut shell);
        shell.dynamic_env.overlay_env(&session.env);
        let host_ceiling = (definition.boot)(&session, &mut shell)?;
        shell.push_session_stack(GrantStack::of_chain(vec![host_ceiling]));
        shell.lay(session.ceiling, &session.recorded)?;
        Ok(Self::new(shell))
    }

    /// Have the shell of a session without a host's ceiling lie on `ceiling`, and under `recorded`
    /// above it, as a fresh one would. Whether it lay on another.
    ///
    /// # Errors
    /// Malformed `recorded`; the shell stays as it was.
    pub(crate) fn lay(
        &mut self,
        ceiling: &GrantStack,
        recorded: &RecordedGrants,
    ) -> Result<bool, Error> {
        let mut laid = GrantStack::root();
        laid.push_stack(ceiling.clone());
        let (shell, len) = (&mut self.shell, laid.len());
        if len == shell.session.ceiling_len && shell.dynamic_env.grants.starts_with(&laid) {
            return Ok(false);
        }
        let had = std::mem::replace(&mut shell.dynamic_env.grants, GrantStack::root());
        let depth = shell.session.ceiling_len;
        shell.lay(ceiling.clone(), recorded).inspect_err(|_| {
            shell.dynamic_env.grants = had;
            shell.session.ceiling_len = depth;
        })?;
        Ok(true)
    }

    fn new(shell: Shell) -> Self {
        let scopes = Arc::new(Scopes {
            dispatches: Scope::clone(&shell.run_cancel_handle()),
            root: shell.cancel_handle(),
            slot: Mutex::default(),
        });
        Self { shell, scopes }
    }

    pub(crate) fn scopes(&self) -> &Arc<Scopes> {
        &self.scopes
    }

    /// Run dispatch `id` under the scope opened by [`Scopes::open`].
    pub(crate) fn run(&mut self, request: RunRequest<'_>, scope: &Scope) -> Report {
        self.shell
            .run_under(scope, request)
            .into_report(&self.shell)
    }
}

/// Cancellation scopes shared with the control thread. Ending the session
/// also cancels the active dispatch, even if it is parented by a host scope.
pub(crate) struct Scopes {
    dispatches: Scope,
    root: SessionScope,
    slot: Mutex<CancelSlot>,
}

#[derive(Default)]
struct CancelSlot {
    /// Replaced at the next dispatch. A strike against a settled scope is a
    /// no-op; the next dispatch has a fresh ID.
    current: Option<(DispatchId, ScopeNode)>,
    /// A strike received before the dispatch it names.
    pending: Option<(DispatchId, CancelCause)>,
}

impl Scopes {
    /// Publish the dispatch scope before the run starts and apply any pending strike.
    pub(crate) fn open(&self, id: DispatchId, within: Option<&Scope>) -> Scope {
        let mut slot = self.slot.lock_ignore_poison();
        let node = within.map_or_else(|| self.dispatches.child(), Scope::child);
        if let Some(cause) = self.root.cause() {
            node.cancel(cause);
        }
        if let Some((_, cause)) = slot.pending.take_if(|(pending, _)| *pending == id) {
            node.cancel(cause);
        }
        let scope = Scope::clone(&node);
        slot.current = Some((id, node));
        scope
    }

    /// Apply a control regardless of the transport.
    pub(crate) fn apply(&self, control: Control) {
        match control {
            Control::Strike { dispatch, cause } => self.strike(dispatch, cause),
            Control::End(cause) => self.end(cause),
        }
    }

    fn strike(&self, id: DispatchId, cause: CancelCause) {
        let mut slot = self.slot.lock_ignore_poison();
        match &slot.current {
            Some((current, scope)) if *current == id => scope.cancel(cause),
            _ => {
                let cause = match slot.pending {
                    Some((pending, prior)) if pending == id => prior.max(cause),
                    _ => cause,
                };
                slot.pending = Some((id, cause));
            }
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn current(&self) -> Option<DispatchId> {
        self.slot
            .lock_ignore_poison()
            .current
            .as_ref()
            .map(|(id, _)| *id)
    }

    /// Cancel the session scope and any dispatch on a host scope.
    pub(crate) fn end(&self, cause: RootCause) {
        let slot = self.slot.lock_ignore_poison();
        self.root.cancel(cause);
        if let Some((_, node)) = &slot.current {
            node.cancel(cause.into());
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::value::{AnyWord, Grant, Item, Side};
    use crate::carrier::testkit::{BARE, attach, definition};
    use crate::data::FOValue;
    use crate::fact::ProtocolData;
    use crate::fact::Reason;
    use crate::path::EnginePath;
    use crate::protocol::{Marshalled, RecordedGrants, Run};
    use crate::test_helper::{layer, stack};

    /// A bare engine's fresh session as `change` leaves it.
    fn fresh(change: impl FnOnce(&mut FreshSession)) -> Attach {
        let mut attach = attach(&BARE);
        let Origin::Fresh(session) = &mut attach.origin else {
            unreachable!("an attach is fresh")
        };
        change(session);
        attach
    }

    fn refusal(attach: Attach) -> Reason {
        match Engine::boot(&BARE, &GrantStack::default(), attach) {
            Ok(_) => panic!("the attach must be refused"),
            Err(error) => error.reason,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_fresh_sessions_ceiling_is_reheld() {
        use crate::data::json;

        let tmp = tempfile::NamedTempFile::new().unwrap();
        let ceiling = stack([layer(Grant {
            allow: Side {
                read: crate::authority::grant::value::listed([]),
                ..Side::default()
            },
            deny: Side {
                read: crate::authority::grant::value::listed([crate::test_helper::absolute(
                    tmp.path(),
                )]),
                ..Side::default()
            },
        })]);
        let received: GrantStack = json::from_datum_slice(&json::to_datum_vec(ceiling)).unwrap();
        assert_eq!(received.held_ids(), [None]);
        let depth = 1 + received.len();
        let engine = Engine::boot(
            &BARE,
            &GrantStack::default(),
            fresh(|session| session.ceiling = received),
        )
        .unwrap();
        let grants = &engine.shell.dynamic_env.grants;
        let held = crate::test_helper::trace(tmp.path()).last_id();
        assert_eq!(grants.held_ids(), [Some(held)]);
        assert_eq!(grants.len(), depth);
    }

    /// A session's shell on `terminal`, its inherited stdin holding one line.
    fn session_on(terminal: crate::io::terminal::TerminalState, console: bool) -> Shell {
        use crate::authority::policy::Baseline;
        use crate::io::{Source, SourceReader};

        let stdin = SourceReader::from_bytes(b"hello\n".to_vec()).unwrap();
        let runtime = crate::Builtins::default().install(Runtime::bare_on(
            Baseline::of_host().unwrap(),
            terminal,
            Source::Reader(stdin),
        ));
        let origin = fresh(|session| session.console = console).origin;
        let engine = Engine::make(Arc::new(runtime), &BARE[0], &GrantStack::default(), origin);
        engine.unwrap().shell
    }

    #[test]
    fn fresh_session_console_gates_hooks_and_inherited_stdin() {
        let make = |console| session_on(crate::io::terminal::TerminalState::default(), console);
        let gates = |shell: &Shell| {
            let session = &shell.session;
            let joined = shell.join_session().session.console_stdin;
            (session.hooks.is_some(), session.console_stdin, joined)
        };
        let mut headless = make(false);
        assert_eq!(gates(&headless), (false, false, false));
        let report = headless.run(Run {
            stdin: crate::io::RunStdin::Inherit,
            ..Run::captured("from-bytes", crate::source::SourceOrigin::named("<test>"))
        });
        let nothing = crate::shell::runtime::Value::bytes(Vec::new());
        assert_eq!(report.expect_ran().into_settled().unwrap(), nothing);
        assert_eq!(gates(&make(true)), (true, true, true));
    }

    #[cfg(unix)]
    #[test]
    fn only_a_console_session_takes_the_terminal_lease() {
        use crate::io::terminal::TerminalState;
        use crate::test_helper::terminal::{self, Mode};

        terminal::isolated(
            "engine::tests::only_a_console_session_takes_the_terminal_lease",
            Mode::Controlling,
            |_pty| {
                let foreground = TerminalState {
                    startup_foreground: true,
                    ..TerminalState::default()
                };
                for console in [false, true] {
                    let shell = session_on(foreground, console);
                    assert_eq!(shell.session.terminal_lease.is_some(), console);
                }
            },
        );
    }

    #[test]
    fn only_narrowings_above_the_launch_ceiling_are_recorded() {
        let ceiling = layer(Grant {
            deny: Side {
                net: Some(vec![Item::Any]),
                ..Side::default()
            },
            ..Grant::default()
        });
        let narrowing = layer(Grant {
            deny: Side {
                gpu: Some(vec![AnyWord::Any]),
                ..Side::default()
            },
            ..Grant::default()
        });
        let mut request = fresh(|session| session.ceiling = stack([ceiling]));
        let mut parent = Engine::boot(&BARE, &GrantStack::default(), request.clone())
            .unwrap()
            .shell;
        assert!(parent.recorded_grants().is_empty());
        request.origin = Origin::Child(parent.with_layer(narrowing.clone(), |sh| {
            sh.marshal(&crate::SpawnGrant::Inherit)
        }));
        let child = Engine::boot(&BARE, &GrantStack::default(), request)
            .unwrap()
            .shell;
        assert_eq!(child.recorded_grants().layers().next(), Some(&narrowing));
    }

    #[test]
    fn a_shell_laid_on_another_ceiling_is_as_one_booted_fresh_on_it() {
        let tmp = tempfile::tempdir().unwrap();
        let denies = |name: &str| {
            stack([layer(Grant {
                deny: Side {
                    read: crate::authority::grant::value::listed([crate::test_helper::absolute(
                        tmp.path().join(name),
                    )]),
                    ..Side::default()
                },
                ..Grant::default()
            })])
        };
        let (a, b) = (denies("a"), denies("b"));
        let boot = |ceiling: &GrantStack, recorded: &RecordedGrants| {
            let attach = fresh(|session| {
                session.ceiling = ceiling.clone();
                session.recorded = recorded.clone();
            });
            Engine::boot(&BARE, &GrantStack::default(), attach).unwrap()
        };
        let grants = |engine: &Engine| {
            let shell = &engine.shell;
            (shell.dynamic_env.grants.clone(), shell.recorded_grants())
        };
        for recorded in [
            RecordedGrants::default(),
            RecordedGrants::seal(denies("narrowed")),
        ] {
            let mut laid = boot(&a, &recorded);
            assert!(!laid.lay(&a, &recorded).unwrap());
            for ceiling in [&b, &a] {
                assert!(laid.lay(ceiling, &recorded).unwrap());
                assert_eq!(grants(&laid), grants(&boot(ceiling, &recorded)));
            }
        }
        let mut laid = boot(&a, &RecordedGrants::default());
        let had = grants(&laid);
        assert!(laid.lay(&b, &RecordedGrants(FOValue::Unit)).is_err());
        assert_eq!(grants(&laid), had);
    }

    /// An image says what its front-end wrote, so it is no evidence of the machine's own ceiling.
    #[test]
    fn a_machines_ceiling_holds_over_every_origin_and_is_no_narrowing() {
        let offline = layer(Grant {
            deny: Side {
                net: Some(vec![Item::Any]),
                ..Side::default()
            },
            ..Grant::default()
        });
        let house = stack([offline.clone()]);
        let boot = |house: &GrantStack, attach| Engine::boot(&BARE, house, attach).unwrap().shell;
        let child_of = |parent: &mut Shell| {
            let image = parent.marshal(&crate::SpawnGrant::Inherit);
            Attach {
                origin: Origin::Child(image),
                ..fresh(|_| ())
            }
        };
        let mut stranger = boot(&GrantStack::default(), fresh(|_| ()));
        let mut resident = boot(&house, fresh(|_| ()));
        for child in [child_of(&mut stranger), child_of(&mut resident)] {
            let child = boot(&house, child);
            assert!(
                child
                    .dynamic_env
                    .grants
                    .layers()
                    .any(|layer| *layer == offline)
            );
            assert!(child.recorded_grants().is_empty());
        }
    }

    #[test]
    fn an_origin_that_will_not_read_refuses_the_attach() {
        let mut child = attach(&BARE);
        child.origin = Origin::Child(Marshalled(b"not JSON".to_vec().into()));
        let recorded = fresh(|session| session.recorded = RecordedGrants(FOValue::Unit));
        for (attach, expected) in [
            (child, ProtocolData::Parent),
            (recorded, ProtocolData::RecordedGrants),
        ] {
            let reason = refusal(attach);
            assert!(
                matches!(&reason, Reason::Protocol(failure)
                    if matches!(&**failure, ProtocolFailure::Decode { kind, .. } if *kind == expected)),
                "{reason:?}"
            );
        }

        let relative = std::path::PathBuf::from("relative");
        let cause = PathFailure::from(&CwdPath::new(relative.clone()).unwrap_err());
        let invalid = InvalidFailure::new("attach".into(), InvalidCause::Path(cause));
        assert_eq!(
            refusal(fresh(|session| session.cwd = EnginePath::Host(relative))),
            Reason::Invalid(Box::new(invalid))
        );
    }

    #[test]
    fn a_child_attach_does_not_run_host_boot() {
        static PANICKY: [EngineDefinition; 1] =
            [definition("panicky-root", BARE[0].runtime, |_, _| {
                panic!("host boot is reserved for a fresh session")
            })];
        let parent = crate::test_helper::core_shell().marshal(&crate::SpawnGrant::Inherit);
        let mut attach = attach(&PANICKY);
        attach.origin = Origin::Child(parent);
        let engine = Engine::boot(&PANICKY, &GrantStack::default(), attach).unwrap();
        assert!(engine.shell.session.hooks.is_none());
    }
}
