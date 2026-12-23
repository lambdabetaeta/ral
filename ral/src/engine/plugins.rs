//! `plugins.ral`: its manifests judged whole, reading the shell only, then
//! installed.  Their type holds (SPEC §15.5), so only what it cannot say is
//! judged here.

use ral_core::data::FOValue;
use ral_core::data::datum::{Datum as _, UnsignedInt};
use ral_core::error::Error;
use ral_core::fact::{Reason, StateFailure};
use ral_core::own::UserFile;
use ral_core::path::XdgKind;
use ral_core::shell::runtime::{
    DefaultPolicy, Guard, HandlerEntry, Hook, HookEvent, HookName, HookSig, Mooring, Settled,
};
use ral_core::typecheck::Form;
use ral_core::{ListRef, MapRef, RegisterError, Shell, Value, View, io::terminal};
use std::path::Path;

use super::rc::source::{Stop, evaluated, or_default};
use crate::protocol::plugin::{KeySpec, PluginHook, Trigger, keybinding_refusal};

/// What came of a refused `plugins.ral`.
const NONE_INSTALLED: &str = "no plugin was installed";

/// Why a manifest's shape needs no check here.
const TYPED: &str = "the file's type holds every manifest (SPEC §15.5)";

/// Source `plugins.ral` after the rc: its plugins' hooks, for the host.  Its
/// `let`s stay its own.  None if the file is absent, and nothing is said.
pub(super) fn source_plugins_file(
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Vec<PluginHook>> {
    let Ok(file) = UserFile::xdg("ral", XdgKind::Config, "plugins.ral") else {
        return Ok(Vec::new());
    };
    match file.read() {
        Ok(Some(text)) => source_plugins(file.path(), text, mooring, shell),
        Ok(None) => Ok(Vec::new()),
        Err(e) => {
            terminal::cmd_error("ral", &format!("{e}; {NONE_INSTALLED}"));
            Ok(Vec::new())
        }
    }
}

/// Source the plugins file `text`, read from `path`: a failure is reported and
/// installs nothing.  `exit` ends the boot.
pub(crate) fn source_plugins(
    path: &Path,
    text: String,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Vec<PluginHook>> {
    let installed = install(path, text, mooring, shell);
    or_default(installed, path, NONE_INSTALLED, shell)
}

/// Judge every manifest, then commit them all.
fn install(
    path: &Path,
    text: String,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Result<Vec<PluginHook>, Stop> {
    let (_, file) = evaluated(path, text, Form::Plugins, mooring, shell)?;
    let View::Map(file) = file.view() else {
        unreachable!("{TYPED}")
    };
    let View::List(manifests) = field(file, "plugins").view() else {
        unreachable!("{TYPED}")
    };
    let refused = |e: Error| Stop::Refused(Box::new(e.into()));
    let plan = Plan::vet(manifests, shell).map_err(refused)?;
    shell
        .set_hooks(plan.hooks)
        .map_err(|e| refused(e.into_error()))?;
    for entry in plan.handlers {
        shell.commit_handler(entry);
    }
    Ok(plan.told)
}

/// What the plugins add to the session, judged.
#[derive(Default)]
struct Plan {
    /// The hooks as the host is told them; `hooks` holds their handlers.
    told: Vec<PluginHook>,
    hooks: Vec<(HookName, Hook)>,
    handlers: Vec<HandlerEntry>,
}

impl Plan {
    /// Judge `manifests` in list order.  A refusal names its plugin.
    fn vet(manifests: ListRef<'_>, shell: &Shell) -> Result<Self, Error> {
        let mut plan = Self::default();
        for (place, manifest) in manifests.iter().enumerate() {
            let View::Map(manifest) = manifest.view() else {
                unreachable!("{TYPED}")
            };
            let plugin = text(manifest, "name");
            let View::List(adds) = field(manifest, "adds").view() else {
                unreachable!("{TYPED}")
            };
            for entry in adds.iter() {
                plan.add(&plugin, place, entry, shell)
                    .map_err(|e| e.with_context(format!("plugin '{plugin}'")))?;
            }
        }
        Ok(plan)
    }

    /// One tagged entry of the `adds:` of `plugin`, the `place`th in `plugins:`.
    fn add(
        &mut self,
        plugin: &str,
        place: usize,
        entry: &Value,
        shell: &Shell,
    ) -> Result<(), Error> {
        let View::Variant { label, payload } = entry.view() else {
            unreachable!("{TYPED}")
        };
        let (on, handler, policy) = match (label.as_ref(), payload.view()) {
            ("handlers", View::Map(handlers)) => {
                return handlers
                    .iter()
                    .try_for_each(|(name, handler)| self.handle(name, handler, shell));
            }
            ("key", View::Map(binding)) => {
                let spec = KeySpec {
                    key: text(binding, "key"),
                    guard: FOValue::try_from(field(binding, "guard"))
                        .ok()
                        .and_then(|data| Guard::decode(&data).ok())
                        .unwrap_or_else(|| unreachable!("{TYPED}")),
                };
                spec.bind().map_err(keybinding_refusal)?;
                let handler = field(binding, "handler");
                (Trigger::Key(spec), handler, DefaultPolicy::leased())
            }
            (event, _) => {
                let event = event
                    .parse::<HookEvent>()
                    .unwrap_or_else(|_| unreachable!("{TYPED}"));
                (Trigger::Event(event), payload, event_policy(event))
            }
        };
        let hook = PluginHook {
            plugin: plugin.into(),
            place: UnsignedInt(place),
            at: UnsignedInt(self.told.len() as u64),
            on,
        };
        let name = hook.name();
        let sig = HookSig::Hook {
            kind: label.to_string(),
        };
        let vetted =
            Hook::vet(&name, handler.clone(), sig, policy).map_err(RegisterError::into_error)?;
        self.hooks.push((name, vetted));
        self.told.push(hook);
        Ok(())
    }

    /// Take the command handler `name`, which nothing else may define.
    fn handle(&mut self, name: &str, handler: &Value, shell: &Shell) -> Result<(), Error> {
        if shell.has_handler(name) || self.handlers.iter().any(|entry| entry.name == name) {
            return Err(Error::new(Reason::State(Box::new(
                StateFailure::HandlerConflict(name.into()),
            ))));
        }
        let entry = HandlerEntry::vet(name.into(), handler.clone())
            .map_err(|e| e.with_context(format!("handler '{name}'")))?;
        self.handlers.push(entry);
        Ok(())
    }
}

fn field<'a>(record: MapRef<'a>, label: &str) -> &'a Value {
    record.get(label).unwrap_or_else(|| unreachable!("{TYPED}"))
}

fn text(record: MapRef<'_>, label: &str) -> String {
    let View::String(text) = field(record, label).view() else {
        unreachable!("{TYPED}")
    };
    text.to_string()
}

/// A hook on the editing path runs aside: nothing it does flows back into the
/// session, and what it writes would land in the line being edited.
fn event_policy(event: HookEvent) -> DefaultPolicy {
    match event {
        HookEvent::BufferChange | HookEvent::Complete => DefaultPolicy::captured().aside(),
        HookEvent::Prompt => DefaultPolicy::prompt(),
        HookEvent::PreExec | HookEvent::PostExec | HookEvent::Chpwd => DefaultPolicy::denied(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::engine::source_rc;
    use crate::protocol::failure::KeybindingFailure;
    use crate::testkit::{booted, eval, run_line};
    use ral_core::protocol::{Program, Run};
    use ral_core::shell::runtime::{InputMode, KeyPress, Keymap, Line};
    use ral_core::source::SourceOrigin;
    use ral_core::test_helper::{plugins_source, rc_source};

    /// The plan of the manifests `list` evaluates to, on a shell that holds
    /// the handler `kk`.
    fn planned(list: &str) -> Result<Plan, Error> {
        let mut shell = ral_core::test_helper::core_shell();
        let arm = eval(&mut shell, "{ |args| echo $args }");
        shell.commit_handler(HandlerEntry::vet("kk".into(), arm).expect("an arm"));
        let manifests = eval(&mut shell, list);
        let View::List(manifests) = manifests.view() else {
            panic!("a list of manifests")
        };
        Plan::vet(manifests, &shell)
    }

    /// A command handler that something else defines, the session or a plugin
    /// before, and a key that is none.
    #[test]
    fn a_refused_manifest_names_its_plugin() {
        let handler = |plugin, name| {
            format!("[name: {plugin}, adds: [`handlers [:, {name}: {{ |args| echo $args }}]]]")
        };
        let two = format!("{}, {}", handler("q", "mm"), handler("p", "mm"));
        let conflict =
            |name: &str| Reason::State(Box::new(StateFailure::HandlerConflict(name.into())));
        let shifted = KeybindingFailure::Notation {
            key: "shift-a".into(),
            cause: crate::protocol::keys::parse_key_notation("shift-a").unwrap_err(),
        };
        let key = "[name: p, adds: [`key [key: shift-a, guard: `always, handler: { |_| [] }]]]";
        for (manifests, reason) in [
            (&*handler("p", "kk"), conflict("kk")),
            (&*two, conflict("mm")),
            (key, keybinding_refusal(shifted).reason),
        ] {
            let error = planned(&format!("[{manifests}]")).err();
            let error = error.unwrap_or_else(|| panic!("accepted: {manifests}"));
            assert_eq!(error.reason, reason);
            assert_eq!(error.context(), Some("plugin 'p'"));
        }
    }

    /// One plugin twice, with two hooks on one event: each hook has a name of
    /// its own, in list order.
    #[test]
    fn hooks_are_told_in_list_order_under_names_of_their_own() {
        let p = "[name: p, adds: [`prompt { |s| return $s }, `prompt { |s| return $s }]]";
        let plan = planned(&format!("[{p}, {p}]")).unwrap();
        let told: Vec<_> = plan.told.iter().map(PluginHook::name).collect();
        let held: Vec<_> = plan.hooks.into_iter().map(|(name, _)| name).collect();
        assert_eq!(told, held);
        assert_eq!(held.len(), 4);
        assert!((1..4).all(|i| !held[..i].contains(&held[i])), "{held:?}");
    }

    /// A shell of the REPL's surface.
    fn repl_shell() -> Shell {
        ral_core::shell::boot::boot_shell(
            ral_core::io::terminal::TerminalState::default(),
            &crate::PRELUDE,
            &super::super::repl_surface(),
            ral_core::test_helper::process_cwd(),
        )
        .expect("a test host resolves its baseline")
    }

    /// `shipped.ral` exports each plugin beside it under the plugin's name,
    /// and all of them install together, at their defaults, in list order.
    #[test]
    fn every_shipped_plugin_installs_in_list_order() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins");
        let mut names = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "ral"))
            .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
            .filter(|name| name != "shipped")
            .collect::<Vec<_>>();
        names.sort();
        assert!(!names.is_empty(), "no plugins in {}", folder.display());
        let list = names
            .iter()
            .map(|name| match name.as_str() {
                // The one plugin that takes no options.
                "autosuggestion" => format!("$_shipped[{name}]"),
                _ => format!("!{{$_shipped[{name}] []}}"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let shipped = ral_core::path::shown(folder.join("shipped.ral"));
        let file = format!(
            "let _shipped = use {}\n{}",
            ral_core::syntax::quote_word(&shipped),
            plugins_source(&format!("[{list}]"))
        );
        let path = folder.join("plugins.ral");
        let told = source_plugins(&path, file, &Mooring::adrift(), &mut repl_shell()).unwrap();
        let mut installed: Vec<_> = told.into_iter().map(|h| h.plugin).collect();
        installed.dedup();
        assert_eq!(installed, names);
    }

    /// Each shipped plugin with options takes them as tags, from its defaults:
    /// the key it binds, or for `fzf-completion` the guard its trigger makes.
    /// The rc's `env:` and `let`s are seen.
    #[test]
    fn a_shipped_plugins_options_are_folded_from_its_defaults() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins");
        let shipped = ral_core::path::shown(folder.join("shipped.ral"));
        let rc = rc_source(&[("env", "[:, FZF_COMPLETION_TRIGGER: '%%']")]);
        let rc = format!("let mine = 'alt-y'\n{rc}");
        for (name, options, bound) in [
            ("fzf-cd", "[]", "alt-c"),
            ("fzf-cd", "[`key alt-d]", "alt-d"),
            ("fzf-files", "[]", "ctrl-t"),
            ("fzf-history", "[]", "ctrl-r"),
            ("zoxide", "[]", "alt-z"),
            ("zoxide", "[`key $mine]", "alt-y"),
            ("fzf-completion", "[]", "%%"),
            ("fzf-completion", "[`trigger '~~']", "~~"),
        ] {
            let file = format!(
                "let _shipped = use {}\n{}",
                ral_core::syntax::quote_word(&shipped),
                plugins_source(&format!("[!{{$_shipped[{name}] {options}}}]"))
            );
            let path = folder.join("plugins.ral");
            let (mut shell, adrift) = (repl_shell(), Mooring::adrift());
            source_rc(&folder.join("rc"), rc.clone(), &adrift, &mut shell).unwrap();
            let told = source_plugins(&path, file, &adrift, &mut shell).unwrap();
            let keys: Vec<_> = (told.into_iter())
                .filter_map(|hook| match hook.on {
                    Trigger::Key(spec) => Some(spec),
                    Trigger::Event(_) => None,
                })
                .collect();
            let [spec] = &keys[..] else {
                panic!("{name} {options}: {keys:?}")
            };
            if name == "fzf-completion" {
                let Guard::When(regex) = &spec.guard else {
                    panic!("{name}: {spec:?}")
                };
                assert!(regex.ends_with(&format!("{bound}$")), "{regex}");
            } else {
                assert_eq!(spec.key, bound, "{name} {options}");
            }
        }
    }

    /// Refused by its type, by its own run or by a manifest, the file installs
    /// nothing and publishes no `let`.
    #[test]
    fn a_refused_plugins_file_installs_nothing() {
        let good = "[name: p, adds: [`chpwd { |_| return () }, `handlers [:, hh: { |_| echo }]]]";
        let unkeyed = "[name: q, adds: [`key [key: shift-a, guard: `always, \
                       handler: { |_| [] }]]]";
        let dir = tempfile::tempdir().unwrap();
        for file in [
            plugins_source(&format!("[{good}, [name: q]]")),
            format!("fail boom\n{}", plugins_source(&format!("[{good}]"))),
            plugins_source(&format!("[{good}, {unkeyed}]")),
        ] {
            let mut shell = repl_shell();
            let file = format!("let began = true\n{file}");
            let path = dir.path().join("plugins.ral");
            let told = source_plugins(&path, file.clone(), &Mooring::adrift(), &mut shell).unwrap();
            assert!(told.is_empty(), "{file}");
            assert!(!shell.has_handler("hh"), "{file}");
            assert!(
                !shell.has_hook(&HookName::plugin("p", "chpwd", 0)),
                "{file}"
            );
            assert!(shell.scope_lookup("began").is_none(), "{file}");
        }
    }

    #[test]
    fn a_literal_manifest_keeps_its_handlers_captures() {
        let adds = "`handlers [:, custom: { |args| record $message }], \
                    `prompt { |_| return $message }, \
                    `key [key: ctrl-t, guard: `always, handler: { |_| record $message; return [] }]";
        let file = format!(
            "let message = 'kept'\n{}",
            plugins_source(&format!("[[name: p, adds: [{adds}]]]"))
        );
        let (t, host, sink) = booted(&rc_source(&[]), &file);
        run_line(&t, "custom");
        let press = KeyPress {
            line: Line::default(),
            key: "ctrl-t".into(),
            mode: InputMode::Insert,
            keymap: Keymap::Emacs,
        };
        for (hook, at, arg) in [
            ("prompt", 0, String::new().encode()),
            ("key ctrl-t", 1, press.encode()),
        ] {
            let program = Program::Hook {
                name: HookName::plugin("p", hook, at),
                args: vec![arg],
            };
            let run = Run::foreground(program, SourceOrigin::named("<test hook>"));
            let report = host.dispatch(&t, run).expect("attached");
            assert_eq!(report.code(), 0, "{report:?}");
        }
        assert_eq!(
            *sink.lock().unwrap(),
            [Value::string("kept"), Value::string("kept")]
        );
    }
}
