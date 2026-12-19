//! The engine side of one session: a booted [`Shell`] and the scopes that stop
//! its runs.
//!
//! Two carriers drive it and differ only in carriage — how a dispatch's events
//! leave: [`IdentityTransport`] calls it in this process, the wire carrier
//! frames it over a socket.
//!
//! [`IdentityTransport`]: crate::carrier::IdentityTransport

use std::sync::{Arc, Mutex};

use crate::authority::policy::{Grant, GrantStack, Resolved};
use crate::data::FOValue;
use crate::error::Error;
use crate::fact::{InvalidCause, InvalidFailure, PathFailure, ProtocolFailure, Reason};
use crate::path::CwdPath;
use crate::process::{CancelCause, DurableRoot, RootCause, Scope, ScopeNode};
use crate::protocol::channel::WriteError;
use crate::protocol::{
    Attach, Control, DispatchId, EngineSpec, Event, Origin, PROTOCOL_VERSION, Recipe, Report,
};
use crate::shell::grant::GrantNarrower;
use crate::shell::run::RunRequest;
use crate::shell::runtime::{Runtime, Shell, SurfaceSink};
use crate::sync::LockExt as _;

pub(crate) mod probe;

/// A host's boot of a fresh session, returning the host's ceiling layer if it
/// has one.
pub type Boot = fn(&Recipe, &mut Shell) -> Result<Option<Grant<Resolved>>, Error>;

/// One compiled-in boot recipe the engine can be told, at `Attach`, to become.
///
/// Each front-end binary — the REPL, exarch — re-execs itself as its own
/// engine and passes its own table; only the tag crosses the wire, never
/// the function.
pub struct EngineInstaller {
    pub tag: &'static str,
    /// The process half: Σ, builtins, docs, and the system reads this host
    /// resolves. Derived from the binary and the spec's terminal, once per
    /// engine: a root and a child engine each derive their own, an in-process
    /// child shares its parent's. An `Err` refuses the attach, in the
    /// recipe's own words.
    pub runtime: fn(&EngineSpec) -> Result<Runtime, Error>,
    /// The recipe over a fresh session: libraries, hints, seeds, ledgers, and
    /// any host-authored ceiling layer decoded from `recipe.config`. An `Err`
    /// refuses the attach, in the recipe's own words.
    pub recipe: Boot,
    /// How a child's grant becomes a ceiling. A field and
    /// not a registered hook: core has no base-tag lexicon to resolve a grant
    /// against, so a host that boots an engine must state the policy its
    /// children are held to.
    pub narrow: GrantNarrower,
}

/// One session's engine: its shell, and the scopes that stop its runs.
pub(crate) struct Engine {
    pub(crate) shell: Shell,
    scopes: Arc<Scopes>,
}

/// Where a carrier sends one dispatch's events. An event the fuse refuses
/// comes back `Unencodable`, for its writer to answer.
pub(crate) type Outlet = Arc<dyn Fn(DispatchId, Event) -> Result<(), WriteError> + Send + Sync>;

/// A dispatch's live surface: every value leaves stamped with its dispatch.
struct Surface {
    id: DispatchId,
    outlet: Outlet,
}

/// `id`'s surface sink, writing through `outlet`.
pub(crate) fn surface(id: DispatchId, outlet: Outlet) -> SurfaceSink {
    Arc::new(Surface { id, outlet })
}

impl crate::shell::runtime::EventSink for Surface {
    fn emit(&self, ev: &FOValue) {
        if let Err(WriteError::Unencodable(e)) = (self.outlet)(self.id, Event::Surface(ev.clone()))
        {
            crate::errln!("engine: dropped a surface value: {}", e.describe());
        }
    }
}

/// The version check, then the installer-table lookup.
fn resolve_installer<'a>(
    installers: &'a [EngineInstaller],
    proto_version: u32,
    installer: &str,
) -> Result<&'a EngineInstaller, Error> {
    if proto_version != PROTOCOL_VERSION {
        return Err(Error::new(Reason::Protocol(Box::new(
            ProtocolFailure::VersionMismatch {
                front: proto_version,
                engine: PROTOCOL_VERSION,
            },
        ))));
    }
    installers
        .iter()
        .find(|i| i.tag == installer)
        .ok_or_else(|| {
            Error::new(Reason::Protocol(Box::new(
                ProtocolFailure::UnknownInstaller(installer.to_owned()),
            )))
        })
}

impl Engine {
    /// Become what `attach` names: resolve its installer, derive the runtime,
    /// then [`Self::make`] its origin.
    ///
    /// # Errors
    /// The attach refusal, in the words of whichever step refused.
    pub(crate) fn boot(
        installers: &'static [EngineInstaller],
        attach: &Attach,
    ) -> Result<Self, Error> {
        let spec = &attach.engine;
        let installer = resolve_installer(installers, spec.proto_version, &spec.installer)?;
        let runtime = Arc::new((installer.runtime)(spec)?);
        Self::make(runtime, installer, &attach.origin)
    }

    /// Make `origin`'s engine on `runtime`: a recipe's fresh session, or a
    /// child read from its marshalled parent. No recipe runs in a child.
    ///
    /// # Errors
    /// An invalid `cwd`, a refusal from `installer.recipe`, or malformed
    /// `recipe.under` grants; a parent that does not read, or whose grant
    /// `installer.narrow` refuses.
    pub(crate) fn make(
        runtime: Arc<Runtime>,
        installer: &EngineInstaller,
        origin: &Origin,
    ) -> Result<Self, Error> {
        match origin {
            Origin::Recipe(recipe) => Self::from_recipe(runtime, installer, recipe),
            Origin::Child(parent) => Ok(Self::new(Shell::child_of(
                runtime,
                parent,
                installer.narrow,
            )?)),
        }
    }

    /// Install the launch ceiling, then meet any recorded `under` narrowings
    /// above it.
    fn from_recipe(
        runtime: Arc<Runtime>,
        installer: &EngineInstaller,
        recipe: &Recipe,
    ) -> Result<Self, Error> {
        let cwd = CwdPath::new(recipe.cwd.native().to_path_buf()).map_err(|e| {
            Error::new(Reason::Invalid(Box::new(InvalidFailure::new(
                "attach".into(),
                InvalidCause::Path(PathFailure::from(&e)),
            ))))
        })?;
        let mut shell = Shell::fresh(runtime, cwd, recipe.console);
        crate::shell::boot::seed_host_env(&mut shell);
        let installer_ceiling = (installer.recipe)(recipe, &mut shell)?;
        shell.context.overlay_env(&recipe.env);
        if let Some(layer) = installer_ceiling {
            shell.push_session_capabilities(layer);
        }
        // Off a wire a hold arrives unheld; held again as a child's are.
        let mut grants = recipe.grants.clone();
        grants.rehold();
        // The first chain continues the installer's ceiling; the rest are independent of it.
        let mut chains = grants.chains();
        for layer in chains.next().into_iter().flatten() {
            shell.push_session_capabilities(layer.clone());
        }
        for chain in chains {
            shell.meet_session_capabilities(GrantStack::of_chain(chain.to_vec()));
        }
        shell.session.ceiling_len = shell.context.grants.len();
        if !recipe.under.is_empty() {
            let mut under = recipe.under.open()?;
            under.rehold();
            shell.meet_session_capabilities(under);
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
    root: DurableRoot,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    /// The dispatch `Strike` names. Replaced, never cleared:
    /// a settled run's scope is dead, so striking it is a no-op, and a stale
    /// id names a dispatch the next run does not bear.
    current: Option<(DispatchId, ScopeNode)>,
    /// A strike that overtook the dispatch it names, with its cause.
    foretold: Option<(DispatchId, CancelCause)>,
}

impl Scopes {
    /// Mint `id`'s node ahead of its run's frame, so a cancel raised
    /// meanwhile has somewhere to land; struck already if a strike foretold
    /// it.  The run gets its view.
    pub(crate) fn open(&self, id: DispatchId, within: Option<&Scope>) -> Scope {
        let mut slot = self.slot.lock_ignore_poison();
        let node = within.map_or_else(|| self.dispatches.child(), Scope::child);
        if let Some(cause) = self.root.cause() {
            node.cancel(cause);
        }
        if let Some((_, cause)) = slot.foretold.take_if(|(pending, _)| *pending == id) {
            node.cancel(cause);
        }
        let scope = Scope::clone(&node);
        slot.current = Some((id, node));
        scope
    }

    /// One `Control` verb, meaning the same under either carrier.
    pub(crate) fn apply(&self, control: Control) {
        match control {
            Control::Strike { dispatch, cause } => self.aim(dispatch, cause),
            Control::End(cause) => self.end(cause),
        }
    }

    /// Strike dispatch `id` with `cause`, or foretell it until `id` arrives.
    fn aim(&self, id: DispatchId, cause: CancelCause) {
        let mut slot = self.slot.lock_ignore_poison();
        match &slot.current {
            Some((current, scope)) if *current == id => scope.cancel(cause),
            _ => {
                let cause = match slot.foretold {
                    Some((pending, prior)) if pending == id => prior.max(cause),
                    _ => cause,
                };
                slot.foretold = Some((id, cause));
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

    /// Cancel the durable root: every run, and every worker.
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
    fn a_roots_grants_arrive_unheld_and_are_held_again() {
        use crate::authority::grant::value::{FsTable, Grant};
        use crate::authority::policy::GrantStack;
        use crate::path::EnginePath;

        let tmp = tempfile::tempdir().unwrap();
        let secret = crate::test_helper::real(tmp.path())
            .as_path()
            .join("secret");
        std::fs::write(&secret, "s").unwrap();
        let grants = crate::test_helper::stack([crate::test_helper::layer(Grant {
            fs: Some(FsTable {
                deny: vec![crate::test_helper::absolute(
                    crate::path::utf8(&secret).unwrap(),
                )],
                ..FsTable::default()
            }),
            ..Grant::default()
        })]);
        let received: GrantStack =
            crate::data::json::from_datum_slice(&crate::data::json::to_datum_vec(grants)).unwrap();
        assert_eq!(received.held_ids(), [None]);
        let depth = 1 + received.len();
        let engine = Engine::boot(
            &BARE,
            &Attach::recipe(
                EngineSpec::new("bare", EnginePath::Host(tmp.path().to_path_buf())),
                Recipe {
                    grants: received,
                    ..Recipe::new(EnginePath::Host(tmp.path().to_path_buf()))
                },
            ),
        )
        .unwrap_or_else(|e| panic!("a recipe holding its grants boots: {e}"));
        assert_eq!(
            engine.shell.context.grants.held_ids(),
            [Some(crate::test_helper::trace(&secret).last_id())]
        );
        assert_eq!(engine.shell.context.grants.len(), depth);
    }

    #[test]
    fn recipe_console_gates_hooks_terminal_lease_and_inherited_stdin() {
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
            let recipe = Recipe {
                console,
                ..Recipe::new(EnginePath::Host(std::env::temp_dir()))
            };
            Engine::make(Arc::new(runtime), &BARE[0], &Origin::Recipe(recipe))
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
        let Origin::Recipe(recipe) = &mut request.origin else {
            unreachable!()
        };
        recipe.grants = crate::test_helper::stack([ceiling]);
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
    fn a_malformed_seal_refuses_the_attach() {
        use crate::fact::ProtocolData::RecordedGrants;
        let mut request = crate::carrier::testkit::attach(&BARE);
        let Origin::Recipe(recipe) = &mut request.origin else {
            unreachable!()
        };
        recipe.under = crate::protocol::SealedGrants(crate::data::FOValue::Unit);
        let Err(err) = Engine::boot(&BARE, &request) else {
            panic!("a malformed seal must refuse the attach");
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
    fn resolve_installer_refuses_protocol_mismatch_before_tag_lookup() {
        match resolve_installer(
            &crate::carrier::testkit::BARE,
            PROTOCOL_VERSION + 1,
            "no-such-installer",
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
    fn a_child_attach_runs_no_root_recipe() {
        static PANICKY: [EngineInstaller; 1] = [crate::carrier::testkit::installer(
            "panicky-root",
            |_| {
                crate::HostSurface::default().runtime(crate::io::terminal::TerminalState::default())
            },
            |_, _| panic!("a child runs no root recipe"),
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
            crate::carrier::testkit::BARE[0].narrow,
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
        let Origin::Recipe(recipe) = &mut request.origin else {
            unreachable!()
        };
        recipe.cwd = crate::path::EnginePath::Host(relative);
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
