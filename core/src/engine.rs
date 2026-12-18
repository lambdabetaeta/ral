//! The engine side of one session: a booted [`Shell`] and the scopes that stop
//! its runs.
//!
//! Two carriers drive it and differ only in carriage — how a dispatch's events
//! leave: [`IdentityTransport`] calls it in this process, the wire carrier
//! frames it over a socket.
//!
//! [`IdentityTransport`]: crate::carrier::IdentityTransport

use std::sync::{Arc, Mutex};

use crate::authority::policy::{GrantLayer, GrantStack};
use crate::data::FOValue;
use crate::error::Error;
use crate::fact::{InvalidCause, InvalidFailure, PathFailure, ProtocolFailure, Reason};
use crate::path::CwdPath;
use crate::process::{CancelCause, DurableRoot, RootCause, Scope, ScopeNode};
use crate::protocol::channel::WriteError;
use crate::protocol::{
    Attach, Control, DispatchId, EngineSpec, Event, Origin, PROTOCOL_VERSION, Recipe, Report, Run,
};
use crate::shell::grant::GrantNarrower;
use crate::shell::runtime::{DeferredSink, Desk, Runtime, Shell};
use crate::sync::LockExt as _;

pub(crate) mod probe;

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
    pub recipe: fn(&Recipe, &mut Shell) -> Result<Option<GrantLayer>, Error>,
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

/// One dispatch's host-facing rails, as its carrier lays them.
pub(crate) struct Rails {
    pub(crate) outlet: Outlet,
    pub(crate) deferred: Option<Arc<dyn DeferredSink>>,
    pub(crate) desk: Desk,
}

/// A dispatch's live surface: every value leaves stamped with its dispatch.
struct Surface {
    id: DispatchId,
    outlet: Outlet,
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
            Error::new(Reason::Invalid(Box::new(InvalidFailure {
                operation: "attach".into(),
                path: Vec::new(),
                cause: InvalidCause::Path(PathFailure::from(&e)),
            })))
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
    pub(crate) fn run(&mut self, id: DispatchId, run: Run, rails: Rails, scope: &Scope) -> Report {
        let req = crate::shell::run::RunRequest {
            run,
            surface: Some(Arc::new(Surface {
                id,
                outlet: rails.outlet,
            })),
            deferred: rails.deferred,
            desk: Some(rails.desk),
        };
        self.shell.run_under(scope, req).into_report(&self.shell)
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
            Control::Strike(id, cause) => self.aim(id, cause),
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

    #[cfg(unix)]
    #[test]
    fn a_roots_grants_arrive_unheld_and_are_held_again() {
        use crate::authority::policy::{Capabilities, FsPolicy, GrantStack};
        use crate::path::{EnginePath, FrozenPath};

        let tmp = tempfile::tempdir().unwrap();
        let secret = crate::test_helper::real(tmp.path())
            .as_path()
            .join("secret");
        std::fs::write(&secret, "s").unwrap();
        let grants = crate::test_helper::stack([crate::test_helper::layer(Capabilities {
            fs: Some(FsPolicy {
                deny_paths: vec![FrozenPath::from_surface(
                    crate::path::utf8(&secret).unwrap(),
                )],
                ..FsPolicy::default()
            }),
            ..Capabilities::default()
        })]);
        let received: GrantStack =
            crate::data::json::from_slice(&crate::data::json::to_vec(&grants).unwrap()).unwrap();
        assert_eq!(received.held_ids(), [None]);
        let depth = 1 + received.len();
        let engine = Engine::boot(
            &BARE,
            &Attach::recipe(
                EngineSpec::new("bare", EnginePath::Host(tmp.path().to_path_buf())),
                Recipe::new(EnginePath::Host(tmp.path().to_path_buf())).with_grants(received),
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
        use crate::source::SourceOrigin;
        use std::io::{Seek, Write};

        let make_runtime = || {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(b"hello\n").unwrap();
            file.rewind().unwrap();
            let terminal = TerminalState {
                startup_foreground: true,
                ..TerminalState::default()
            };
            Arc::new(HostSurface::default().install(Runtime::bare_on(
                Baseline::of_host().unwrap(),
                terminal,
                Source::Reader(SourceReader::file(file)),
            )))
        };
        let recipe = Recipe::new(EnginePath::Host(std::env::temp_dir()));
        let headless = Engine::make(
            make_runtime(),
            &BARE[0],
            &Origin::Recipe(recipe.clone().with_console(false)),
        )
        .expect("headless recipe boots");
        assert!(headless.shell.session.hooks.is_none());
        assert!(headless.shell.session.terminal_lease.is_none());
        assert!(!headless.shell.session.console_stdin);
        let mut headless_shell = headless.shell;
        let report = headless_shell.run(Run {
            io: crate::io::RunIo::Capture,
            terminal: crate::process::RequestedTerminalAccess::Denied,
            stdin: crate::io::RunStdin::Inherit,
            ..Run::foreground("from-bytes", SourceOrigin::named("<headless>"))
        });
        assert_eq!(
            report.expect_ran().into_settled().unwrap(),
            crate::shell::runtime::Value::bytes(Vec::new()),
        );

        let console = Engine::make(make_runtime(), &BARE[0], &Origin::Recipe(recipe))
            .expect("console recipe boots");
        assert!(console.shell.session.hooks.is_some());
        assert!(console.shell.session.console_stdin);
        #[cfg(unix)]
        assert!(console.shell.session.terminal_lease.is_some());
    }

    #[test]
    fn recorded_grants_exclude_launch_ceiling_and_meet_independently_on_replacement() {
        use crate::authority::policy::{Capabilities, ExecGrant, ExecKey, FsOp, FsPolicy};
        use crate::data::Bytes;
        use crate::data::token::Assemble as _;
        use crate::fact::ProtocolData;
        use crate::path::{EnginePath, FrozenPath};
        use crate::protocol::SealedGrants;

        let tmp = tempfile::tempdir().unwrap();
        let root_dir = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
        let a = root_dir.join("a");
        let b = root_dir.join("b");
        let secret = root_dir.join("secret");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(&secret, "s").unwrap();

        let frozen = |p: &std::path::Path| FrozenPath::from_surface(crate::path::utf8(p).unwrap());
        let ceiling = crate::test_helper::stack([crate::test_helper::layer(Capabilities {
            fs: Some(FsPolicy {
                read_prefixes: vec![frozen(&a), frozen(&b)],
                ..FsPolicy::default()
            }),
            ..Capabilities::default()
        })]);
        let at = EnginePath::Host(root_dir);
        let root_engine = Engine::boot(
            &BARE,
            &Attach::recipe(
                EngineSpec::new("bare", at.clone()),
                Recipe::new(at.clone()).with_grants(ceiling),
            ),
        )
        .unwrap();
        assert!(root_engine.shell.recorded_grants().is_empty());

        // Narrow inside the parent via `with_layer` and marshal a child with a `Restrict` grant.
        let mut parent_shell = root_engine.shell;
        let block_layer = crate::test_helper::layer(Capabilities {
            fs: Some(FsPolicy {
                read_prefixes: vec![frozen(&a)],
                ..FsPolicy::default()
            }),
            ..Capabilities::default()
        });
        let no_reads = FOValue::map(vec![(
            "fs".into(),
            FOValue::map(vec![("read".into(), FOValue::list(Vec::new()))]),
        )]);
        let marshalled = parent_shell.with_layer(block_layer.clone(), |sh| {
            sh.marshal(&crate::SpawnGrant::Restrict(no_reads)).unwrap()
        });
        let child_engine = Engine::boot(
            &BARE,
            &Attach {
                engine: EngineSpec::new("bare", at.clone()),
                origin: Origin::Child(marshalled),
            },
        )
        .unwrap();
        let sealed = SealedGrants::seal(&child_engine.shell.recorded_grants());
        assert_eq!(
            sealed.open().unwrap().layers().next(),
            Some(&block_layer),
            "only narrowings above the launch ceiling are recorded"
        );

        // Replace under a ceiling with `exec: allow /secret, fs: None`: independent meet denies `/secret`.
        let exec_only_ceiling =
            crate::test_helper::stack([crate::test_helper::layer(Capabilities {
                exec: Some(ExecGrant::of([ExecKey::Path(frozen(&secret))], [])),
                fs: None,
                ..Capabilities::default()
            })]);
        let replacement = Engine::boot(
            &BARE,
            &Attach::recipe(
                EngineSpec::new("bare", at.clone()),
                Recipe::new(at.clone())
                    .with_grants(exec_only_ceiling)
                    .with_under(sealed),
            ),
        )
        .unwrap();
        assert!(
            !replacement
                .shell
                .admits_fs(FsOp::Read, &crate::test_helper::trace(&secret)),
            "replacement under exec-only ceiling met with empty-fs recorded grants must deny /secret"
        );

        // Foreign-OS or malformed SealedGrants refuse Attach with ProtocolFailure::Decode.
        let foreign: &[u8] = if cfg!(windows) {
            br#"[[{"exec":{"allows":[{"File":{"written":"/bin/sh","real":{"Unix":[47,98,105,110,47,115,104]},"found_as":null}}],"denies":[]}}]]"#
        } else {
            br#"[[{"exec":{"allows":[{"File":{"written":"C:/sh.exe","real":{"Windows":[67,58,92,115,104,46,101,120,101]},"found_as":null}}],"denies":[]}}]]"#
        };
        let Err(err) = Engine::boot(
            &BARE,
            &Attach::recipe(
                EngineSpec::new("bare", at.clone()),
                Recipe::new(at).with_under(SealedGrants(Bytes::from(foreign))),
            ),
        ) else {
            panic!("foreign-host SealedGrants must refuse Attach");
        };
        assert!(matches!(
            &err.reason,
            Reason::Protocol(failure)
                if matches!(
                    failure.as_ref(),
                    ProtocolFailure::Decode {
                        kind: ProtocolData::RecordedGrants,
                        ..
                    }
                )
        ));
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
        let parent = crate::test_helper::core_shell()
            .marshal(&crate::SpawnGrant::Inherit)
            .expect("a parent marshals");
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
            Reason::Invalid(Box::new(InvalidFailure {
                operation: "attach".into(),
                path: vec![],
                cause: InvalidCause::Path(expected),
            }))
        );
    }
}
