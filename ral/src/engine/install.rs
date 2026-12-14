//! The plugin installer: the rc's manifests judged, then committed.
//!
//! A manifest is an element of the rc's `plugins:` list, of the manifest's
//! type (SPEC §15.5). It parses into the first-order [`Manifest`] the host is
//! told, plus the closures the installer vets and commits itself.
//!
//! [`vet`] makes every fallible judgement of every manifest, reading the
//! shell only, before the rc commits anything.  [`commit`] then tells the
//! host of each plugin and commits its hooks, handlers and ledger entry, none
//! of which can fail on the session.  Committed plugins live for the session.

use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::{
    PluginFailure, PluginFailureAlreadyLoaded, PluginFailureRepeatedHook, Reason, StateFailure,
};
use ral_core::shell::runtime::{
    Break, DefaultPolicy, Guard, HandlerEntry, Hook, HookEvent, HookName, HookSig, Mooring, Settled,
};
use ral_core::{ListRef, RegisterError, Shell, VClosRef, ValClos, View};

use super::report_failed_load;
use crate::protocol::enquiry::Enquiry;
use crate::protocol::manifest::{KeySpec, Manifest, keybinding_refusal, refusal};

/// Why a manifest's shape needs no check here.
const TYPED: &str = "the rc's type holds every manifest (SPEC §15.5)";

/// A manifest's handlers, unvetted: its hooks' and its keybindings' in the
/// order of [`Manifest::hooks`] and [`Manifest::keybindings`], then its named
/// handlers.
type Closures = (Vec<ValClos>, Vec<ValClos>, Vec<(String, ValClos)>);

/// Split a manifest into the first-order part the host is told and its
/// closures, refusing an event listed twice and an ill-formed keybinding.
fn parse(value: VClosRef<'_>) -> Result<(Manifest, Closures), Error> {
    let View::Map(fields) = value.view() else {
        unreachable!("{TYPED}")
    };
    let field = |label| fields.get(label).unwrap_or_else(|| unreachable!("{TYPED}"));
    let View::String(name) = field("name").view() else {
        unreachable!("{TYPED}")
    };
    let name = name.to_string();
    let (hooks, hook_closures) = parse_hooks(&name, field("hooks"))?;
    let (keybindings, keybinding_closures) = parse_keybindings(field("keybindings"))
        .map_err(|e| e.with_context(format!("plugin '{name}'")))?;
    let View::Map(handlers) = field("handlers").view() else {
        unreachable!("{TYPED}")
    };
    let handlers = handlers
        .iter()
        .map(|(handler, value)| (handler.to_owned(), value.into_owned()))
        .collect();
    let manifest = Manifest {
        name,
        hooks,
        keybindings,
    };
    Ok((manifest, (hook_closures, keybinding_closures, handlers)))
}

/// Each `` `event handler `` of `hooks:`, an event at most once.
fn parse_hooks(plugin: &str, hooks: VClosRef<'_>) -> Result<(Vec<HookEvent>, Vec<ValClos>), Error> {
    let View::List(hooks) = hooks.view() else {
        unreachable!("{TYPED}")
    };
    hooks.iter().try_fold(
        (Vec::new(), Vec::new()),
        |(mut events, mut closures), hook| {
            let View::Variant { label, payload } = hook.view() else {
                unreachable!("{TYPED}")
            };
            let event = label
                .as_ref()
                .parse::<HookEvent>()
                .unwrap_or_else(|_| unreachable!("{TYPED}"));
            if events.contains(&event) {
                return Err(refusal(PluginFailure::RepeatedHook(
                    PluginFailureRepeatedHook {
                        plugin: plugin.into(),
                        event: <&str>::from(event).into(),
                    },
                )));
            }
            events.push(event);
            closures.push(payload.into_owned());
            Ok((events, closures))
        },
    )
}

/// Each binding of `keybindings:`, its key and guard bound as the host will.
fn parse_keybindings(entries: VClosRef<'_>) -> Result<(Vec<KeySpec>, Vec<ValClos>), Error> {
    let View::List(entries) = entries.view() else {
        unreachable!("{TYPED}")
    };
    entries
        .iter()
        .map(|entry| {
            let View::Map(entry) = entry.view() else {
                unreachable!("{TYPED}")
            };
            let field = |label| entry.get(label).unwrap_or_else(|| unreachable!("{TYPED}"));
            let View::String(key) = field("key").view() else {
                unreachable!("{TYPED}")
            };
            let guard = FOValue::try_from(field("guard"))
                .ok()
                .and_then(|data| Guard::decode(&data).ok())
                .unwrap_or_else(|| unreachable!("{TYPED}"));
            let spec = KeySpec {
                key: key.to_string(),
                guard,
            };
            spec.bind().map_err(keybinding_refusal)?;
            Ok((spec, field("handler").into_owned()))
        })
        .collect()
}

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
            let (manifest, (hook_closures, keybinding_closures, handlers)) = parse(value)?;
            let name = &manifest.name;
            if shell
                .plugin_loaded(name)
                .map_err(RegisterError::into_error)?
                || plugins.iter().any(|p| p.manifest.name == *name)
            {
                return Err(refusal(PluginFailure::AlreadyLoaded(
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
                    HandlerEntry::vet(handler.clone(), value)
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
    Hook::vet(&name, value, HookSig::Hook { kind: kind.into() }, policy)
        .map(|hook| (name, hook))
        .map_err(RegisterError::into_error)
}

/// Install `plugins` in list order, each told to the host before it is
/// committed.  A host refusal is reported and ends the installation: that
/// plugin and those after it are not installed, and the rc's settings stay.
pub(crate) fn commit(plugins: Vec<Plugin>, mooring: &Mooring, shell: &mut Shell) -> Settled<()> {
    for plugin in plugins {
        let note = Enquiry::Plugin(plugin.manifest.clone()).encode();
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
    use crate::repl::{PluginRuntime, ReplHost, line_run, lock};
    use crate::testkit::{booted, eval, in_temp, listing, prelude_runtime, unit_thunk};
    use ral_core::builtin::{BuiltinBody, BuiltinEntry};
    use ral_core::fact::{
        HostFailure, KeybindingFailure, KeybindingFailureNotation, KeybindingFailureSequencePrefix,
        KeybindingFailureUnguardedBuiltinShadow, RalFailure,
    };
    use ral_core::ir::Env;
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
        let manifests = eval(&mut shell, list);
        let ll = eval(&mut shell, "{ |args| echo $args }");
        let rc = HandlerEntry::vet("ll".into(), ll).expect("an arm");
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
            refusal(PluginFailure::RepeatedHook(PluginFailureRepeatedHook {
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
            refusal(PluginFailure::AlreadyLoaded(PluginFailureAlreadyLoaded {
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
            let value = eval(&mut shell, "{ |_| return () }");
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
        let (_t, host, _) = booted(&listing(&options));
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
            unit_thunk,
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
        let mut runtime = prelude_runtime();
        runtime.install_captured_builtins(&vec![entry].into());
        let t = in_temp::engine(runtime, move |shell| {
            *manifests.lock().unwrap() = Some(eval(shell, &format!("[{list}]")));
        });
        let held = Manifest {
            name: held.into(),
            hooks: Vec::new(),
            keybindings: Vec::new(),
        };
        let host_runtime = Arc::new(Mutex::new(PluginRuntime::default()));
        lock(&host_runtime).admit(held).expect("admit");
        let host = ReplHost::new(host_runtime);
        let _ = host.dispatch(&t, line_run("_commit"), None);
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

    fn keybinding_reason(error: &Error) -> &KeybindingFailure {
        let Reason::Host(host) = &error.reason else {
            panic!("expected host refusal")
        };
        let HostFailure::Ral(RalFailure::Keybinding(cause)) = host.as_ref() else {
            panic!("expected keybinding refusal")
        };
        assert_eq!(error.hints(), []);
        assert!(error.context().is_none());
        cause
    }

    #[test]
    fn a_literal_manifest_keeps_its_handlers_captures() {
        let mut shell = ral_core::test_helper::core_shell();
        let value = eval(
            &mut shell,
            "let message = 'kept'; return [name: p, handlers: [:, custom: { |args| return $message }], hooks: [`prompt { |_event| return $message }], keybindings: [[key: ctrl-t, guard: `always, handler: { |_event| return $message }]]]",
        );
        let (manifest, (hooks, keybindings, handlers)) = parse(VClosRef::from(&value)).unwrap();
        assert_eq!(manifest.name, "p");
        assert_eq!(manifest.hooks, [HookEvent::Prompt]);
        assert_eq!(manifest.keybindings.len(), 1);
        let mut shell = ral_core::test_helper::core_shell();
        for handler in hooks
            .into_iter()
            .chain(keybindings)
            .chain(handlers.into_iter().map(|(_, handler)| handler))
        {
            let result = ral_core::shell::evaluator::apply(
                &handler,
                vec![ValClos::UNIT],
                &ral_core::shell::runtime::Mooring::adrift(),
                &mut shell,
            )
            .unwrap();
            assert_eq!(result, ValClos::string("kept"));
        }
    }

    /// A closed block handler for well-formed keybinding entries.
    fn dummy_block() -> ValClos {
        ValClos::thunk(
            Arc::new(ral_core::source::Spanned::synthetic(
                ral_core::ir::CompKind::Return(ral_core::ir::Val::Unit),
            )),
            &Env::EMPTY,
        )
    }

    fn parse_entry(entry: &ValClos) -> Result<(Vec<KeySpec>, Vec<ValClos>), Error> {
        parse_keybindings(VClosRef::from(&ValClos::list(vec![entry.clone()])))
    }

    fn keybinding_entry(key: &str, guard: Guard) -> ValClos {
        ValClos::map(vec![
            ("key".into(), ValClos::string(key)),
            ("handler".into(), dummy_block()),
            ("guard".into(), ValClos::from(guard.encode())),
        ])
    }

    fn when(pattern: &str) -> Guard {
        Guard::When(pattern.into())
    }

    /// An invalid guard regex is a load error naming the key.
    #[test]
    fn invalid_guard_regex_is_load_error() {
        let err = parse_entry(&keybinding_entry("ctrl-t", when("(")))
            .expect_err("malformed regex must be rejected");
        assert!(
            err.describe().contains("ctrl-t") && err.describe().contains("guard"),
            "error should name the key and the guard, got: {}",
            err.describe()
        );
    }

    /// An unguarded binding on a chord with a ral-owned built-in action is
    /// rejected — tab/completion is one instance of the general rule.
    #[test]
    fn unguarded_builtin_chord_is_load_error() {
        use ral_core::fact::BuiltinKeyAction;
        for (key, action) in [
            ("tab", BuiltinKeyAction::Completion),
            ("enter", BuiltinKeyAction::AcceptLine),
            ("up", BuiltinKeyAction::HistoryNavigation),
            ("t", BuiltinKeyAction::TextInsertion),
        ] {
            let err = parse_entry(&keybinding_entry(key, Guard::Always)).unwrap_err();
            assert_eq!(
                keybinding_reason(&err),
                &KeybindingFailure::UnguardedBuiltinShadow(
                    KeybindingFailureUnguardedBuiltinShadow {
                        key: key.into(),
                        action
                    }
                )
            );
            assert!(
                err.reason
                    .advice()
                    .iter()
                    .any(|hint| hint.contains("guard"))
            );
        }
    }

    /// The same chords parse with a guard: they compose with the built-in
    /// tail instead of shadowing it.
    #[test]
    fn guarded_builtin_chord_parses() {
        let (out, _) =
            parse_entry(&keybinding_entry("enter", when(r"^git "))).expect("guarded enter parses");
        assert_eq!(out.len(), 1);
    }

    /// Interrupt, EOF and the frontend's own keys, and sequences that extend
    /// or are extended by them, are reserved outright — a guard does not help.
    #[test]
    fn reserved_chords_are_rejected_guard_or_not() {
        for (key, guard) in [
            ("ctrl-c", when(r"\S")),
            ("ctrl-d", Guard::Always),
            ("ctrl-g", Guard::Always),
            ("ctrl-j", when(r"\S")),
            ("shift-enter", Guard::Always),
            ("alt-enter", when(r"\S")),
            ("ctrl-x ctrl-e", Guard::Always),
            ("ctrl-x", when(r"\S")),
            ("ctrl-x ctrl-e ctrl-f", Guard::Always),
        ] {
            let err = parse_entry(&keybinding_entry(key, guard))
                .expect_err("reserved chord must be rejected");
            assert!(
                err.describe().contains(key) && err.describe().contains("reserved"),
                "error should name the key as reserved, got: {}",
                err.describe()
            );
        }
    }

    /// A key sequence begins with plain ctrl-x, the prefix the editor leaves
    /// free; anything else is refused, guard or not.
    #[test]
    fn key_sequences_begin_with_ctrl_x() {
        let (out, _) = parse_entry(&keybinding_entry("ctrl-x ctrl-f", Guard::Always)).unwrap();
        assert_eq!(out.len(), 1);
        for key in ["escape escape", "ctrl-alt-x y"] {
            let err = parse_entry(&keybinding_entry(key, when("x"))).unwrap_err();
            assert_eq!(
                keybinding_reason(&err),
                &KeybindingFailure::SequencePrefix(KeybindingFailureSequencePrefix {
                    key: key.into()
                })
            );
            assert!(
                err.reason
                    .advice()
                    .iter()
                    .any(|hint| hint.contains("ctrl-x"))
            );
        }
    }

    /// Shift applies to named keys; for a character the shifted character is
    /// itself the key.
    #[test]
    fn shift_with_a_character_is_load_error() {
        let err = parse_entry(&keybinding_entry("shift-a", when("x"))).unwrap_err();
        assert!(
            matches!(keybinding_reason(&err), KeybindingFailure::Notation(KeybindingFailureNotation { cause: ral_core::fact::KeyNotationFailure::ShiftedCharacter(fact), .. }) if fact.character == "a" && !fact.control && !fact.alt)
        );
        assert!(err.reason.advice().iter().any(|hint| hint.contains("'A'")));
        parse_entry(&keybinding_entry("shift-f5", Guard::Always)).unwrap();
    }

    /// Reserved means exactly ctrl-c / ctrl-d: another modifier frees the chord.
    #[test]
    fn ctrl_alt_c_is_not_reserved() {
        parse_entry(&keybinding_entry("ctrl-alt-c", Guard::Always))
            .expect("ctrl-alt-c binds unguarded");
    }
}
