//! Test engines, hosts and rc benches that both halves of the binary share.

use crate::engine::{ED_BUILTINS, source_plugins, source_rc};
use crate::repl::{ReplHost, line_run};
use ral_core::Value;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::IdentityTransport;
use ral_core::process::{SessionScope, until_a_signal};
use ral_core::protocol::{Ending, Program, Report, Run, RunResult};
use ral_core::shell::runtime::{DefaultPolicy, HookEvent, HookName, HookSignature};
use ral_core::source::SourceOrigin;
use ral_core::typecheck::builtins::ArgvAdmits;
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

pub(crate) const TEST_TAG: &str = "test";

/// Evaluate `src` on `shell` to its value.
pub(crate) fn eval(shell: &mut ral_core::Shell, src: &str) -> Value {
    shell
        .run(line_run(src))
        .expect_ran()
        .into_settled()
        .expect("evaluate")
}

/// Core builtins with the REPL's prelude seated: the runtime a test engine
/// takes when its code reads prelude names.
pub(crate) fn prelude_runtime() -> ral_core::Runtime {
    ral_core::shell::boot::boot_runtime(
        ral_core::io::terminal::TerminalState::default(),
        &crate::PRELUDE,
        &ral_core::Builtins::default(),
    )
    .expect("a test host resolves its baseline")
}

/// Boot an identity engine at `attach`, over a root on `runtime` that `dress`
/// fits out.
///
/// Boot runs on the calling thread, where the test installs `runtime` and `dress`.
pub(crate) fn engine_at(
    attach: &ral_core::protocol::Attach,
    runtime: ral_core::Runtime,
    dress: impl FnOnce(&mut ral_core::Shell) + 'static,
) -> IdentityTransport {
    use ral_core::engine::EngineDefinition;
    use std::cell::Cell;
    type Dress = Box<dyn FnOnce(&mut ral_core::Shell)>;
    thread_local! {
        static RUNTIME: Cell<Option<ral_core::Runtime>> = const { Cell::new(None) };
        static DRESS: Cell<Option<Dress>> = const { Cell::new(None) };
    }
    #[allow(
        clippy::unnecessary_wraps,
        reason = "must match EngineDefinition::runtime's signature, which can genuinely refuse"
    )]
    fn test_runtime(
        _: &ral_core::protocol::EngineSpec,
    ) -> Result<ral_core::Runtime, ral_core::error::Error> {
        Ok(RUNTIME
            .take()
            .expect("no runtime: was this test engine booted through `engine_at`?"))
    }
    #[allow(
        clippy::unnecessary_wraps,
        reason = "must match EngineDefinition::boot's signature, which can genuinely refuse"
    )]
    fn boot_dressed(
        _: &ral_core::protocol::FreshSession,
        shell: &mut ral_core::Shell,
    ) -> Result<ral_core::authority::policy::GrantStack, ral_core::error::Error> {
        if let Some(dress) = DRESS.take() {
            dress(shell);
        }
        Ok(ral_core::authority::policy::GrantStack::default())
    }
    static ENGINE_DEFINITIONS: [EngineDefinition; 1] = [EngineDefinition {
        tag: TEST_TAG,
        runtime: test_runtime,
        boot: boot_dressed,
        named_profile: |_| {
            Err(ral_core::error::Error::new(
                ral_core::fact::StateFailure::NoChildEngines,
            ))
        },
    }];
    RUNTIME.set(Some(runtime));
    DRESS.set(Some(Box::new(dress)));
    let root = SessionScope::default();
    IdentityTransport::boot(&ENGINE_DEFINITIONS, attach.clone(), root).expect("a test engine boots")
}

/// Dispatch `src` as an input line under the mute host.
pub(crate) fn run_line(t: &dyn ral_core::carrier::Transport, src: &str) {
    ral_core::carrier::dispatch_to_report(t, line_run(src), &mut (), &until_a_signal())
        .expect("the engine is attached");
}

/// A test engine seated in the host's temp dir.
pub(crate) mod in_temp {
    /// [`engine_at`](super::engine_at), seated in the temp dir.
    pub(crate) fn engine(
        runtime: ral_core::Runtime,
        dress: impl FnOnce(&mut ral_core::Shell) + 'static,
    ) -> ral_core::carrier::IdentityTransport {
        let temp = std::env::temp_dir();
        super::engine_at(
            &ral_core::protocol::Attach::new(
                super::TEST_TAG,
                ral_core::path::EnginePath::Host(temp),
            ),
            runtime,
            dress,
        )
    }
}

/// Dispatch a native directly, as session boot does, without a machine around it.
pub(crate) fn dispatch_native_hook(
    host: &Arc<ReplHost>,
    runtime: ral_core::Runtime,
    entry: impl FnOnce(&mut ral_core::Shell) -> BuiltinEntry + 'static,
) -> IdentityTransport {
    let name = HookName::session(TEST_TAG);
    let engine = in_temp::engine(runtime, {
        let name = name.clone();
        move |shell| {
            let value = Value::builtin(Arc::new(entry(shell)));
            shell
                .register_hook(name, value, HookSignature::Block, DefaultPolicy::denied())
                .expect("register test hook");
        }
    });
    let run = Run::foreground(
        Program::Hook {
            name,
            args: Vec::new(),
        },
        SourceOrigin::named("<test hook>"),
    );
    let report = host.dispatch(&engine, run, &until_a_signal());
    assert!(
        matches!(
            report,
            Ok(Report::Ran(RunResult {
                ending: Ending::Ok(_),
                ..
            }))
        ),
        "native hook did not settle successfully: {report:?}"
    );
    engine
}

// ── The plugin bench ─────────────────────────────────────────────────────
// An engine with a `record` sink, booted from an rc as the boot builtin
// sources one, so every hook is held by the rc's type.

/// A test-only sink base frame: `record` appends its argument values into
/// the shared vector, so a hook handler's projections out of the event
/// record become observable.
fn sink_builtin(sink: Arc<Mutex<Vec<Value>>>) -> BuiltinEntry {
    BuiltinEntry::argv(
        Cow::Borrowed("record"),
        ArgvAdmits::Printable,
        "record: test sink appending its arguments.",
        BuiltinBody::Captured(Arc::new(move |args, _mooring, _shell| {
            sink.lock().unwrap().extend(args.iter().cloned());
            Ok(Value::UNIT)
        })),
    )
}

pub(crate) fn unit_thunk(_: &mut ral_core::ty::Binders) -> ral_core::ty::Ty {
    use ral_core::typecheck::builtins::{pure, thunk};
    thunk(pure(ral_core::ty::Ty::unit()))
}

/// An engine carrying the sink builtin, its rc `rc` and then `plugins.ral`,
/// `plugins`, sourced inside a dispatch to a REPL host, which is told of the
/// plugins' hooks; and the sink the builtin appends every call to.
pub(crate) fn booted(
    rc: &str,
    plugins: &str,
) -> (IdentityTransport, Arc<ReplHost>, Arc<Mutex<Vec<Value>>>) {
    let sink = Arc::new(Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rc");
    std::fs::write(&path, rc).unwrap();
    let text = rc.to_owned();
    let plugins_path = dir.path().join("plugins.ral");
    std::fs::write(&plugins_path, plugins).unwrap();
    let plugins = plugins.to_owned();
    let told = Arc::new(Mutex::new(Vec::new()));
    let seat = told.clone();
    let source = BuiltinEntry::new(
        Cow::Borrowed("_source-rc"),
        unit_thunk,
        "_source-rc  — test builtin sourcing the bench's startup files.",
        BuiltinBody::Captured(Arc::new(move |_, mooring, shell| {
            source_rc(&path, &text, mooring, shell)?;
            *seat.lock().unwrap() = source_plugins(&plugins_path, &plugins, mooring, shell)?;
            Ok(Value::UNIT)
        })),
    );
    let mut runtime = prelude_runtime();
    runtime.install_builtins(ED_BUILTINS);
    runtime.install_captured_builtins(&vec![sink_builtin(sink.clone())].into());
    let host = ReplHost::new();
    let t = dispatch_native_hook(&host, runtime, |_| source);
    host.install(std::mem::take(&mut *told.lock().unwrap()));
    (t, host, sink)
}

/// [`booted`] listing the plugins `hooks` name, in
/// first-appearance order, each handler written from its source.
pub(crate) fn dressed(
    hooks: &[(&str, HookEvent, &str)], // (plugin, event, handler source)
) -> (IdentityTransport, Arc<ReplHost>, Arc<Mutex<Vec<Value>>>) {
    let mut plugins: Vec<(&str, Vec<String>)> = Vec::new();
    for &(plugin, event, src) in hooks {
        let hook = format!("`{} {src}", <&str>::from(event));
        match plugins.iter_mut().find(|(name, _)| *name == plugin) {
            Some((_, hooks)) => hooks.push(hook),
            None => plugins.push((plugin, vec![hook])),
        }
    }
    let manifests = plugins
        .iter()
        .map(|(name, hooks)| format!("[name: {name}, adds: [{}]]", hooks.join(", ")))
        .collect::<Vec<_>>();
    let plugins = format!("[{}]", manifests.join(", "));
    booted(
        &ral_core::test_helper::rc_source(&[]),
        &ral_core::test_helper::plugins_source(&plugins),
    )
}
