//! Test engines, hosts and rc benches that both halves of the binary share.

use crate::engine::{ED_BUILTINS, source_rc};
use crate::repl::{ReplHost, line_run};
use ral_core::Value;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::IdentityTransport;
use ral_core::shell::runtime::HookEvent;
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

/// Core's surface with the REPL's prelude seated: the runtime a test engine
/// takes when its code reads prelude names.
pub(crate) fn prelude_runtime() -> ral_core::Runtime {
    ral_core::shell::boot::boot_runtime(
        ral_core::io::terminal::TerminalState::default(),
        &crate::PRELUDE,
        &ral_core::HostSurface::default(),
    )
    .expect("a test host resolves its baseline")
}

/// Boot an identity engine at `attach`, over a root on `runtime` that `dress`
/// fits out.
///
/// A recipe is a `fn`, so `runtime` and `dress` reach it through this thread:
/// `boot` runs the recipe on the calling one.
pub(crate) fn engine_at(
    attach: &ral_core::protocol::Attach,
    runtime: ral_core::Runtime,
    dress: impl FnOnce(&mut ral_core::Shell) + 'static,
) -> IdentityTransport {
    use ral_core::engine::EngineInstaller;
    use std::cell::Cell;
    type Dress = Box<dyn FnOnce(&mut ral_core::Shell)>;
    thread_local! {
        static RUNTIME: Cell<Option<ral_core::Runtime>> = const { Cell::new(None) };
        static DRESS: Cell<Option<Dress>> = const { Cell::new(None) };
    }
    #[allow(
        clippy::unnecessary_wraps,
        reason = "must match EngineInstaller::runtime's signature, which can genuinely refuse"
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
        reason = "must match EngineInstaller::recipe's signature, which can genuinely refuse"
    )]
    fn dressed_recipe(
        _: &ral_core::protocol::Recipe,
        shell: &mut ral_core::Shell,
    ) -> Result<
        Option<ral_core::authority::policy::Grant<ral_core::authority::policy::Resolved>>,
        ral_core::error::Error,
    > {
        if let Some(dress) = DRESS.take() {
            dress(shell);
        }
        Ok(None)
    }
    static INSTALLERS: [EngineInstaller; 1] = [EngineInstaller {
        tag: TEST_TAG,
        runtime: test_runtime,
        recipe: dressed_recipe,
        narrow: |_, _| {
            Err(ral_core::error::Error::new(ral_core::fact::Reason::State(
                Box::new(ral_core::fact::StateFailure::NoChildEngines),
            )))
        },
    }];
    RUNTIME.set(Some(runtime));
    DRESS.set(Some(Box::new(dress)));
    IdentityTransport::boot(&INSTALLERS, attach).expect("a test engine boots")
}

/// Dispatch `src` as an input line under the mute host.
pub(crate) fn run_line(t: &dyn ral_core::carrier::Transport, src: &str) {
    ral_core::carrier::dispatch_to_report(t, line_run(src), Arc::new(()), None)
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
                ral_core::path::EnginePath::Host(temp.clone()),
                ral_core::path::EnginePath::Host(temp),
            ),
            runtime,
            dress,
        )
    }
}

// ── The plugin bench ─────────────────────────────────────────────────────
// An engine with a `record` sink, booted from an rc as the boot builtin
// sources one, so every hook is held by the rc's type.

/// A test-only sink base frame: `record` appends its argument values into
/// the shared vector, so a hook handler's projections out of the event
/// record become observable.
fn sink_builtin(sink: Arc<Mutex<Vec<Value>>>) -> BuiltinEntry {
    BuiltinEntry::base_frame(
        Cow::Borrowed("record"),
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

/// An engine carrying the sink builtin, its rc `rc` sourced inside a
/// dispatch to a REPL host, which is told of its plugins; and the sink
/// the builtin appends every call to.
pub(crate) fn booted(rc: &str) -> (IdentityTransport, Arc<ReplHost>, Arc<Mutex<Vec<Value>>>) {
    let sink = Arc::new(Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rc");
    std::fs::write(&path, rc).unwrap();
    let text = rc.to_owned();
    let source = BuiltinEntry::new(
        Cow::Borrowed("_source-rc"),
        unit_thunk,
        "_source-rc  — test builtin sourcing the bench's rc.",
        BuiltinBody::Captured(Arc::new(move |_, mooring, shell| {
            source_rc(&path, text.clone(), mooring, shell)?;
            Ok(Value::UNIT)
        })),
    );
    let mut runtime = prelude_runtime();
    runtime.install_builtins(ED_BUILTINS);
    runtime.install_captured_builtins(&vec![sink_builtin(sink.clone()), source].into());
    let t = in_temp::engine(runtime, |_| {});
    let host = ReplHost::new(Arc::default());
    let _ = host.dispatch(&t, line_run("_source-rc"), None);
    (t, host, sink)
}

/// An rc linking each module of `plugins` and listing its manifest at
/// its options, in order.
pub(crate) fn listing(plugins: &[(&std::path::Path, &str)]) -> String {
    let (links, elements): (String, Vec<_>) = (plugins.iter().enumerate())
        .map(|(i, (path, options))| {
            let shown = ral_core::path::shown(path);
            (
                format!("let _p{i} = use {}\n", ral_core::syntax::quote_word(&shown)),
                format!("!{{$_p{i}[plugin] {options}}}"),
            )
        })
        .unzip();
    let list = format!("[{}]", elements.join(", "));
    links + &ral_core::test_helper::rc_source(&[("plugins", &list)])
}

/// [`booted`] from an rc listing the plugins `hooks` name, in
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
        .map(|(name, hooks)| {
            format!(
                "[name: {name}, handlers: [:], hooks: [{}], keybindings: []]",
                hooks.join(", ")
            )
        })
        .collect::<Vec<_>>();
    let plugins = format!("[{}]", manifests.join(", "));
    booted(&ral_core::test_helper::rc_source(&[("plugins", &plugins)]))
}
