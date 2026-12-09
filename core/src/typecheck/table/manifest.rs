//! The plugin manifest's table.  The hook events, their payloads and a
//! keybinding's guard are the host's, so a handler is checked against what
//! the dispatcher passes it.

use super::{Holds, Key, Table, free_ret};
use crate::fact::RefusedGrantKey;
use crate::shell::runtime::{Guard, KeyPress, hook_events};
use crate::ty::{Binders, CompTy, Ty, Typed, closed_record};
use crate::typecheck::error::{Collection, Reason};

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

/// A handler of `payload`, its grade and result free.
fn hook(b: &mut Binders, payload: Ty) -> Ty {
    Ty::thunk(CompTy::fun(payload, free_ret(b)))
}

macro_rules! hook_table {
    ($($event:ident($payload:ty): $label:literal),+ $(,)?) => {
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

hook_events!(hook_table);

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
    use crate::typecheck::error::TypeErrorKind;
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
        let error = refused("return [name: 'p', hooks: [:]]");
        assert!(
            matches!(
                error.kind,
                TypeErrorKind::TableNotWritten { key: "hooks", .. }
            ),
            "{error:?}"
        );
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
