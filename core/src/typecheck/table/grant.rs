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
            reason: None,
        },
        Key {
            label: "fs",
            holds: Holds::Table(&FS),
            blank: None,
            reason: None,
        },
        Key {
            label: "net",
            holds: Holds::At(net),
            blank: None,
            reason: Some(Reason::Vocabulary(&NET)),
        },
        Key {
            label: "gpu",
            holds: Holds::At(gpu),
            blank: None,
            reason: Some(Reason::Vocabulary(&GPU)),
        },
        Key {
            label: "editor",
            holds: Holds::At(editor),
            blank: None,
            reason: Some(Reason::Vocabulary(&EDITOR)),
        },
        Key {
            label: "shell",
            holds: Holds::At(shell),
            blank: None,
            reason: Some(Reason::Vocabulary(&SHELL)),
        },
    ],
    total: false,
};

static EXEC: Table = Table {
    form: "grant exec",
    keys: &[
        Key {
            label: "allow",
            holds: Holds::At(exec_targets),
            blank: None,
            reason: Some(Reason::Vocabulary(&EXEC_TARGET)),
        },
        Key {
            label: "deny",
            holds: Holds::At(exec_targets),
            blank: None,
            reason: Some(Reason::Vocabulary(&EXEC_TARGET)),
        },
    ],
    total: false,
};

static FS: Table = Table {
    form: "grant fs",
    keys: &[
        Key {
            label: "read",
            holds: Holds::At(written_paths),
            blank: None,
            reason: Some(Reason::Vocabulary(&WRITTEN_PATH)),
        },
        Key {
            label: "write",
            holds: Holds::At(written_paths),
            blank: None,
            reason: Some(Reason::Vocabulary(&WRITTEN_PATH)),
        },
        Key {
            label: "deny",
            holds: Holds::At(written_paths),
            blank: None,
            reason: Some(Reason::Vocabulary(&WRITTEN_PATH)),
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
    untagged: "an exec target is tagged: write `` `name git `` for a command found on the PATH, or a place such as `` `absolute /bin/sh `` or `` `cwd tools/build ``",
    payload: "`` `name `` takes a command name and a place takes a path: `` `name git ``, `` `cwd tools/build ``; `` `dir `` takes a place or a selector with no payload of its own",
    within: &[("dir", &DIR_TARGET)],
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
        .map(|base| (base.tag().into_owned(), Ty::string()))
        .collect()
}

fn dir_target_row(b: &mut Binders) -> Tags {
    let selectors = Selector::names().map(|n| (n.to_string(), Ty::unit()));
    written_path_row(b).into_iter().chain(selectors).collect()
}

fn exec_target_row(b: &mut Binders) -> Tags {
    let name = ("name".to_string(), Ty::string());
    let paths = written_path_row(b);
    let nested = EXEC_TARGET
        .within
        .iter()
        .map(|&(tag, v)| (tag.to_string(), v.ty(b)));
    std::iter::once(name).chain(paths).chain(nested).collect()
}

fn net(b: &mut Binders) -> Ty {
    NET.ty(b)
}

fn gpu(b: &mut Binders) -> Ty {
    GPU.ty(b)
}

fn editor(b: &mut Binders) -> Ty {
    Ty::list(EDITOR.ty(b))
}

fn shell(b: &mut Binders) -> Ty {
    Ty::list(SHELL.ty(b))
}

fn written_paths(b: &mut Binders) -> Ty {
    Ty::list(WRITTEN_PATH.ty(b))
}

fn exec_targets(b: &mut Binders) -> Ty {
    Ty::list(EXEC_TARGET.ty(b))
}
