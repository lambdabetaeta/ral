//! The plugin installer: the rc's manifests judged into its plan.
//!
//! A manifest is an element of the rc's `plugins:` list, of the manifest's
//! type (SPEC §15.5), so only what the type cannot say is judged here.

use ral_core::data::FOValue;
use ral_core::data::datum::{Datum as _, UnsignedInt};
use ral_core::error::Error;
use ral_core::fact::{Reason, StateFailure};
use ral_core::shell::runtime::{DefaultPolicy, Guard, HandlerEntry, Hook, HookEvent, HookSig};
use ral_core::{ListRef, MapRef, RegisterError, Shell, Value, View};

use super::rc::RcPlan;
use crate::protocol::plugin::{KeySpec, PluginHook, Trigger, keybinding_refusal};

/// Why a manifest's shape needs no check here.
const TYPED: &str = "the rc's type holds every manifest (SPEC §15.5)";

impl RcPlan {
    /// Add what `manifests` list to the plan, in list order, reading `shell`
    /// only.  A refusal names its plugin.
    pub(crate) fn add_plugins(
        &mut self,
        manifests: ListRef<'_>,
        shell: &Shell,
    ) -> Result<(), Error> {
        for (place, manifest) in manifests.iter().enumerate() {
            let View::Map(manifest) = manifest.view() else {
                unreachable!("{TYPED}")
            };
            let plugin = text(manifest, "name");
            let View::List(adds) = field(manifest, "adds").view() else {
                unreachable!("{TYPED}")
            };
            for entry in adds.iter() {
                self.add(&plugin, place, entry, shell)
                    .map_err(|e| e.with_context(format!("plugin '{plugin}'")))?;
            }
        }
        Ok(())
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
            at: UnsignedInt(self.settings.plugins.len() as u64),
            on,
        };
        let name = hook.name();
        let sig = HookSig::Hook {
            kind: label.to_string(),
        };
        let vetted =
            Hook::vet(&name, handler.clone(), sig, policy).map_err(RegisterError::into_error)?;
        self.hooks.push((name, vetted));
        self.settings.plugins.push(hook);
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
    use ral_core::shell::runtime::{HookName, KeyPress, Line, Mooring};
    use ral_core::source::SourceOrigin;

    /// The plan of the manifests `list` evaluates to, beside an rc whose
    /// `handlers:` defines `ll`, on a shell that holds `kk`.
    fn planned(list: &str) -> Result<RcPlan, Error> {
        let mut shell = ral_core::test_helper::core_shell();
        let mut entry = |name: &str| {
            let arm = eval(&mut shell, "{ |args| echo $args }");
            HandlerEntry::vet(name.into(), arm).expect("an arm")
        };
        let (kk, ll) = (entry("kk"), entry("ll"));
        shell.commit_handler(kk);
        let manifests = eval(&mut shell, list);
        let View::List(manifests) = manifests.view() else {
            panic!("a list of manifests")
        };
        let mut plan = RcPlan::default();
        plan.handlers.push(ll);
        plan.add_plugins(manifests, &shell)?;
        Ok(plan)
    }

    /// A command handler that something else defines, the session, the rc or a
    /// plugin before, and a key that is none.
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
            (&*handler("p", "ll"), conflict("ll")),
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
        let told: Vec<_> = plan.settings.plugins.iter().map(PluginHook::name).collect();
        let held: Vec<_> = plan.hooks.into_iter().map(|(name, _)| name).collect();
        assert_eq!(told, held);
        assert_eq!(held.len(), 4);
        assert!((1..4).all(|i| !held[..i].contains(&held[i])), "{held:?}");
    }

    /// `shipped.ral` exports each plugin beside it under the plugin's name,
    /// and all of them install together, at no options, in list order.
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
                _ => format!("!{{$_shipped[{name}] [:]}}"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let shipped = ral_core::path::shown(folder.join("shipped.ral"));
        let rc = format!(
            "let _shipped = use {}\n{}",
            ral_core::syntax::quote_word(&shipped),
            ral_core::test_helper::rc_source(&[("plugins", &format!("[{list}]"))])
        );
        let mut shell = ral_core::shell::boot::boot_shell(
            ral_core::io::terminal::TerminalState::default(),
            &crate::PRELUDE,
            &super::super::repl_surface(),
            ral_core::test_helper::process_cwd(),
        )
        .expect("a test host resolves its baseline");
        let path = folder.join("rc");
        let settings = source_rc(&path, rc, &Mooring::adrift(), &mut shell).unwrap();
        let mut installed: Vec<_> = settings.plugins.into_iter().map(|h| h.plugin).collect();
        installed.dedup();
        assert_eq!(installed, names);
    }

    #[test]
    fn a_literal_manifest_keeps_its_handlers_captures() {
        let adds = "`handlers [:, custom: { |args| record $message }], \
                    `prompt { |_| return $message }, \
                    `key [key: ctrl-t, guard: `always, handler: { |_| record $message; return [] }]";
        let (t, host, sink) = booted(&format!(
            "let message = 'kept'\n{}",
            ral_core::test_helper::rc_source(&[(
                "plugins",
                &format!("[[name: p, adds: [{adds}]]]")
            )])
        ));
        run_line(&t, "custom");
        let press = KeyPress {
            line: Line::default(),
            key: "ctrl-t".into(),
            mode: "insert".into(),
            keymap: "emacs".into(),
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
