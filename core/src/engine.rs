//! An engine owns a session's [`Shell`] and the scopes that stop its runs.

use std::sync::{Arc, Mutex};

use crate::authority::policy::{Grant, GrantStack, Resolved};
use crate::data::FOValue;
use crate::error::Error;
use crate::fact::{InvalidCause, InvalidFailure, PathFailure, ProtocolFailure, Reason};
use crate::path::CwdPath;
use crate::process::{CancelCause, RootCause, Scope, ScopeNode, SessionScope};
use crate::protocol::channel::WriteError;
use crate::protocol::{
    Attach, Control, DispatchId, EngineSpec, Event, FreshSession, Origin, PROTOCOL_VERSION, Report,
};
use crate::shell::grant::ProfileResolver;
use crate::shell::run::RunRequest;
use crate::shell::runtime::{Runtime, Shell, SurfaceSink};
use crate::sync::LockExt as _;

pub(crate) mod probe;

/// A host's boot of a fresh session, returning the host's ceiling layer if it
/// has one.
pub type Boot = fn(&FreshSession, &mut Shell) -> Result<Option<Grant<Resolved>>, Error>;

/// An engine definition compiled into its host binary and selected by tag.
pub struct EngineDefinition {
    pub tag: &'static str,
    /// Construct the runtime for a new engine process. In-process children
    /// share their parent's runtime.
    pub runtime: fn(&EngineSpec) -> Result<Runtime, Error>,
    /// Initialize a fresh session and return any ceiling layer from `host_config`.
    pub boot: Boot,
    /// Resolve a profile named by a child's spawn grant.
    pub resolve_profile: ProfileResolver,
}

/// One session's engine: its shell, and the scopes that stop its runs.
pub(crate) struct Engine {
    pub(crate) shell: Shell,
    scopes: Arc<Scopes>,
}

/// Where a carrier sends one dispatch's events. An event the fuse refuses
/// comes back `Unencodable`, for its writer to answer.
pub(crate) type DispatchEventSender =
    Arc<dyn Fn(DispatchId, Event) -> Result<(), WriteError> + Send + Sync>;

/// A dispatch's live surface: every value leaves stamped with its dispatch.
struct Surface {
    id: DispatchId,
    send_event: DispatchEventSender,
}

pub(crate) fn surface(id: DispatchId, send_event: DispatchEventSender) -> SurfaceSink {
    Arc::new(Surface { id, send_event })
}

impl crate::shell::runtime::EventSink for Surface {
    fn emit(&self, ev: &FOValue) {
        if let Err(WriteError::Unencodable(e)) =
            (self.send_event)(self.id, Event::Surface(ev.clone()))
        {
            crate::errln!("engine: dropped a surface value: {}", e.describe());
        }
    }
}

fn resolve_definition<'a>(
    definitions: &'a [EngineDefinition],
    proto_version: u32,
    tag: &str,
) -> Result<&'a EngineDefinition, Error> {
    if proto_version != PROTOCOL_VERSION {
        return Err(Error::new(Reason::Protocol(Box::new(
            ProtocolFailure::VersionMismatch {
                front: proto_version,
                engine: PROTOCOL_VERSION,
            },
        ))));
    }
    definitions
        .iter()
        .find(|definition| definition.tag == tag)
        .ok_or_else(|| {
            Error::new(Reason::Protocol(Box::new(
                ProtocolFailure::UnknownDefinition(tag.to_owned()),
            )))
        })
}

impl Engine {
    /// # Errors
    /// An incompatible protocol version, unknown definition, or session boot refusal.
    pub(crate) fn boot(
        definitions: &'static [EngineDefinition],
        attach: &Attach,
    ) -> Result<Self, Error> {
        let spec = &attach.engine;
        let definition = resolve_definition(definitions, spec.proto_version, &spec.definition)?;
        let runtime = Arc::new((definition.runtime)(spec)?);
        Self::make(runtime, definition, &attach.origin)
    }

    /// # Errors
    /// A fresh session's invalid cwd, host boot refusal, or malformed recorded
    /// grants; a child's malformed parent or refused spawn grant.
    pub(crate) fn make(
        runtime: Arc<Runtime>,
        definition: &EngineDefinition,
        origin: &Origin,
    ) -> Result<Self, Error> {
        match origin {
            Origin::Fresh(session) => Self::from_fresh(runtime, definition, session),
            Origin::Child(parent) => Ok(Self::new(Shell::child_of(
                runtime,
                parent,
                definition.resolve_profile,
            )?)),
        }
    }

    fn from_fresh(
        runtime: Arc<Runtime>,
        definition: &EngineDefinition,
        session: &FreshSession,
    ) -> Result<Self, Error> {
        let cwd = CwdPath::new(session.cwd.native().to_path_buf()).map_err(|e| {
            Error::new(Reason::Invalid(Box::new(InvalidFailure::new(
                "attach".into(),
                InvalidCause::Path(PathFailure::from(&e)),
            ))))
        })?;
        let mut shell = Shell::fresh(runtime, cwd, session.console);
        crate::shell::boot::seed_host_env(&mut shell);
        let host_ceiling = (definition.boot)(session, &mut shell)?;
        shell.dynamic_env.overlay_env(&session.env);
        if let Some(layer) = host_ceiling {
            shell.push_session_capabilities(layer);
        }
        // Filesystem holds do not cross the wire.
        let mut ceiling = session.ceiling.clone();
        ceiling.rehold();
        // The first chain continues the host ceiling; the rest are independent.
        let mut chains = ceiling.chains();
        for layer in chains.next().into_iter().flatten() {
            shell.push_session_capabilities(layer.clone());
        }
        for chain in chains {
            shell.meet_session_capabilities(GrantStack::of_chain(chain.to_vec()));
        }
        shell.session.ceiling_len = shell.dynamic_env.grants.len();
        if !session.recorded.is_empty() {
            let mut recorded = session.recorded.open()?;
            recorded.rehold();
            shell.meet_session_capabilities(recorded);
        }
        Ok(Self::new(shell))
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

    /// Run dispatch `id` under the scope [`Scopes::open`] minted for it.
    pub(crate) fn run(&mut self, request: RunRequest, scope: &Scope) -> Report {
        self.shell
            .run_under(scope, request)
            .into_report(&self.shell)
    }
}

/// What stops an engine's runs, shared with whichever thread carries its
/// `Control`: dispatches hang off `dispatches` or a host scope; ending `root`
/// also strikes the current dispatch, wherever it hangs.
pub(crate) struct Scopes {
    dispatches: Scope,
    root: SessionScope,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    /// The dispatch `Strike` names. Replaced, never cleared:
    /// a settled run's scope is dead, so striking it is a no-op, and a stale
    /// id names a dispatch the next run does not bear.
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

    /// One `Control` verb, meaning the same under either carrier.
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

    /// The dispatch `Strike` names now.
    #[cfg(test)]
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
    use crate::carrier::testkit::BARE;
    use crate::protocol::Run;

    #[cfg(unix)]
    #[test]
    fn a_fresh_sessions_ceiling_is_reheld() {
        use crate::authority::grant::value::{FsTable, Grant};
        use crate::authority::policy::GrantStack;
        use crate::path::EnginePath;

        let tmp = tempfile::tempdir().unwrap();
        let secret = crate::test_helper::real(tmp.path())
            .as_path()
            .join("secret");
        std::fs::write(&secret, "s").unwrap();
        let ceiling = crate::test_helper::stack([crate::test_helper::layer(Grant {
            fs: Some(FsTable {
                deny: vec![crate::test_helper::absolute(
                    crate::path::utf8(&secret).unwrap(),
                )],
                ..FsTable::default()
            }),
            ..Grant::default()
        })]);
        let received: GrantStack =
            crate::data::json::from_datum_slice(&crate::data::json::to_datum_vec(ceiling)).unwrap();
        assert_eq!(received.held_ids(), [None]);
        let depth = 1 + received.len();
        let engine = Engine::boot(
            &BARE,
            &Attach::fresh(
                EngineSpec::new("bare", EnginePath::Host(tmp.path().to_path_buf())),
                FreshSession {
                    ceiling: received,
                    ..FreshSession::new(EnginePath::Host(tmp.path().to_path_buf()))
                },
            ),
        )
        .unwrap_or_else(|e| panic!("a fresh session boots: {e}"));
        assert_eq!(
            engine.shell.dynamic_env.grants.held_ids(),
            [Some(crate::test_helper::trace(&secret).last_id())]
        );
        assert_eq!(engine.shell.dynamic_env.grants.len(), depth);
    }

    #[test]
    fn fresh_session_console_gates_hooks_terminal_lease_and_inherited_stdin() {
        use crate::authority::policy::Baseline;
        use crate::io::{Source, SourceReader, terminal::TerminalState};
        use crate::path::EnginePath;
        use crate::shell::boot::HostSurface;

        let make = |console: bool| {
            let terminal = TerminalState {
                startup_foreground: true,
                ..TerminalState::default()
            };
            let stdin = SourceReader::from_bytes(b"hello\n".to_vec()).unwrap();
            let runtime = HostSurface::default().install(Runtime::bare_on(
                Baseline::of_host().unwrap(),
                terminal,
                Source::Reader(stdin),
            ));
            let session = FreshSession {
                console,
                ..FreshSession::new(EnginePath::Host(std::env::temp_dir()))
            };
            Engine::make(Arc::new(runtime), &BARE[0], &Origin::Fresh(session))
                .unwrap()
                .shell
        };
        let gates = |shell: &Shell| {
            let session = &shell.session;
            let joined = shell.join_session().session.console_stdin;
            (session.hooks.is_some(), session.console_stdin, joined)
        };
        let mut headless = make(false);
        assert_eq!(gates(&headless), (false, false, false));
        assert!(headless.session.terminal_lease.is_none());
        let report = headless.run(Run {
            stdin: crate::io::RunStdin::Inherit,
            ..Run::captured("from-bytes", crate::source::SourceOrigin::named("<test>"))
        });
        assert_eq!(
            report.expect_ran().into_settled().unwrap(),
            crate::shell::runtime::Value::bytes(Vec::new()),
        );
        let console = make(true);
        assert_eq!(gates(&console), (true, true, true));
        #[cfg(unix)]
        assert!(console.session.terminal_lease.is_some());
    }

    #[test]
    fn only_narrowings_above_the_launch_ceiling_are_recorded() {
        use crate::authority::grant::value::Grant;
        use crate::authority::policy::{Gpu, Net};
        use crate::test_helper::layer;
        let ceiling = layer(Grant {
            net: Some(Net::Offline),
            ..Grant::default()
        });
        let narrowing = layer(Grant {
            gpu: Some(Gpu::Withheld),
            ..Grant::default()
        });
        let mut request = crate::carrier::testkit::attach(&BARE);
        let Origin::Fresh(session) = &mut request.origin else {
            unreachable!()
        };
        session.ceiling = crate::test_helper::stack([ceiling]);
        let mut parent = Engine::boot(&BARE, &request).unwrap().shell;
        assert!(parent.recorded_grants().is_empty());
        let marshalled = parent.with_layer(narrowing.clone(), |sh| {
            sh.marshal(&crate::SpawnGrant::Inherit)
        });
        request.origin = Origin::Child(marshalled);
        let child = Engine::boot(&BARE, &request).unwrap().shell;
        assert_eq!(child.recorded_grants().layers().next(), Some(&narrowing));
    }

    #[test]
    fn malformed_recorded_grants_refuse_the_attach() {
        use crate::fact::ProtocolData::RecordedGrants;
        let mut request = crate::carrier::testkit::attach(&BARE);
        let Origin::Fresh(session) = &mut request.origin else {
            unreachable!()
        };
        session.recorded = crate::protocol::RecordedGrants(crate::data::FOValue::Unit);
        let Err(err) = Engine::boot(&BARE, &request) else {
            panic!("malformed recorded grants must refuse the attach");
        };
        let Reason::Protocol(failure) = &err.reason else {
            panic!("a protocol refusal: {err}");
        };
        let recorded = matches!(
            **failure,
            ProtocolFailure::Decode {
                kind: RecordedGrants,
                ..
            }
        );
        assert!(recorded, "{err}");
    }

    #[test]
    fn resolve_definition_refuses_protocol_mismatch_before_tag_lookup() {
        match resolve_definition(
            &crate::carrier::testkit::BARE,
            PROTOCOL_VERSION + 1,
            "no-such-definition",
        ) {
            Ok(_) => panic!("a mismatched protocol version must be refused"),
            Err(msg) => assert_eq!(
                msg.reason,
                Reason::Protocol(Box::new(ProtocolFailure::VersionMismatch {
                    front: PROTOCOL_VERSION + 1,
                    engine: PROTOCOL_VERSION,
                }))
            ),
        }
    }

    #[test]
    fn a_child_attach_does_not_run_host_boot() {
        static PANICKY: [EngineDefinition; 1] = [crate::carrier::testkit::definition(
            "panicky-root",
            |_| {
                crate::HostSurface::default().runtime(crate::io::terminal::TerminalState::default())
            },
            |_, _| panic!("host boot is reserved for a fresh session"),
        )];
        let parent = crate::test_helper::core_shell().marshal(&crate::SpawnGrant::Inherit);
        let mut attach = crate::carrier::testkit::attach(&PANICKY);
        attach.origin = Origin::Child(parent);
        let engine =
            Engine::boot(&PANICKY, &attach).unwrap_or_else(|e| panic!("a child attach boots: {e}"));
        assert!(engine.shell.session.hooks.is_none());
    }

    #[test]
    fn a_parent_that_will_not_read_refuses_the_attach() {
        use crate::data::{Bytes, datum::Datum as _};
        use crate::protocol::Marshalled;
        let garbage = Bytes::from(&b"not JSON"[..]).encode();
        let mut attach = crate::carrier::testkit::attach(&crate::carrier::testkit::BARE);
        attach.origin = Origin::Child(Marshalled::decode(&garbage).expect("bytes are marshalled"));
        let Err(why) = Engine::boot(&crate::carrier::testkit::BARE, &attach) else {
            panic!("a parent that is not JSON must refuse the attach");
        };
        let Origin::Child(parent) = &attach.origin else {
            unreachable!()
        };
        let expected = Shell::child_of(
            crate::test_helper::core_runtime().into(),
            parent,
            crate::carrier::testkit::BARE[0].resolve_profile,
        )
        .err()
        .expect("the parent does not read");
        assert_eq!(why.reason, expected.reason);
    }
}

#[cfg(test)]
mod typed_boot_tests {
    use super::*;
    use crate::carrier::testkit::{BARE, attach};

    #[test]
    fn relative_root_cwd_keeps_path_rules_and_semantic_attach_operation() {
        let mut request = attach(&BARE);
        let relative = std::path::PathBuf::from("relative");
        let expected = PathFailure::from(&CwdPath::new(relative.clone()).unwrap_err());
        let Origin::Fresh(session) = &mut request.origin else {
            unreachable!()
        };
        session.cwd = crate::path::EnginePath::Host(relative);
        let error = Engine::boot(&BARE, &request).err().expect("relative cwd");
        assert_eq!(
            error.reason,
            Reason::Invalid(Box::new(InvalidFailure::new(
                "attach".into(),
                InvalidCause::Path(expected),
            )))
        );
    }
}
