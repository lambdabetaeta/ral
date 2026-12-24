//! The grant tables: `grant`'s options, which are also the capability
//! profile's keyset, and the two nested tables `exec` and `fs` hold.
//!
//! The vocabularies follow `EditorVerb`, `ShellVerb`, `Net`, `Gpu`, `Selector`,
//! and `PathBase`.

use super::{Holds, Key, Table, Vocab};
use crate::authority::grant::freeze::{PathBase, Selector};
use crate::authority::policy::{EditorVerb, Gpu, Net, ShellVerb};
use crate::fact::Vocabulary;
use crate::ty::{Binders, Ty};
use crate::typecheck::error::Reason;
use strum::VariantArray;

/// `grant`'s options.
///
/// `net`, `gpu`, `editor` and `shell` hold closed variants. `exec` and `fs`
/// are written tables whose lists hold closed variants for exec targets and paths.
/// `Grant::decode` checks the structure; `Grant::resolve` checks path and executable spellings.
pub(super) static GRANT: Table = Table {
    form: "grant",
    keys: &[
        Key {
            label: "exec",
            holds: Holds::Table(&EXEC),
            blank: None,
        },
        Key {
            label: "fs",
            holds: Holds::Table(&FS),
            blank: None,
        },
        Key {
            label: "net",
            holds: Holds::Tag(&NET),
            blank: None,
        },
        Key {
            label: "gpu",
            holds: Holds::Tag(&GPU),
            blank: None,
        },
        Key {
            label: "editor",
            holds: Holds::Tags(&EDITOR),
            blank: None,
        },
        Key {
            label: "shell",
            holds: Holds::Tags(&SHELL),
            blank: None,
        },
    ],
    total: false,
};

static EXEC: Table = Table {
    form: "grant exec",
    keys: &[
        Key {
            label: "allow",
            holds: Holds::Tags(&EXEC_TARGET),
            blank: None,
        },
        Key {
            label: "deny",
            holds: Holds::Tags(&EXEC_TARGET),
            blank: None,
        },
    ],
    total: false,
};

static FS: Table = Table {
    form: "grant fs",
    keys: &[
        Key {
            label: "read",
            holds: Holds::Tags(&WRITTEN_PATH),
            blank: None,
        },
        Key {
            label: "write",
            holds: Holds::Tags(&WRITTEN_PATH),
            blank: None,
        },
        Key {
            label: "deny",
            holds: Holds::Tags(&WRITTEN_PATH),
            blank: None,
        },
    ],
    total: false,
};

pub(crate) static WRITTEN_PATH: Vocab = Vocab {
    id: Vocabulary::WrittenPath,
    row: written_path_row,
    untagged: "a place is a tagged path: write `` `absolute /tmp `` or `` `cwd src `` for a path under the working directory",
    payload: "a place's payload is a path: `` `absolute /tmp ``, `` `cwd src ``",
    within: &[],
};

pub(crate) static EXEC_TARGET: Vocab = Vocab {
    id: Vocabulary::ExecTarget,
    row: exec_target_row,
    untagged: "an exec target is tagged: write `` `name git `` for a command found on the PATH, `` `bundled `` for the tools built into ral, or a place such as `` `absolute /bin/sh `` or `` `cwd tools/build ``",
    payload: "`` `name `` takes a command name and a place takes a path: `` `name git ``, `` `cwd tools/build ``; `` `dir `` takes a place or a selector with no payload of its own, and `` `bundled `` takes none",
    within: &[("dir", Reason::Vocabulary(&DIR_TARGET))],
};

pub(crate) static DIR_TARGET: Vocab = Vocab {
    id: Vocabulary::DirTarget,
    row: dir_target_row,
    untagged: "`` `dir `` takes a place or a selector: `` `dir `cwd tools ``, or `` `dir `system ``",
    payload: "a place takes a path and a selector takes none: `` `dir `cwd tools ``, `` `dir `system ``",
    within: &[],
};

pub(crate) static NET: Vocab = Vocab {
    id: Vocabulary::Net,
    row: nullary::<Net>,
    untagged: "a grant only narrows: omit `net` to inherit, or write `` net: `offline ``",
    payload: "`` `offline `` takes no payload",
    within: &[],
};

pub(crate) static GPU: Vocab = Vocab {
    id: Vocabulary::Gpu,
    row: nullary::<Gpu>,
    untagged: "a grant only narrows: omit `gpu` to inherit, or write `` gpu: `withheld ``",
    payload: "`` `withheld `` takes no payload",
    within: &[],
};

pub(crate) static EDITOR: Vocab = Vocab {
    id: Vocabulary::Editor,
    row: nullary::<EditorVerb>,
    untagged: "`editor` takes the list of verbs it permits, such as `` editor: [`read] ``; omit it to inherit",
    payload: "a verb takes no payload",
    within: &[],
};

pub(crate) static SHELL: Vocab = Vocab {
    id: Vocabulary::Shell,
    row: nullary::<ShellVerb>,
    untagged: "`shell` takes the list of verbs it permits, such as `` shell: [`chdir] ``; omit it to inherit",
    payload: "a verb takes no payload",
    within: &[],
};

type Tags = Vec<(String, Ty)>;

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
