//! The plugin installer: the rc's manifests judged, then committed.
//!
//! [`vet`] makes every fallible judgement of every manifest, reading the
//! shell only, before the rc commits anything.  [`commit`] then tells the
//! host of each plugin and commits its hooks, handlers and ledger entry, none
//! of which can fail on the session.  Committed plugins live for the session.

use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::{PluginFailure, PluginFailureAlreadyLoaded, Reason, StateFailure};
use ral_core::shell::runtime::{
    Break, DefaultPolicy, HandlerEntry, Hook, HookEvent, HookName, HookSig, Mooring, Settled,
};
use ral_core::{ListRef, RegisterError, Shell, ValClos};

use super::super::enquiry::{Enquiry, PluginNote};
use super::super::errfmt::report_failed_load;
use super::manifest::{self, Manifest};

/// A vetted plugin: what the host is told, and what the engine commits.
pub(crate) struct Plugin {
    manifest: Manifest,
    hooks: Vec<(HookName, Hook)>,
    handlers: Vec<HandlerEntry>,
}

/// Judge the rc's manifests in list order, reading `shell` only.  Each must
/// parse, take a name no plugin holds, define no handler the session, the
/// rc's `handlers:` or an earlier manifest defines, and pass the hook and
/// handler gates.  Every refusal names its plugin.
pub(crate) fn vet(
    manifests: ListRef<'_>,
    rc_handlers: &[HandlerEntry],
    shell: &Shell,
) -> Result<Vec<Plugin>, Error> {
    manifests
        .iter()
        .try_fold(Vec::new(), |mut plugins: Vec<Plugin>, value| {
            let (manifest, (hook_closures, keybinding_closures, handlers)) =
                manifest::parse(value)?;
            let name = &manifest.name;
            if shell
                .plugin_loaded(name)
                .map_err(RegisterError::into_error)?
                || plugins.iter().any(|p| p.manifest.name == *name)
            {
                return Err(super::refusal(PluginFailure::AlreadyLoaded(
                    PluginFailureAlreadyLoaded { name: name.clone() },
                )));
            }
            let named = |e: Error| e.with_context(format!("plugin '{name}'"));
            let defined = |handler: &str| {
                shell.has_handler(handler)
                    || rc_handlers
                        .iter()
                        .chain(plugins.iter().flat_map(|p| &p.handlers))
                        .any(|entry| entry.name == handler)
            };
            if let Some((handler, _)) = handlers.iter().find(|(handler, _)| defined(handler)) {
                return Err(named(Error::new(Reason::State(Box::new(
                    StateFailure::HandlerConflict(handler.clone()),
                )))));
            }
            let events = manifest
                .hooks
                .iter()
                .zip(hook_closures)
                .map(|(&event, value)| {
                    let label = <&str>::from(event);
                    let (kind, policy) = hook_policy(event);
                    gate(shell, HookName::plugin(name, label), value, kind, policy)
                        .map_err(|e| named(e.with_context(format!("hook '{label}'"))))
                });
            let keybindings = manifest
                .keybindings
                .iter()
                .zip(keybinding_closures)
                .enumerate()
                .map(|(index, (spec, value))| {
                    let hook = HookName::plugin(name, format!("key#{index}"));
                    gate(shell, hook, value, "keybinding", DefaultPolicy::leased())
                        .map_err(|e| named(e.with_context(format!("keybinding '{}'", spec.key))))
                });
            let hooks = events.chain(keybindings).collect::<Result<_, _>>()?;
            let handlers = handlers
                .into_iter()
                .map(|(handler, value)| {
                    shell
                        .vet_handler(handler.clone(), value)
                        .map_err(|e| named(e.with_context(format!("handler '{handler}'"))))
                })
                .collect::<Result<_, _>>()?;
            plugins.push(Plugin {
                manifest,
                hooks,
                handlers,
            });
            Ok(plugins)
        })
}

/// A hook's kind, as its faults name it, and its default policy.  A
/// buffer-change or complete hook runs aside: nothing it does flows back into
/// the session.
fn hook_policy(event: HookEvent) -> (&'static str, DefaultPolicy) {
    match event {
        HookEvent::BufferChange | HookEvent::Complete => {
            (event.into(), DefaultPolicy::denied().aside())
        }
        HookEvent::Prompt => ("prompt hook", DefaultPolicy::denied_capture()),
        HookEvent::PreExec | HookEvent::PostExec | HookEvent::Chpwd => {
            (event.into(), DefaultPolicy::denied())
        }
    }
}

/// The hook gate, read-only: `value` vetted as the hook `name`, which no
/// hook holds, as [`Shell::set_hooks`] would replace it.
fn gate(
    shell: &Shell,
    name: HookName,
    value: ValClos,
    kind: &str,
    policy: DefaultPolicy,
) -> Result<(HookName, Hook), Error> {
    if shell.has_hook(&name) {
        return Err(RegisterError::AlreadyRegistered { name }.into_error());
    }
    shell
        .vet_hook(&name, value, HookSig::Hook { kind: kind.into() }, policy)
        .map(|hook| (name, hook))
        .map_err(RegisterError::into_error)
}

/// Install `plugins` in list order, each told to the host before it is
/// committed.  A host refusal is reported and ends the installation: that
/// plugin and those after it are not installed, and the rc's settings stay.
pub(crate) fn commit(plugins: Vec<Plugin>, mooring: &Mooring, shell: &mut Shell) -> Settled<()> {
    for plugin in plugins {
        let note = Enquiry::Plugin(PluginNote::Loaded(plugin.manifest.clone())).encode();
        match shell.enquire(mooring, note) {
            Ok(_) => settle(plugin, shell).map_err(RegisterError::into_error)?,
            Err(Break::Error(e)) => {
                let what = format!("plugin '{}'", plugin.manifest.name);
                let fate = "it and the plugins after it were not installed";
                report_failed_load(shell, &what, &e, Some(fate));
                return Ok(());
            }
            Err(escape) => return Err(escape),
        }
    }
    Ok(())
}

/// The committing half: fails only on a shell that is not the session.
fn settle(
    Plugin {
        manifest,
        hooks,
        handlers,
    }: Plugin,
    shell: &mut Shell,
) -> Result<(), RegisterError> {
    shell.set_hooks(hooks)?;
    for entry in handlers {
        shell.commit_handler(entry);
    }
    shell.commit_plugin(manifest.name)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::repl::host::ReplHost;
    use crate::repl::plugin::manifest::LoadedPlugin;
    use crate::repl::plugin::{PluginRuntime, lock};
    use ral_core::View;
    use ral_core::builtin::{BuiltinBody, BuiltinEntry};
    use ral_core::fact::{HostFailure, KeybindingFailure, PluginFailureRepeatedHook, RalFailure};
    use std::borrow::Cow;
    use std::sync::{Arc, Mutex};

    /// `vet` of the manifests `list` evaluates to, beside an rc whose
    /// `handlers:` defines `ll`.  `vet` reads the shell only, so a refusal
    /// leaves it as it was.
    fn vetted(list: &str) -> Result<Vec<Plugin>, Error> {
        vetted_on(ral_core::test_helper::core_shell(), list)
    }

    /// [`vetted`], on `shell`.
    fn vetted_on(mut shell: Shell, list: &str) -> Result<Vec<Plugin>, Error> {
        let manifests = crate::repl::eval(&mut shell, list);
        let ll = crate::repl::eval(&mut shell, "{ |args| echo $args }");
        let rc = shell.vet_handler("ll".into(), ll).expect("an arm");
        let View::List(manifests) = manifests.view() else {
            panic!("a list of manifests")
        };
        vet(manifests, &[rc], &shell)
    }

    fn manifest(name: &str, handlers: &str, hooks: &str, keybindings: &str) -> String {
        format!("[name: {name}, handlers: {handlers}, hooks: {hooks}, keybindings: {keybindings}]")
    }

    #[test]
    fn vet_refuses_each_judgement_naming_its_plugin() {
        let hook = "`chpwd { |_e| return () }";
        let repeated = manifest("p", "[:]", &format!("[{hook}, {hook}]"), "[]");
        let Err(error) = vetted(&format!("[{repeated}]")) else {
            panic!("a repeated event is refused")
        };
        assert_eq!(
            error.reason,
            super::super::refusal(PluginFailure::RepeatedHook(PluginFailureRepeatedHook {
                plugin: "p".into(),
                event: "chpwd".into(),
            }))
            .reason
        );

        let p = manifest("p", "[:]", "[]", "[]");
        let Err(error) = vetted(&format!("[{p}, {p}]")) else {
            panic!("a repeated name is refused")
        };
        assert_eq!(
            error.reason,
            super::super::refusal(PluginFailure::AlreadyLoaded(PluginFailureAlreadyLoaded {
                name: "p".into(),
            }))
            .reason
        );

        for list in [
            format!(
                "[{}]",
                manifest("p", "[:, ll: { |args| echo $args }]", "[]", "[]")
            ),
            format!(
                "[{}, {}]",
                manifest("q", "[:, mm: { |args| echo $args }]", "[]", "[]"),
                manifest("p", "[:, mm: { |args| echo $args }]", "[]", "[]")
            ),
        ] {
            let Err(error) = vetted(&list) else {
                panic!("a handler defined twice is refused: {list}")
            };
            assert!(
                matches!(&error.reason, Reason::State(failure)
                    if matches!(failure.as_ref(), StateFailure::HandlerConflict(_))),
                "{error:?}"
            );
            assert_eq!(error.context(), Some("plugin 'p'"));
        }

        let binding = "[[key: shift-a, guard: `always, handler: { |_e| return () }]]";
        let Err(error) = vetted(&format!("[{}]", manifest("p", "[:]", "[]", binding))) else {
            panic!("bad key notation is refused")
        };
        assert!(
            matches!(&error.reason, Reason::Host(host)
            if matches!(host.as_ref(), HostFailure::Ral(RalFailure::Keybinding(
                KeybindingFailure::Notation(_)
            )))),
            "{error:?}"
        );
        assert_eq!(error.context(), Some("plugin 'p'"));
    }

    /// A hook the engine already holds, not by any plugin's ledger entry,
    /// is not replaced: an event's and a keybinding's alike.
    #[test]
    fn vet_refuses_a_hook_name_the_engine_holds() {
        let binding = "[[key: alt-q, guard: `always, handler: { |_e| return () }]]";
        for (held, manifest, at) in [
            (
                "prompt",
                manifest("p", "[:]", "[`prompt { |s| return $s }]", "[]"),
                "hook 'prompt'",
            ),
            (
                "key#0",
                manifest("p", "[:]", "[]", binding),
                "keybinding 'alt-q'",
            ),
        ] {
            let mut shell = ral_core::test_helper::core_shell();
            let name = HookName::plugin("p", held);
            let value = crate::repl::eval(&mut shell, "{ |_| return () }");
            let sig = HookSig::Hook { kind: held.into() };
            shell
                .register_hook(name.clone(), value, sig, DefaultPolicy::denied())
                .expect("a free name");
            let Err(error) = vetted_on(shell, &format!("[{manifest}]")) else {
                panic!("a held hook name is refused: {held}")
            };
            assert_eq!(
                error.reason,
                RegisterError::AlreadyRegistered { name }
                    .into_error()
                    .reason
            );
            assert_eq!(error.context(), Some(format!("plugin 'p': {at}").as_str()));
        }
    }

    /// Every plugin ral ships installs, at no options, beside the others,
    /// in list order.
    #[test]
    fn every_shipped_plugin_installs_in_list_order() {
        let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins");
        let mut paths = std::fs::read_dir(&shipped)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "ral"))
            .collect::<Vec<_>>();
        paths.sort();
        assert!(!paths.is_empty(), "no plugins in {}", shipped.display());
        let options = paths
            .iter()
            .map(|p| (p.as_path(), "[:]"))
            .collect::<Vec<_>>();
        let (_t, host, _) = super::harness::booted(&super::harness::listing(&options));
        let installed = lock(&host.runtime)
            .plugins
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>();
        let names = paths
            .iter()
            .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(installed, names);
    }

    /// What of a plugin the engine holds: its ledger entry, its `chpwd`
    /// hook, its handler `<name>-h`.
    type Held = (bool, bool, bool);

    /// Vet and commit plugins `names`, each with a `chpwd` hook and a
    /// handler, inside a dispatch to a REPL host already holding a plugin
    /// named `held`: the host's plugins after, and what of each of `names`
    /// the engine holds.
    fn committed(names: &'static [&'static str], held: &str) -> (Vec<String>, Vec<Held>) {
        let list = names
            .iter()
            .map(|name| {
                let handlers = format!("[:, {name}-h: {{ |args| echo $args }}]");
                manifest(name, &handlers, "[`chpwd { |_e| return () }]", "[]")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let manifests: Arc<Mutex<Option<ValClos>>> = Arc::default();
        let installed: Arc<Mutex<Vec<Held>>> = Arc::default();
        let entry = BuiltinEntry::new(
            Cow::Borrowed("_commit"),
            super::harness::unit_thunk,
            "_commit  — test builtin vetting and committing manifests.",
            BuiltinBody::Captured(Arc::new({
                let (manifests, installed) = (manifests.clone(), installed.clone());
                move |_, mooring, shell| {
                    let value = manifests.lock().unwrap().take().expect("committed once");
                    let View::List(list) = value.view() else {
                        panic!("a list of manifests")
                    };
                    let plugins = vet(list, &[], shell).expect("sound manifests");
                    commit(plugins, mooring, shell)?;
                    *installed.lock().unwrap() = names
                        .iter()
                        .map(|name| {
                            (
                                shell.plugin_loaded(name).unwrap(),
                                shell.has_hook(&HookName::plugin(*name, "chpwd")),
                                shell.has_handler(&format!("{name}-h")),
                            )
                        })
                        .collect();
                    Ok(ValClos::UNIT)
                }
            })),
        );
        let mut runtime = crate::repl::prelude_runtime();
        runtime.install_captured_builtins(&vec![entry].into());
        let t = crate::repl::in_temp::engine(runtime, move |shell| {
            *manifests.lock().unwrap() = Some(crate::repl::eval(shell, &format!("[{list}]")));
        });
        let held = Manifest {
            name: held.into(),
            hooks: Vec::new(),
            keybindings: Vec::new(),
        };
        let host_runtime = Arc::new(Mutex::new(PluginRuntime::default()));
        lock(&host_runtime).plugins = vec![LoadedPlugin::admit(held).expect("admit")];
        let host = ReplHost::new(host_runtime);
        let _ = host.dispatch(&t, crate::repl::exec::line_run("_commit"), None);
        let plugins = lock(&host.runtime)
            .plugins
            .iter()
            .map(|p| p.name.clone())
            .collect();
        (plugins, installed.lock().unwrap().clone())
    }

    #[test]
    fn commit_installs_in_list_order() {
        assert_eq!(
            committed(&["p", "q"], "x"),
            (
                vec!["x".into(), "p".into(), "q".into()],
                vec![(true, true, true); 2]
            )
        );
    }

    #[test]
    fn a_host_refusal_leaves_its_plugin_and_those_after_it_uninstalled() {
        assert_eq!(
            committed(&["p", "q", "r"], "q"),
            (
                vec!["q".into(), "p".into()],
                vec![
                    (true, true, true),
                    (false, false, false),
                    (false, false, false)
                ]
            )
        );
    }
}

/// A plugin bench: an engine with a `record` sink, booted from an rc as the
/// boot builtin sources one, so every hook is held by the rc's type.
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(in crate::repl) mod harness {
    use super::*;
    use crate::repl::host::ReplHost;
    use ral_core::builtin::{BuiltinBody, BuiltinEntry};
    use ral_core::carrier::IdentityTransport;
    use std::borrow::Cow;
    use std::sync::{Arc, Mutex};

    /// A test-only sink base frame: `record` appends its argument values into
    /// the shared vector, so a hook handler's projections out of the event
    /// record become observable.
    fn sink_builtin(sink: Arc<Mutex<Vec<ValClos>>>) -> BuiltinEntry {
        BuiltinEntry::base_frame(
            Cow::Borrowed("record"),
            "record: test sink appending its arguments.",
            BuiltinBody::Captured(Arc::new(move |args, _mooring, _shell| {
                sink.lock().unwrap().extend(args.iter().cloned());
                Ok(ValClos::UNIT)
            })),
        )
    }

    pub(super) fn unit_thunk(_: &mut ral_core::ty::Binders) -> ral_core::ty::Ty {
        use ral_core::typecheck::builtins::{pure, thunk};
        thunk(pure(ral_core::ty::Ty::unit()))
    }

    /// An engine carrying the sink builtin, its rc `rc` sourced inside a
    /// dispatch to a REPL host, which is told of its plugins; and the sink
    /// the builtin appends every call to.
    pub(in crate::repl) fn booted(
        rc: &str,
    ) -> (IdentityTransport, Arc<ReplHost>, Arc<Mutex<Vec<ValClos>>>) {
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
                crate::repl::config::source::source_rc(&path, text.clone(), mooring, shell)?;
                Ok(ValClos::UNIT)
            })),
        );
        let mut runtime = crate::repl::prelude_runtime();
        runtime.install_builtins(crate::repl::ED_BUILTINS);
        runtime.install_captured_builtins(&vec![sink_builtin(sink.clone()), source].into());
        let t = crate::repl::in_temp::engine(runtime, |_| {});
        let host = ReplHost::new(Arc::default());
        let _ = host.dispatch(&t, crate::repl::exec::line_run("_source-rc"), None);
        (t, host, sink)
    }

    /// An rc linking each module of `plugins` and listing its manifest at
    /// its options, in order.
    pub(in crate::repl) fn listing(plugins: &[(&std::path::Path, &str)]) -> String {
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
    pub(in crate::repl) fn dressed(
        hooks: &[(&str, HookEvent, &str)], // (plugin, event, handler source)
    ) -> (IdentityTransport, Arc<ReplHost>, Arc<Mutex<Vec<ValClos>>>) {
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
}
