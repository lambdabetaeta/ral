//! The plugin manifest, a total table used as the type of the elements of
//! `plugins.ral`'s list, and the vocabulary of what a plugin adds.  The hook
//! events, their payloads and results, and a keybinding's guard are the
//! host's, so a handler is checked against what the dispatcher passes it and
//! reads back.

use super::{Holds, Key, Table, Vocab, returning};
use crate::fact::{Guard, HookPayload, KeyPress, Vocabulary, hook_events};
use crate::ty::{Binders, CompTy, Ty, Typed, closed_record};
use crate::typecheck::builtins::handlers_ty;
use crate::typecheck::error::{Collection, Reason};

/// How a plugin with options is listed, in `plugins.ral`.
pub(super) const LISTING: &str = "`let p = use plugins/shipped.ral` above the `return`, then \
    ``plugins: [!{$p[zoxide] [`key alt-z]}]``";

pub(super) static MANIFEST: Table = Table {
    form: "plugin",
    keys: &[
        Key {
            label: "name",
            holds: Holds::At(|_| Ty::string()),
            blank: None,
            reason: None,
        },
        Key {
            label: "adds",
            holds: Holds::At(|b| Ty::list(ADDS.ty(b))),
            blank: Some("[]"),
            reason: Some(Reason::Vocabulary(&ADDS)),
        },
    ],
    total: true,
};

/// A handler of `P`, its grade free.
fn hook<P: HookPayload>(b: &mut Binders) -> Ty {
    Ty::thunk(CompTy::fun(P::ty(), returning(b, P::Result::ty())))
}

macro_rules! adds {
    ($($event:ident($payload:ty) -> $result:ty: $label:literal),+ $(,)?) => {
        /// What a plugin adds: command handlers, keybindings, and the hook
        /// events, each tagged with its handler.
        pub(super) static ADDS: Vocab = Vocab {
            id: Vocabulary::PluginAdds,
            row: |b| vec![
                ("handlers".to_owned(), handlers_ty()),
                ("key".to_owned(), closed_record(&[
                    ("guard", Guard::ty()),
                    ("handler", hook::<KeyPress>(b)),
                    ("key", Ty::string()),
                ])),
                $(($label.to_owned(), hook::<$payload>(b))),+
            ],
            untagged: "`adds:` lists what a plugin adds, each tagged: `` [`chpwd { |e| … }, `key [key: …, guard: `always, handler: …]] ``",
            payload: "an event's handler takes its payload and returns its result (SPEC §15.6)",
            within: &[
                ("handlers", Reason::Collection(Collection::Handlers)),
                ("key", Reason::Keybinding),
                $(($label, Reason::Payload(&ADDS))),+
            ],
        };
    };
}

hook_events!(adds);

#[cfg(test)]
mod tests {
    use super::{ADDS, MANIFEST};
    use crate::test_helper::plugins_source;
    use crate::typecheck::Unit;
    use crate::typecheck::table::{Form, declared};
    use crate::typecheck::tests::{accepts, refuses};

    /// A file whose one plugin adds `adds`.
    fn listing(adds: &str) -> String {
        plugins_source(&format!("[[name: 'p', adds: {adds}]]"))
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
    fn an_entry_is_held_to_its_payload_and_result() {
        let file = Unit::Host(declared(Form::Plugins));
        let payload = ADDS.payload;
        refuses(
            file,
            &[
                (
                    &listing("[`post-exec { |ev| echo $ev[stauts] }]"),
                    "T0020",
                    "stauts",
                    "`post-exec { |ev| echo $ev[stauts] }",
                ),
                (
                    &listing("[`post-exec { |a b| echo }]"),
                    "T0011",
                    payload,
                    "`post-exec { |a b| echo }",
                ),
                (
                    &listing("[`pre-exec { |ev| echo $ev[src] }]"),
                    "T0011",
                    payload,
                    "`pre-exec { |ev| echo $ev[src] }",
                ),
                (
                    &listing("[`post-exce { |ev| echo }]"),
                    "T0020",
                    "did you mean `` `post-exec ``?",
                    "`post-exce { |ev| echo }",
                ),
                (
                    &listing("`chpwd { |_| echo }"),
                    "T0010",
                    "`adds:` lists what a plugin adds",
                    "`chpwd { |_| echo }",
                ),
                (
                    &listing("[`key [key: alt-q, handler: { |e| [] }]]"),
                    "T0021",
                    "every binding states its guard",
                    "`key [key: alt-q, handler: { |e| [] }]",
                ),
                (
                    &listing("[`key [key: alt-q, guard: `always, handler: { |e| 1 }]]"),
                    "T0011",
                    "what the session does next",
                    "`key [key: alt-q, guard: `always, handler: { |e| 1 }]",
                ),
                (
                    &listing("[`handlers [:, x: { |a| return 1 }]]"),
                    "T0011",
                    "a handler stands in for a command",
                    "`handlers [:, x: { |a| return 1 }]",
                ),
                (
                    &listing("[`handlers [x: { |a| echo }]]"),
                    "T0010",
                    "`handlers:` is a map",
                    "`handlers [x: { |a| echo }]",
                ),
                (
                    &listing(
                        "[`key [key: a, guard: `when x, handler: { |p| if $[$p[mode] == `comand] { [] } else { [] } }]]",
                    ),
                    "T0020",
                    "did you mean `` `command ``?",
                    "`key [key: a, guard: `when x, handler: { |p| if $[$p[mode] == `comand] { [] } else { [] } }]",
                ),
                (
                    &listing(
                        "[`buffer-change { |_| [`paint [start: 0, end: 1, style: `coment]] }]",
                    ),
                    "T0020",
                    "comment",
                    "`buffer-change { |_| [`paint [start: 0, end: 1, style: `coment]] }",
                ),
            ],
        );
        accepts(
            file,
            &[&listing(
                "[`post-exec { |ev| echo $ev[src] $[$ev[status] + 1] }, `pre-exec { |ev| return $ev[src] }, \
                 `handlers [:, x: { |a| echo }], `key [key: a, guard: `when '\\S$', handler: { |p| if $[$p[mode] == `insert && $p[keymap] == `vi] { [`say $p[key]] } else { [`edit [...$p[line], left: 'x']] } }]]",
            )],
        );
    }

    #[test]
    fn a_manifest_is_checked_key_by_key() {
        let file = Unit::Host(declared(Form::Plugins));
        let manifest = |fields: &str| plugins_source(&format!("[[{fields}]]"));
        refuses(
            file,
            &[
                (
                    &manifest("name: 'p', adds: [], capabilities: [:]"),
                    "T0076",
                    "takes name, adds",
                    "[:]",
                ),
                (
                    &manifest("adds: []"),
                    "T0081",
                    "missing required keys: name",
                    "[adds: []]",
                ),
            ],
        );
    }
}
