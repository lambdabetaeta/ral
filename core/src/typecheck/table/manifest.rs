//! The plugin manifest, a total table used as the type of the rc's
//! `plugins:` elements, and the hook-event vocabulary.  The hook events, their
//! payloads and results, and a keybinding's guard are the host's, so a handler
//! is checked against what the dispatcher passes it and reads back.

use super::{Holds, Key, Table, Vocab, returning};
use crate::fact::{RefusedGrantKey, Vocabulary};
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
            blank: None,
            reason: None,
        },
        Key {
            label: "handlers",
            holds: Holds::Handlers,
            blank: Some("[:]"),
            reason: Some(Reason::Collection(Collection::Handlers)),
        },
        Key {
            label: "hooks",
            holds: Holds::At(|b| Ty::list(HOOKS.ty(b))),
            blank: Some("[]"),
            reason: Some(Reason::Vocabulary(&HOOKS)),
        },
        Key {
            label: "keybindings",
            holds: Holds::At(keybindings),
            blank: Some("[]"),
            reason: Some(Reason::Keybindings),
        },
        Key {
            label: "capabilities",
            holds: Holds::Refused(RefusedGrantKey::ManifestCapabilitiesUnenforced),
            blank: None,
            reason: None,
        },
    ],
    total: true,
};

/// A handler of `payload` returning `result`, its grade free.
fn hook(b: &mut Binders, payload: Ty, result: Ty) -> Ty {
    Ty::thunk(CompTy::fun(payload, returning(b, result)))
}

macro_rules! hook_table {
    ($($event:ident($payload:ty) -> $result:ty: $label:literal),+ $(,)?) => {
        /// The hook events, each tagged with its handler.
        pub(super) static HOOKS: Vocab = Vocab {
            id: Vocabulary::HookEvent,
            row: |b| vec![$((
                $label.to_owned(),
                hook(b, <$payload as Typed>::ty(), <$result as Typed>::ty()),
            )),+],
            untagged: "`hooks:` lists events, each tagged with its handler: `` [`chpwd { |e| … }] ``",
            payload: "an event's handler takes its payload and returns its result (SPEC §15.6)",
            within: &[],
        };
    };
}

hook_events!(hook_table);

/// `keybindings:`, in router order.
fn keybindings(b: &mut Binders) -> Ty {
    Ty::list(closed_record(&[
        ("guard", Guard::ty()),
        ("handler", hook(b, KeyPress::ty(), Ty::unit())),
        ("key", Ty::string()),
    ]))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{checked, table_errors};
    use super::{HOOKS, MANIFEST};
    use crate::test_helper::rc_source;
    use crate::typecheck::error::{Reason, TypeErrorKind};
    use crate::typecheck::table::Form;

    /// An rc whose one plugin's manifest writes `fields`, its other
    /// collections blank.
    fn rc(fields: &[(&str, &str)]) -> String {
        let field = |label: &str, blank: &str| {
            (fields.iter().find(|(l, _)| *l == label))
                .map_or_else(|| blank.to_owned(), |(_, v)| (*v).to_owned())
        };
        let manifest = format!(
            "[name: 'p', handlers: {}, hooks: {}, keybindings: {}]",
            field("handlers", "[:]"),
            field("hooks", "[]"),
            field("keybindings", "[]"),
        );
        rc_source(&[("plugins", &format!("[{manifest}]"))])
    }

    fn refused(fields: &[(&str, &str)]) -> crate::TypeError {
        let src = rc(fields);
        let errors = table_errors(Form::Rc, &src);
        let [error] = <[_; 1]>::try_from(errors).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        error
    }

    fn by_hooks(error: &crate::TypeError) -> bool {
        let hooks = &HOOKS;
        matches!(error.reason, Some(Reason::Vocabulary(v)) if std::ptr::eq(v, hooks))
    }

    #[test]
    fn the_manifest_scheme_quantifies_grades_only() {
        use crate::ty::{Binders, Var};
        let quantified = Binders::close(|b| MANIFEST.ty(b)).quantified();
        assert_ne!(quantified, [], "a handler's grade is free");
        assert!(
            quantified.iter().all(|v| matches!(v, Var::Grade(_))),
            "{quantified:?}"
        );
    }

    #[test]
    fn a_hook_tags_payload_is_its_events_handler() {
        use crate::shell::runtime::{BufferChange, Candidate, Chpwd, CommandAt, PostExec, PreExec};
        use crate::ty::{Binders, CompTyNode, Grade, Ty, TyNode, Typed};
        let events = [
            ("buffer-change", BufferChange::ty(), Ty::unit()),
            ("complete", CommandAt::ty(), Ty::list(Candidate::ty())),
            ("pre-exec", PreExec::ty(), Ty::string()),
            ("post-exec", PostExec::ty(), Ty::unit()),
            ("chpwd", Chpwd::ty(), Ty::unit()),
            ("prompt", Ty::string(), Ty::string()),
        ];
        let row = (HOOKS.row)(&mut Binders::default());
        assert_eq!(row.len(), events.len());
        for (tag, handler) in &row {
            let (_, payload, result) = (events.iter())
                .find(|(event, ..)| event == tag)
                .unwrap_or_else(|| panic!("unexpected event {tag}"));
            let TyNode::Thunk(handler) = handler.node() else {
                panic!("{tag}: {handler:?}")
            };
            let CompTyNode::Fun(param, ret) = handler.node() else {
                panic!("{tag}: {handler:?}")
            };
            let CompTyNode::Return(Grade::Var(_), returned) = ret.node() else {
                panic!("{tag}: {ret:?}")
            };
            assert_eq!((param, returned), (payload, result), "{tag}");
        }
    }

    #[test]
    fn hook_handlers_are_held_to_their_events_payload_and_result() {
        let error = refused(&[("hooks", "[`post-exec { |ev| echo $ev[stauts] }]")]);
        assert!(by_hooks(&error), "{error:?}");
        assert!(error.to_string().contains("stauts"), "{error}");
        let error = refused(&[("hooks", "[`post-exec { |a b| echo }]")]);
        assert!(by_hooks(&error), "{error:?}");
        assert!(
            matches!(error.kind, TypeErrorKind::CompTyMismatch { .. }),
            "{error:?}"
        );
        let error = refused(&[("hooks", "[`pre-exec { |ev| echo $ev[src] }]")]);
        assert!(by_hooks(&error), "{error:?}");
        checked(
            Form::Rc,
            &rc(&[(
                "hooks",
                "[`post-exec { |ev| echo $ev[src] $[$ev[status] + 1] }, `pre-exec { |ev| return $ev[src] }]",
            )]),
        );
    }

    #[test]
    fn hooks_is_a_list_of_events() {
        for hooks in ["[`post-exce { |ev| echo }]", "[:]"] {
            let error = refused(&[("hooks", hooks)]);
            assert!(by_hooks(&error), "{hooks}: {error:?}");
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
            let error = refused(&[("keybindings", bindings)]);
            let got = error.hint().unwrap_or_default();
            assert!(got.contains(hint), "{bindings}: {got}");
        }
        checked(
            Form::Rc,
            &format!(
                "let h = {{ |e| echo $e[key] $e[mode] }}\n{}",
                rc(&[(
                    "keybindings",
                    r"[[key: a, guard: `always, handler: $h], [key: b, guard: `when '\S$', handler: $h]]",
                )])
            ),
        );
    }
}
