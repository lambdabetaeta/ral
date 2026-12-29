//! The grant tables: `grant`'s two sides, which are also the capability
//! profile's keyset.
//!
//! The vocabularies follow `EditorVerb`, `ShellVerb`, `Selector`, and
//! `PathBase`.

use super::{Key, KeyRule, Table, Vocab};
use crate::authority::grant::freeze::{PathBase, Selector};
use crate::authority::policy::{EditorVerb, ShellVerb};
use crate::fact::Vocabulary;
use crate::ty::{Binders, Ty};
use crate::typecheck::error::Reason;
use strum::VariantArray;

/// `grant`'s options: two sides, over the same subjects.
///
/// `Grant::decode` checks the structure; `Grant::resolve` checks path and
/// executable spellings.
pub static GRANT: Table = Table {
    form: "grant",
    keys: &[
        key("allow", KeyRule::Table(&ALLOW)),
        key("deny", KeyRule::Table(&DENY)),
    ],
    total: false,
};

static ALLOW: Table = side("grant allow");
static DENY: Table = side("grant deny");

const fn side(form: &'static str) -> Table {
    Table {
        form,
        keys: &SUBJECTS,
        total: false,
    }
}

static SUBJECTS: [Key; 8] = [
    key("read", KeyRule::Tags(&PLACE)),
    key("write", KeyRule::Tags(&PLACE)),
    key("run", KeyRule::Tags(&PROGRAM)),
    key("net", KeyRule::Tags(&NET)),
    key("env", KeyRule::At(|_| Ty::list(Ty::string()))),
    key("gpu", KeyRule::Tags(&GPU)),
    key("editor", KeyRule::Tags(&EDITOR)),
    key("shell", KeyRule::Tags(&SHELL)),
];

const fn key(label: &'static str, holds: KeyRule) -> Key {
    Key {
        label,
        holds,
        blank: None,
    }
}

static PLACE: Vocab = Vocab {
    id: Vocabulary::WrittenPath,
    row: |b| with_any(written_path_row(b)),
    untagged: "`read` and `write` take places: write `` `absolute /tmp ``, `` `cwd src `` for a path under the working directory; `allow` also takes `` `any ``",
    payload: "a place's payload is a path: `` `absolute /tmp ``, `` `cwd src ``; `` `any `` takes none",
    within: &[],
};

static PROGRAM: Vocab = Vocab {
    id: Vocabulary::ExecTarget,
    row: |b| with_any(exec_target_row(b)),
    untagged: "`run` takes tagged targets: write `` `name git `` for a command found on the PATH, `` `bundled `` for the tools built into ral, a place such as `` `absolute /bin/sh `` or `` `cwd tools/build ``; `allow` also takes `` `any ``",
    payload: "`` `name `` takes a command name and a place takes a path: `` `name git ``, `` `cwd tools/build ``; `` `dir `` takes a place or a selector with no payload of its own, and `` `bundled `` and `` `any `` take none",
    within: &[("dir", Reason::Vocabulary(&DIR_TARGET))],
};

pub(crate) static DIR_TARGET: Vocab = Vocab {
    id: Vocabulary::DirTarget,
    row: dir_target_row,
    untagged: "`` `dir `` takes a place or a selector: `` `dir `cwd tools ``, or `` `dir `system ``",
    payload: "a place takes a path and a selector takes none: `` `dir `cwd tools ``, `` `dir `system ``",
    within: &[],
};

static NET: Vocab = Vocab {
    id: Vocabulary::Net,
    row: |_| with_any(vec![("mcp".to_owned(), Ty::string())]),
    untagged: "`net` takes a list: `` deny: [net: [`any]] `` withholds the network, and `` allow: [net: [`mcp 'https://…']] `` allows one MCP server alone",
    payload: "`` `mcp `` takes a server's address, as in `` `mcp 'https://…' ``; `` `any `` takes none",
    within: &[],
};

static GPU: Vocab = Vocab {
    id: Vocabulary::Gpu,
    row: |_| with_any(Vec::new()),
    untagged: "`gpu` takes a list: `` deny: [gpu: [`any]] `` withholds the GPU",
    payload: "`` `any `` takes no payload",
    within: &[],
};

static EDITOR: Vocab = Vocab {
    id: Vocabulary::Editor,
    row: |b| with_any(nullary::<EditorVerb>(b)),
    untagged: "`editor` takes a list of verbs, such as `` editor: [`read] ``, or `` `any ``",
    payload: "a verb takes no payload",
    within: &[],
};

static SHELL: Vocab = Vocab {
    id: Vocabulary::Shell,
    row: |b| with_any(nullary::<ShellVerb>(b)),
    untagged: "`shell` takes a list of verbs, such as `` shell: [`chdir] ``, or `` `any ``",
    payload: "a verb takes no payload",
    within: &[],
};

type Tags = Vec<(String, Ty)>;

fn with_any(rest: Tags) -> Tags {
    std::iter::once(("any".to_owned(), Ty::unit()))
        .chain(rest)
        .collect()
}

fn nullary<V: VariantArray + Copy + Into<&'static str>>(_: &mut Binders) -> Tags {
    V::VARIANTS
        .iter()
        .map(|&v| (v.into().to_string(), Ty::unit()))
        .collect()
}

fn written_path_row(_: &mut Binders) -> Tags {
    PathBase::all()
        .map(|base| (base.tag().to_owned(), Ty::string()))
        .collect()
}

fn dir_target_row(b: &mut Binders) -> Tags {
    let selectors = Selector::names().map(|n| (n.to_string(), Ty::unit()));
    written_path_row(b).into_iter().chain(selectors).collect()
}

fn exec_target_row(b: &mut Binders) -> Tags {
    let named = [("name", Ty::string()), ("bundled", Ty::unit())];
    let named = named.map(|(tag, payload)| (tag.to_string(), payload));
    let paths = written_path_row(b);
    let dir = ("dir".to_string(), DIR_TARGET.ty(b));
    named.into_iter().chain(paths).chain([dir]).collect()
}
