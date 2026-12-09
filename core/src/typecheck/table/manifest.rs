//! The plugin manifest's table, and every type it names: the hook events with
//! their payloads, and a keybinding's guard.  The dispatchers encode these
//! payloads, so a handler is checked against what it is passed.

use strum::{IntoStaticStr, VariantArray};

use super::{Holds, Key, Table};
use crate::fact::RefusedGrantKey;
use crate::ty::{Binders, CompTy, Grade, Kind, Ty, Typed, closed_record};
use crate::typecheck::error::{Collection, Reason};
use crate::{label, record, variant};

/// The plugin manifest's four keys, and the fifth that is refused.
///
/// A plugin runs with host authority and the manifest cannot narrow it, so
/// `capabilities:` earns its own sentence rather than being folded into
/// "unknown key, here is the list": the advice is the only thing that
/// message carries.
pub(super) static MANIFEST: Table = Table {
    form: "plugin manifest",
    keys: &[
        Key {
            label: "name",
            holds: Holds::At(|_| Ty::string()),
            required: true,
            blank: None,
            reason: None,
        },
        Key {
            label: "handlers",
            holds: Holds::Handlers,
            required: false,
            blank: None,
            reason: Some(Reason::Collection(Collection::Handlers)),
        },
        Key {
            label: "hooks",
            holds: Holds::Table(&HOOKS),
            required: false,
            blank: None,
            reason: None,
        },
        Key {
            label: "keybindings",
            holds: Holds::At(keybindings),
            required: false,
            blank: None,
            reason: Some(Reason::Keybindings),
        },
        Key {
            label: "capabilities",
            holds: Holds::Refused(RefusedGrantKey::ManifestCapabilitiesUnenforced),
            required: false,
            blank: None,
            reason: None,
        },
    ],
    factory: true,
};

// What each hook event passes its handler.

#[derive(Clone, Debug)]
pub struct BufferChange {
    pub old: String,
}

record!(typed BufferChange { old: "old" });

/// The simple command around the cursor: `words[current]` is the word
/// being typed, starting at char `offset`.
#[derive(Clone, Debug, Default)]
pub struct CommandAt {
    pub words: Vec<String>,
    pub current: usize,
    pub offset: usize,
}

record!(typed CommandAt {
    words: "words",
    current: "current",
    offset: "offset",
});

#[derive(Debug)]
pub struct PreExec {
    pub src: String,
}

record!(typed PreExec { src: "src" });

#[derive(Clone, Debug)]
pub struct PostExec {
    pub src: String,
    pub status: i64,
}

record!(typed PostExec {
    src: "src",
    status: "status",
});

#[derive(Clone, Debug)]
pub struct Chpwd {
    pub old: String,
    pub new: String,
}

record!(typed Chpwd {
    old: "old",
    new: "new",
});

#[derive(Debug)]
pub struct KeyPress {
    pub key: String,
    pub mode: String,
}

record!(typed KeyPress {
    key: "key",
    mode: "mode",
});

/// A handler of `payload`, its grade and result free.
fn hook(b: &mut Binders, payload: Ty) -> Ty {
    Ty::thunk(CompTy::fun(
        payload,
        CompTy::ret(Grade::Var(b.grade()), Ty::var(b.ty(Kind::Any))),
    ))
}

/// What a hook event passes its handler; the payload fixes the event, so a
/// dispatcher cannot pass one event's payload to another's handlers.
pub trait HookPayload: Typed {
    const EVENT: HookEvent;
}

/// One row per event: its variant, its payload, its label.  Payloads are
/// distinct, as each is its event's `HookPayload`.
macro_rules! hook_events {
    ($($event:ident($payload:ty): $label:literal),+ $(,)?) => {
        /// Hook events recognised in manifests.  A typo is a static error, so a
        /// plugin cannot register a handler that never fires.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, IntoStaticStr, VariantArray)]
        pub enum HookEvent {
            $(#[strum(serialize = $label)] $event),+
        }

        label!(HookEvent);

        $(impl HookPayload for $payload {
            const EVENT: HookEvent = HookEvent::$event;
        })+

        /// `hooks:`, each event's handler a function of its payload.
        static HOOKS: Table = Table {
            form: "plugin manifest hooks",
            keys: &[$(Key {
                label: $label,
                holds: Holds::At(|b| hook(b, <$payload as Typed>::ty())),
                required: false,
                blank: None,
                reason: None,
            }),+],
            factory: false,
        };
    };
}

hook_events! {
    BufferChange(BufferChange): "buffer-change",
    Complete(CommandAt): "complete",
    PreExec(PreExec): "pre-exec",
    PostExec(PostExec): "post-exec",
    Chpwd(Chpwd): "chpwd",
    Prompt(String): "prompt",
}

/// Where a binding claims its key: always, or only where the regex matches
/// left of the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Guard {
    Always,
    When(String),
}

variant!(typed Guard {
    Always: "always",
    When(String): "when",
});

/// `keybindings:`, in router order.
fn keybindings(b: &mut Binders) -> Ty {
    Ty::list(closed_record(&[
        ("guard", Guard::ty()),
        ("handler", hook(b, KeyPress::ty())),
        ("key", Ty::string()),
    ]))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{checked, table_errors};
    use crate::typecheck::error::{Reason, TypeErrorKind};
    use crate::typecheck::table::Form;

    fn refused(src: &str) -> crate::TypeError {
        let errors = table_errors(Form::Manifest, src);
        let [error] = <[_; 1]>::try_from(errors).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        error
    }

    #[test]
    fn hook_handlers_are_held_to_their_events_payload() {
        let error = refused("return [name: 'p', hooks: [post-exec: { |ev| echo $ev[stauts] }]]");
        assert!(error.to_string().contains("stauts"), "{error}");
        let error = refused("return [name: 'p', hooks: [post-exec: { |a b| echo }]]");
        assert!(
            matches!(error.kind, TypeErrorKind::CompTyMismatch { .. }),
            "{error:?}"
        );
        checked(
            Form::Manifest,
            "return [name: 'p', hooks: [post-exec: { |ev| echo $ev[src] $[$ev[status] + 1] }]]",
        );
    }

    #[test]
    fn hooks_is_a_table_of_events() {
        let error = refused("return [name: 'p', hooks: [post-exce: { |ev| echo }]]");
        assert!(
            matches!(&error.kind, TypeErrorKind::UnknownKey { form: "plugin manifest hooks", key, .. } if key == "post-exce"),
            "{error:?}"
        );
        // `hooks:` is written out: not a map, a list, a variable or a parameter.
        for src in [
            "return [name: 'p', hooks: [:]]",
            "return [name: 'p', hooks: [{ |ev| echo }]]",
            "let h = [post-exec: { |ev| echo }]\nreturn [name: 'p', hooks: $h]",
            "return { |o| return [name: 'p', hooks: $o] }",
        ] {
            let error = refused(src);
            assert!(
                matches!(
                    error.kind,
                    TypeErrorKind::TableNotWritten { key: "hooks", .. }
                ),
                "{src}: {error:?}"
            );
        }
    }

    #[test]
    fn every_binding_states_its_guard() {
        for (bindings, hint) in [
            (
                "[[key: alt-q, handler: { |e| echo }]]",
                "every binding states its guard",
            ),
            (
                "[key: alt-q, guard: `always, handler: { |e| echo }]",
                "`keybindings:` is a list of bindings",
            ),
        ] {
            let error = refused(&format!("return [name: 'p', keybindings: {bindings}]"));
            assert!(
                matches!(error.reason, Some(Reason::Keybindings)),
                "{error:?}"
            );
            let got = error.hint().unwrap_or_default();
            assert!(got.contains(hint), "{bindings}: {got}");
        }
        checked(
            Form::Manifest,
            r"let h = { |e| echo $e[key] $e[mode] }
return [name: 'p', keybindings: [[key: a, guard: `always, handler: $h], [key: b, guard: `when '\S$', handler: $h]]]",
        );
    }
}
