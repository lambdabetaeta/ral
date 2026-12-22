//! The plugin manifest, a total table used as the type of the rc's
//! `plugins:` elements, and the hook-event vocabulary.  The hook events, their
//! payloads and results, and a keybinding's guard are the host's, so a handler
//! is checked against what the dispatcher passes it and reads back.

use super::{Holds, Key, Table, Vocab, returning};
use crate::fact::{Guard, KeyPress, Vocabulary, hook_events};
use crate::ty::{Binders, CompTy, Ty, Typed, closed_record};
use crate::typecheck::error::{Collection, Reason};

/// The plugin manifest's four keys.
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
    use super::{HOOKS, MANIFEST};
    use crate::test_helper::rc_source;
    use crate::typecheck::Unit;
    use crate::typecheck::table::{Form, declared};
    use crate::typecheck::tests::{accepts, refuses};

    /// An rc whose one plugin's manifest writes `value` at `key`, its other
    /// collections blank.
    fn rc(key: &str, value: &str) -> String {
        let field = |label: &str, blank: &str| {
            format!("{label}: {}", if label == key { value } else { blank })
        };
        let (handlers, hooks) = (field("handlers", "[:]"), field("hooks", "[]"));
        let keybindings = field("keybindings", "[]");
        let manifest = format!("[name: 'p', {handlers}, {hooks}, {keybindings}]");
        rc_source(&[("plugins", &format!("[{manifest}]"))])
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
        use crate::fact::{BufferChange, Candidate, Chpwd, CommandAt, PostExec, PreExec};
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
    fn a_hook_is_held_to_its_events_payload_and_result() {
        let file = Unit::Host(declared(Form::Rc));
        let hooks = |list: &str| rc("hooks", list);
        let payload = HOOKS.payload;
        refuses(
            file,
            &[
                (
                    &hooks("[`post-exec { |ev| echo $ev[stauts] }]"),
                    "T0020",
                    "stauts",
                    "`post-exec { |ev| echo $ev[stauts] }",
                ),
                (
                    &hooks("[`post-exec { |a b| echo }]"),
                    "T0011",
                    payload,
                    "`post-exec { |a b| echo }",
                ),
                (
                    &hooks("[`pre-exec { |ev| echo $ev[src] }]"),
                    "T0011",
                    payload,
                    "`pre-exec { |ev| echo $ev[src] }",
                ),
                (
                    &hooks("[`post-exce { |ev| echo }]"),
                    "T0020",
                    "did you mean `` `post-exec ``?",
                    "`post-exce { |ev| echo }",
                ),
                (&hooks("[:]"), "T0010", "", "[:]"),
            ],
        );
        accepts(
            file,
            &[&hooks(
                "[`post-exec { |ev| echo $ev[src] $[$ev[status] + 1] }, `pre-exec { |ev| return $ev[src] }]",
            )],
        );
    }

    #[test]
    fn a_manifest_is_checked_key_by_key() {
        let file = Unit::Host(declared(Form::Rc));
        let unguarded = "[key: alt-q, handler: { |e| echo }]";
        let bare = "[key: alt-q, guard: `always, handler: { |e| echo }]";
        let undeclared = rc("hooks", "[], capabilities: [:]");
        let nameless = rc("hooks", "[]").replace("name: 'p', ", "");
        let blank = "[handlers: [:], hooks: [], keybindings: []]";
        refuses(
            file,
            &[
                (
                    &rc("keybindings", &format!("[{unguarded}]")),
                    "T0021",
                    "every binding states its guard",
                    unguarded,
                ),
                (
                    &rc("keybindings", bare),
                    "T0010",
                    "`keybindings:` is a list of bindings",
                    bare,
                ),
                (
                    &rc("handlers", "[:, x: { |a| return 1 }]"),
                    "T0011",
                    "an arm for `x`",
                    "{ |a| return 1 }",
                ),
                (
                    &undeclared,
                    "T0076",
                    "takes name, handlers, hooks, keybindings",
                    "[:]",
                ),
                (&nameless, "T0081", "missing required keys: name", blank),
            ],
        );
        let bindings =
            r"[[key: a, guard: `always, handler: $h], [key: b, guard: `when '\S$', handler: $h]]";
        let rc = rc("keybindings", bindings);
        accepts(
            file,
            &[&format!("let h = {{ |e| echo $e[key] $e[mode] }}\n{rc}")],
        );
    }
}
