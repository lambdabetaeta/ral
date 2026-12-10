//! A declared table is a closed keyset.
//!
//! A total table, every key present, is a closed record type (`Table::ty`): a
//! value of it may be computed, and a written one is checked key by key. A
//! partial table, every key optional and its absence meaningful to its form,
//! has no type, and is written.
//!
//! The runtime decoders keep their own match over the values; the sync tests walk
//! each table.

mod grant;
mod manifest;

use std::fmt;

pub(crate) use grant::{DIR_TARGET, EDITOR, EXEC_TARGET, GPU, NET, PLACE, SHELL};

use super::builtins::{TypeRule, handlers_ty};
use super::error::{Clash, Collection, Reason, Standing, UnifyError};
use super::unify::{CompHead, CompId, TyId, Unifier};
use crate::fact::{
    GrantFailure, GrantFailureUnknownVocabulary, RefusedGrantKey, UnknownField, Vocabulary,
};
pub(crate) use crate::text::code;
use crate::ty::{Binders, CompTy, Grade, Head, Kind, Label, Row, TAG_PREFIX, Ty, closed_record};

/// Which declared table.  An enum rather than a name, so a lookup cannot miss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Within,
    Grant,
    Rc,
}

/// What a table holds one of its labels to.
pub enum Holds {
    /// Held at the scheme `rule` draws, instantiated at the occurrence as a
    /// builtin's is.
    At(TypeRule),
    /// The handler map.
    Handlers,
    /// `within`'s catch-all handler, the one value inferred in context.
    CatchAll,
    /// A nested table: a total one's type, or a partial one written as a
    /// record. A written record is checked key by key as its parent is.
    Table(&'static Table),
    /// A list of a total table; a written list is checked element by element.
    Each(&'static Table),
    /// Known, and refused, with advice of its own rather than "unknown key".
    Refused(RefusedGrantKey),
}

/// The tags one closed variant row offers, as the words a clash with it uses.
///
/// The row itself is minted from `row`, so what a clash names and what the
/// checker admits are one list; the decoder words its refusals from the same
/// vocabulary.
pub struct Vocab {
    pub id: Vocabulary,
    /// The row's tags with their payloads, in the order a refusal lists them.
    pub row: fn(&mut Binders) -> Vec<(String, Ty)>,
    /// Advice for a value that is no tag at all.
    pub untagged: &'static str,
    /// Advice for a tag whose payload is the wrong type.
    pub payload: &'static str,
    /// Tags whose payload is a vocabulary of its own, so a clash inside it is
    /// worded by the row it met.
    pub within: &'static [(&'static str, &'static Self)],
}

impl fmt::Debug for Vocab {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vocab")
            .field("noun", &self.noun())
            .field("names", &self.names())
            .field("untagged", &self.untagged)
            .field("payload", &self.payload)
            .field("within", &self.within)
            // Callback identity is not vocabulary content.
            .finish_non_exhaustive()
    }
}

impl Vocab {
    /// What a member is called: "place".
    pub fn noun(&self) -> &'static str {
        self.id.noun()
    }

    /// The closed variant this vocabulary is, its row drawn under `b`.
    pub(crate) fn ty(&self, b: &mut Binders) -> Ty {
        Ty::variant(
            (self.row)(b)
                .into_iter()
                .rev()
                .fold(Row::empty(), |rest, (tag, ty)| {
                    Row::extend(Label::Case(tag), ty, rest)
                }),
        )
    }

    /// The bare tags, in row order.
    pub fn names(&self) -> Vec<String> {
        (self.row)(&mut Binders::default())
            .into_iter()
            .map(|(tag, _)| tag)
            .collect()
    }

    /// The tags as a refusal writes them, `` `cwd ``.
    pub fn tags(&self) -> Vec<String> {
        self.names()
            .into_iter()
            .map(|tag| format!("{TAG_PREFIX}{tag}"))
            .collect()
    }

    /// The advice kept for `tag`, a tag refused on purpose.
    pub fn miss(&self, tag: &str) -> Option<String> {
        self.id.miss(tag)
    }

    /// The rejected vocabulary member, without diagnostic prose as identity.
    pub fn refuse(&self, tag: &str) -> GrantFailure {
        GrantFailure::UnknownVocabulary(GrantFailureUnknownVocabulary {
            vocabulary: self.id,
            tag: tag.to_owned(),
            offered: self.names(),
        })
    }
}

/// One label a table names.
pub struct Key {
    pub label: &'static str,
    pub holds: Holds,
    /// Source text of the key's empty value, when one is declared.
    pub blank: Option<&'static str>,
    /// The sentence a clash here earns; the form's own when `None`.
    pub reason: Option<Reason>,
}

impl Key {
    /// The type this key holds, drawn under `b`.
    pub(super) fn ty(&self, b: &mut Binders) -> Ty {
        match self.holds {
            Holds::At(rule) => rule(b),
            Holds::Table(sub) => sub.ty(b),
            Holds::Each(sub) => Ty::list(sub.ty(b)),
            Holds::Handlers => handlers_ty(),
            Holds::Refused(_) => unreachable!("a refused key is no field"),
            Holds::CatchAll => unreachable!("only within's partial table holds a catch-all"),
        }
    }

    /// The reason a clash at this key is worded by.
    pub(super) fn why(&self, table: &Table) -> Reason {
        match self.holds {
            Holds::Table(sub) => Reason::Declared(sub),
            Holds::Each(sub) => Reason::Each {
                key: self.label,
                table: sub,
            },
            _ => self.reason.clone().unwrap_or_else(|| Reason::OptionField {
                form: table.form,
                key: self.label.to_string(),
            }),
        }
    }
}

/// A declared table: the form that owns it, for blame, and its closed keyset.
pub struct Table {
    pub form: &'static str,
    pub keys: &'static [Key],
    /// Every key is present, so the table is a closed record type; otherwise
    /// each key is an optional clause of a form, which is written.
    pub total: bool,
}

impl fmt::Debug for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Table")
            .field("form", &self.form)
            .field(
                "labels",
                &self.keys.iter().map(|k| k.label).collect::<Vec<_>>(),
            )
            .field("total", &self.total)
            // Type rules are not table content.
            .finish_non_exhaustive()
    }
}

impl Table {
    /// The closed record of a total table's keys, drawn under `b`; a refused
    /// key is no field.
    ///
    /// # Panics
    /// If the table is partial: its keys are clauses, not fields.
    pub fn ty(&self, b: &mut Binders) -> Ty {
        assert!(
            self.total,
            "{} is a partial table, which has no type",
            self.form
        );
        let fields: Vec<_> = (self.keys.iter())
            .filter(|key| !matches!(key.holds, Holds::Refused(_)))
            .map(|key| (key.label, key.ty(b)))
            .collect();
        closed_record(&fields)
    }

    /// The labels this table offers a writer — every key but a refused one,
    /// which is known and is not on offer.
    pub fn offered(&self) -> Vec<&'static str> {
        self.keys
            .iter()
            .filter(|k| !matches!(k.holds, Holds::Refused(_)))
            .map(|k| k.label)
            .collect()
    }

    /// A key this table does not name, with its declared alternatives.
    pub fn unknown_key(&self, key: &str) -> UnknownField {
        UnknownField {
            field: key.to_owned(),
            offered: self.offered().into_iter().map(str::to_owned).collect(),
        }
    }

    /// What this table says about `label`, or `None` for a label it does not
    /// name at all.
    pub fn holds(&self, label: &str) -> Option<&Holds> {
        self.keys
            .iter()
            .find(|k| k.label == label)
            .map(|k| &k.holds)
    }
}

/// `within`'s options.  `handlers:` and `env:` are maps.
///
/// The catch-all stands in for every command, so it is a function of the name
/// and the argv that is a command.
static WITHIN: Table = Table {
    form: "within",
    keys: &[
        Key {
            label: "dir",
            holds: Holds::At(|_| Ty::string()),
            blank: None,
            reason: None,
        },
        Key {
            label: "env",
            holds: Holds::At(|_| Ty::map(Ty::string())),
            blank: None,
            reason: Some(Reason::Collection(Collection::Env)),
        },
        Key {
            label: "handler",
            holds: Holds::CatchAll,
            blank: None,
            reason: Some(Reason::StandsIn(Standing::EveryCommand)),
        },
        Key {
            label: "handlers",
            holds: Holds::Handlers,
            blank: None,
            reason: Some(Reason::Collection(Collection::Handlers)),
        },
    ],
    total: false,
};

/// The rc file's twelve keys. `RcPlan::decode` applies their values.
static RC: Table = Table {
    form: "rc",
    keys: &[
        Key {
            label: "umask",
            holds: Holds::At(|b| SETTING_STRING.ty(b)),
            blank: Some("`inherit"),
            reason: Some(Reason::Vocabulary(&SETTING_STRING)),
        },
        Key {
            label: "limits",
            holds: Holds::Table(&LIMITS),
            blank: Some(LIMITS_BLANK),
            reason: None,
        },
        Key {
            label: "env",
            holds: Holds::At(|_| Ty::map(Ty::string())),
            blank: Some("[:]"),
            reason: Some(Reason::Collection(Collection::Env)),
        },
        Key {
            label: "prompt",
            holds: Holds::At(|b| SETTING_PROMPT.ty(b)),
            blank: Some("`inherit"),
            reason: Some(Reason::Vocabulary(&SETTING_PROMPT)),
        },
        Key {
            label: "handlers",
            holds: Holds::Handlers,
            blank: Some("[:]"),
            reason: Some(Reason::Collection(Collection::Handlers)),
        },
        Key {
            label: "edit-mode",
            holds: Holds::At(|_| Ty::string()),
            blank: Some("emacs"),
            reason: None,
        },
        Key {
            label: "bell",
            holds: Holds::At(|_| Ty::bool()),
            blank: Some("false"),
            reason: None,
        },
        Key {
            label: "surface",
            holds: Holds::At(|_| Ty::string()),
            blank: Some("readline"),
            reason: None,
        },
        Key {
            label: "recursion-limit",
            holds: Holds::At(|b| SETTING_INT.ty(b)),
            blank: Some("`inherit"),
            reason: Some(Reason::Vocabulary(&SETTING_INT)),
        },
        Key {
            label: "plugins",
            holds: Holds::Each(&manifest::MANIFEST),
            blank: Some("[]"),
            reason: None,
        },
        Key {
            label: "startup",
            holds: Holds::At(|b| SETTING_BLOCK.ty(b)),
            blank: Some("`inherit"),
            reason: Some(Reason::Vocabulary(&SETTING_BLOCK)),
        },
        Key {
            label: "theme",
            holds: Holds::Table(&THEME),
            blank: Some(THEME_BLANK),
            reason: None,
        },
    ],
    total: true,
};

macro_rules! setting_table {
    ($(#[$doc:meta])* $table:ident, $blank:ident, $form:literal, $vocab:ident; $($label:literal),+ $(,)?) => {
        $(#[$doc])*
        pub static $table: Table = Table {
            form: $form,
            keys: &[$(Key {
                label: $label,
                holds: Holds::At(|b| $vocab.ty(b)),
                blank: Some("`inherit"),
                reason: Some(Reason::Vocabulary(&$vocab)),
            }),+],
            total: true,
        };
        const $blank: &str = setting_table!(@blank $($label),+);
    };
    (@blank $first:literal $(, $rest:literal)*) => {
        concat!("[", $first, ": `inherit" $(, ", ", $rest, ": `inherit")*, "]")
    };
}

setting_table!(
    /// Child resource limits, each inherited or explicitly set.
    LIMITS, LIMITS_BLANK, "rc limits", SETTING_INT;
    "open-files", "core-bytes", "stack-bytes"
);

setting_table!(
    /// Output styling, each inherited or explicitly set.
    THEME, THEME_BLANK, "rc theme", SETTING_STRING;
    "value-prefix", "value-color"
);

const SETTING_UNTAGGED: &str = "a setting is tagged: write `` `inherit `` to keep the current value or `` `set v `` to replace it";

static SETTING_STRING: Vocab = Vocab {
    id: Vocabulary::Setting,
    row: |_| setting_row(Ty::string()),
    untagged: SETTING_UNTAGGED,
    payload: "`` `inherit `` takes no payload; `` `set `` takes a String",
    within: &[],
};

static SETTING_INT: Vocab = Vocab {
    id: Vocabulary::Setting,
    row: |_| setting_row(Ty::int()),
    untagged: SETTING_UNTAGGED,
    payload: "`` `inherit `` takes no payload; `` `set `` takes an Int",
    within: &[],
};

static SETTING_BLOCK: Vocab = Vocab {
    id: Vocabulary::Setting,
    row: |b| {
        let result = Ty::var(b.ty(Kind::Any));
        setting_row(Ty::thunk(returning(b, result)))
    },
    untagged: SETTING_UNTAGGED,
    payload: "`` `inherit `` takes no payload; `` `set `` takes a block of no parameters, `{ … }`",
    within: &[],
};

static SETTING_PROMPT: Vocab = Vocab {
    id: Vocabulary::Setting,
    row: |b| setting_row(Ty::thunk(returning(b, Ty::string()))),
    untagged: SETTING_UNTAGGED,
    payload: "`` `inherit `` takes no payload; `` `set `` takes a block returning the prompt, `{ return '❯ ' }`",
    within: &[],
};

/// A computation returning `result`, its grade free.
fn returning(b: &mut Binders, result: Ty) -> CompTy {
    CompTy::ret(Grade::Var(b.grade()), result)
}

fn setting_row(value: Ty) -> Vec<(String, Ty)> {
    vec![("inherit".into(), Ty::unit()), ("set".into(), value)]
}

/// The table `form` declares.
pub fn declared(form: Form) -> &'static Table {
    match form {
        Form::Within => &WITHIN,
        Form::Grant => &grant::GRANT,
        Form::Rc => &RC,
    }
}

/// `declared` against `found`, a clash worded by `why` ([`refine`]).
pub(super) fn unify_as(
    u: &mut Unifier,
    why: &Reason,
    declared: TyId,
    found: TyId,
) -> Result<(), Clash> {
    u.unify_ty(declared, found)
        .map_err(|err| refine(u, why, declared, found, err))
}

/// `declared` against `found`, two computations, a clash worded by `why`:
/// under a table, two producers whose values clashed by the values' clash.
pub(super) fn unify_comp_as(
    u: &mut Unifier,
    why: &Reason,
    declared: CompId,
    found: CompId,
) -> Result<(), Clash> {
    u.unify_comp(declared, found).map_err(|mut err| {
        match (
            why,
            err.payload.take(),
            u.inspect_comp(declared),
            u.inspect_comp(found),
        ) {
            (
                &Reason::Declared(table),
                Some(payload),
                CompHead::Return(_, declared),
                CompHead::Return(_, found),
            ) => table_clash(u, table, declared, found, payload),
            _ => Box::new((*err, why.clone())),
        }
    })
}

/// `err`, the clash of `declared` with `found`, worded by the innermost table
/// or vocabulary of `why` that clashed, else by `why`.
fn refine(
    u: &mut Unifier,
    why: &Reason,
    declared: TyId,
    found: TyId,
    err: Box<UnifyError>,
) -> Clash {
    let list = |u: &Unifier, ty| u.inspect_ty_head(ty) == Some(Head::List);
    match *why {
        Reason::Declared(table) => table_clash(u, table, declared, found, err),
        // The element's table words a clash only beneath two lists.
        Reason::Each { table, .. } if list(u, declared) && list(u, found) => {
            table_clash(u, table, declared, found, err)
        }
        Reason::Vocabulary(vocab) => vocab_clash(u, vocab, declared, found, err),
        _ => Box::new((*err, why.clone())),
    }
}

/// `outer`, the clash of a value with a total table's type, worded by the first
/// key whose field clashed; when none did, the label set clashed, and the table
/// words it.
fn table_clash(
    u: &mut Unifier,
    table: &'static Table,
    declared: TyId,
    found: TyId,
    outer: Box<UnifyError>,
) -> Clash {
    let fields: Vec<_> = table
        .keys
        .iter()
        .filter_map(|key| Some((key, u.record_field_at(declared, found, key.label)?)))
        .collect();
    // One probe, worded inside it: a clash between two fields is the later
    // one's, and its nested wording sees the earlier equations.
    u.probe(|u| {
        fields.into_iter().find_map(|(key, (d, f))| {
            let err = u.unify_ty(d, f).err()?;
            Some(refine(u, &key.why(table), d, f, err))
        })
    })
    .unwrap_or_else(|| Box::new((*outer, Reason::Declared(table))))
}

fn vocab_clash(
    u: &mut Unifier,
    vocab: &'static Vocab,
    declared: TyId,
    found: TyId,
    outer: Box<UnifyError>,
) -> Clash {
    vocab
        .within
        .iter()
        .find_map(|&(tag, inner)| {
            let (inner_decl, inner_found) = u.variant_payload_at(declared, found, tag)?;
            let err = u.probe(|u| u.unify_ty(inner_decl, inner_found).err())?;
            Some(vocab_clash(u, inner, inner_decl, inner_found, err))
        })
        .unwrap_or_else(|| Box::new((*outer, Reason::Vocabulary(vocab))))
}

#[cfg(test)]
mod tests {
    use super::super::error::TypeErrorKind;
    use super::{Collection, Form, Holds, Key, Reason, Standing, Table, declared};
    use crate::syntax::parser::parse;
    use crate::test_helper::rc_source;
    use crate::ty::{Binders, Ty};
    use crate::{TypeError, elaborator::elaborate, typecheck};

    /// Every table, nested ones included, each once.
    fn all_tables() -> Vec<&'static Table> {
        let mut seen: Vec<&'static Table> = Vec::new();
        let mut pending = vec![
            declared(Form::Within),
            declared(Form::Grant),
            declared(Form::Rc),
        ];
        while let Some(table) = pending.pop() {
            if seen.iter().any(|t| std::ptr::eq(*t, table)) {
                continue;
            }
            seen.push(table);
            pending.extend(table.keys.iter().filter_map(|key| match key.holds {
                Holds::Table(sub) | Holds::Each(sub) => Some(sub),
                _ => None,
            }));
        }
        seen
    }

    #[test]
    fn a_total_table_holds_no_catch_all_and_nests_only_total_tables() {
        for table in all_tables() {
            for key in table.keys {
                match key.holds {
                    Holds::CatchAll => assert!(!table.total, "{}: {}", table.form, key.label),
                    Holds::Table(sub) if table.total => assert!(sub.total, "{}", sub.form),
                    Holds::Each(sub) => assert!(sub.total, "{}", sub.form),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn every_rc_key_has_a_blank() {
        for key in declared(Form::Rc).keys {
            assert!(key.blank.is_some(), "{}", key.label);
        }
    }

    #[test]
    fn a_partial_table_declares_no_blank() {
        for table in all_tables().into_iter().filter(|t| !t.total) {
            for key in table.keys {
                assert_eq!(key.blank, None, "{} {}", table.form, key.label);
            }
        }
    }

    /// A record type's labels, and whether its row is closed.
    fn record_labels(ty: &Ty) -> (Vec<String>, bool) {
        use crate::ty::{RowNode, TyNode};
        let TyNode::Record(row) = ty.node() else {
            panic!("a record: {ty:?}")
        };
        let mut row = row.clone();
        let mut labels = Vec::new();
        while let RowNode::Extend(label, _, rest) = row.node() {
            labels.push(label.name().to_owned());
            let rest = rest.clone();
            row = rest;
        }
        (labels, matches!(row.node(), RowNode::Empty))
    }

    #[test]
    fn the_rc_type_is_a_closed_record_of_twelve_fields() {
        let (mut labels, closed) = record_labels(&super::RC.ty(&mut Binders::default()));
        assert!(closed);
        labels.sort();
        let mut keys: Vec<_> = super::RC.keys.iter().map(|key| key.label).collect();
        keys.sort_unstable();
        assert_eq!(labels.len(), 12);
        assert_eq!(labels, keys);
    }

    /// The type of `table` with `label`'s field replaced, or dropped for `None`.
    fn with_field(b: &mut Binders, table: &Table, label: &str, value: Option<&Ty>) -> Ty {
        use crate::ty::{Label, RowNode, TyNode};
        let TyNode::Record(mut row) = table.ty(b).node().clone() else {
            unreachable!("a total table's type is a record")
        };
        let mut fields = Vec::new();
        while let RowNode::Extend(Label::Field(name), ty, rest) = row.node() {
            let ty = if name == label { value } else { Some(ty) };
            fields.extend(ty.map(|ty| (name.clone(), ty.clone())));
            let rest = rest.clone();
            row = rest;
        }
        let fields: Vec<_> = (fields.iter())
            .map(|(label, ty)| (label.as_str(), ty.clone()))
            .collect();
        crate::ty::closed_record(&fields)
    }

    /// The reason the rc's type words its clash with `found` by.
    fn rc_clash(found: impl FnOnce(&mut Binders) -> Ty) -> Reason {
        let mut u = super::Unifier::new();
        let mut draw = |scheme: &crate::ty::Scheme| {
            let id = u.import_scheme(scheme);
            u.instantiate(id)
        };
        let declared = draw(&Binders::close(|b| super::RC.ty(b)));
        let found = draw(&Binders::close(found));
        super::unify_as(&mut u, &Reason::Declared(&super::RC), declared, found)
            .expect_err("a clash")
            .1
    }

    #[test]
    fn a_clash_with_a_total_table_is_worded_by_the_key_that_clashed() {
        use crate::ty::CompTy;
        let (rc, limits, hooks) = (&super::RC, &super::LIMITS, &super::manifest::HOOKS);

        let missing = rc_clash(|b| {
            let partial = with_field(b, limits, "core-bytes", None);
            with_field(b, rc, "limits", Some(&partial))
        });
        assert!(
            matches!(missing, Reason::Declared(t) if std::ptr::eq(t, limits)),
            "{missing:?}"
        );

        let payload = rc_clash(|b| {
            let ill = Ty::thunk(CompTy::fun(Ty::int(), super::returning(b, Ty::unit())));
            let tags = (hooks.row)(b);
            let tags: Vec<_> = (tags.iter())
                .map(|(tag, ty)| {
                    (
                        tag.as_str(),
                        if tag == "post-exec" { &ill } else { ty }.clone(),
                    )
                })
                .collect();
            let hooks = Ty::list(crate::ty::closed_variant(&tags));
            let manifest = with_field(b, &super::manifest::MANIFEST, "hooks", Some(&hooks));
            with_field(b, rc, "plugins", Some(&Ty::list(manifest)))
        });
        assert!(
            matches!(payload, Reason::Vocabulary(v) if std::ptr::eq(v, hooks)),
            "{payload:?}"
        );

        let labels = rc_clash(|b| with_field(b, rc, "bell", None));
        assert!(
            matches!(labels, Reason::Declared(t) if std::ptr::eq(t, rc)),
            "{labels:?}"
        );
    }

    #[test]
    fn rc_nested_setting_blanks_match_their_keys() {
        for key in declared(Form::Rc).keys {
            let Holds::Table(table) = &key.holds else {
                continue;
            };
            assert!(table.keys.iter().all(|key| key.blank == Some("`inherit")));
            let fields = table
                .keys
                .iter()
                .map(|key| format!("{}: `inherit", key.label))
                .collect::<Vec<_>>()
                .join(", ");
            assert_eq!(key.blank, Some(format!("[{fields}]").as_str()));
        }
    }

    pub(super) fn table_errors(form: Form, src: &str) -> Vec<TypeError> {
        let ast = parse(src).unwrap_or_else(|e| panic!("parse error in {src:?}: {e:?}"));
        let top = match elaborate(&ast, [], None, &mut crate::compile::no_modules) {
            Ok(top) => top,
            Err(crate::compile::CompileError::Types(errors)) => return errors,
            Err(e) => panic!("elaborate error in {src:?}: {e:?}"),
        };
        typecheck(
            &top,
            crate::test_helper::core_schemes(),
            crate::typecheck::Unit::Host(declared(form)),
        )
        .err()
        .unwrap_or_default()
    }

    /// A key's diagnosis sits at its written value.
    #[test]
    fn contract_diagnostics_sit_at_what_was_written() {
        let cases = [
            (
                Form::Rc,
                format!("let a = 1\n{}", rc_source(&[("bell", "7")])),
                "7",
            ),
            (
                Form::Grant,
                "let a = 1\nreturn [detach: true]".into(),
                "true",
            ),
            (Form::Grant, "let a = 1\nreturn [fs: [nope: 7]]".into(), "7"),
        ];
        for (form, src, at) in cases {
            let [err] = &table_errors(form, &src)[..] else {
                panic!("{form:?} {src:?}: one diagnosis expected");
            };
            let pos = err.pos.expect("a located diagnosis");
            let want = src.rfind(at).unwrap();
            assert_eq!(pos.start as usize, want, "{form:?} {src:?}");
        }
    }
    pub(super) fn checked(form: Form, src: &str) -> crate::ir::Toplevel {
        let ast = parse(src).expect("parse");
        let top = elaborate(&ast, [], None, &mut crate::compile::no_modules).expect("elaborate");
        typecheck(
            &top,
            crate::test_helper::core_schemes(),
            crate::typecheck::Unit::Host(declared(form)),
        )
        .unwrap_or_else(|errors| panic!("{src}: {errors:?}"))
    }

    #[test]
    fn handler_records_are_refused_with_the_map_spelling() {
        for (form, src) in [
            (
                Form::Rc,
                rc_source(&[("handlers", "[foo: { |a| echo hi }]")]),
            ),
            (
                Form::Rc,
                rc_source(&[(
                    "plugins",
                    "[[name: 'p', handlers: [foo: { |a| echo hi }], hooks: [], keybindings: []]]",
                )]),
            ),
        ] {
            let errors = table_errors(form, &src);
            let [error] = &errors[..] else {
                panic!("{errors:?}")
            };
            assert!(matches!(
                error.reason,
                Some(Reason::Collection(Collection::Handlers))
            ));
            assert!(matches!(error.kind, TypeErrorKind::TyMismatch { .. }));
            let hint = error.hint().expect("handler map spelling");
            assert!(hint.contains("write `[:, foo: { |args| … }]`"), "{hint}");
            let pos = error
                .pos
                .expect("the refused handler map has a source location");
            assert!(src[pos.start as usize..pos.end as usize].contains("[foo:"));
        }
    }

    #[test]
    fn written_host_handler_maps_keep_each_arms_obligation_and_duplicate_span() {
        let arms = "[:, first: { |args| return 1 }, second: { |args| return true }]";
        let source = rc_source(&[("handlers", arms)]);
        let errors = table_errors(Form::Rc, &source);
        assert_eq!(errors.len(), 2, "{source}: {errors:?}");
        for (error, name, arm) in [
            (&errors[0], "first", "{ |args| return 1 }"),
            (&errors[1], "second", "{ |args| return true }"),
        ] {
            assert!(
                matches!(&error.reason, Some(Reason::StandsIn(Standing::Command(found))) if found == name),
                "{source}: {error:?}"
            );
            let pos = error.pos.expect("arm");
            assert_eq!(&source[pos.start as usize..pos.end as usize], arm);
        }
        let source = rc_source(&[(
            "handlers",
            "[:, tool: { |args| echo first }, tool: { |args| echo second }]",
        )]);
        let errors = table_errors(Form::Rc, &source);
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(matches!(&error.kind, TypeErrorKind::DuplicateField { label } if label == "tool"));
        let pos = error.pos.expect("second arm");
        assert_eq!(
            &source[pos.start as usize..pos.end as usize],
            "{ |args| echo second }"
        );
    }

    #[test]
    fn contracts_reach_decoder_sites_before_freezing() {
        use crate::ir::ValClos;
        use crate::ir::{CompKind, Phrase};
        use crate::ty::Fixings;
        for (form, returned, accepted, (refused, pointer), use_text) in [
            (
                Form::Rc,
                rc_source(&[("umask", "$d")]),
                ValClos::variant("set", Some(ValClos::string("022"))),
                (ValClos::int(5), ""),
                "$d",
            ),
            (
                Form::Rc,
                rc_source(&[("handlers", "[:, foo: { |a| return $d }]")]),
                ValClos::UNIT,
                (ValClos::int(5), ""),
                "return $d",
            ),
            (
                Form::Rc,
                rc_source(&[("env", "$d")]),
                ValClos::map([("A".into(), ValClos::string("1"))]),
                // An outer-map check alone would let this entry through.
                (ValClos::map([("A".into(), ValClos::int(1))]), "/A"),
                "$d",
            ),
            (
                Form::Rc,
                rc_source(&[(
                    "plugins",
                    "[[name: $d, handlers: [:], hooks: [], keybindings: []]]",
                )]),
                ValClos::string("p"),
                (ValClos::int(5), ""),
                "$d",
            ),
        ] {
            let src = format!("let d = echo 5 | from-json; {returned}");
            let top = checked(form, &src);
            let Phrase::Define { comp, .. } = &top.phrases[0].item else {
                panic!("definition")
            };
            let CompKind::Pipeline { stages } = &comp.item else {
                panic!("pipeline")
            };
            let CompKind::Exec(exec) = &stages.last().unwrap().item else {
                panic!("decoder")
            };
            let site = exec.site.as_ref().expect("decoder admission");
            site.admit(&accepted, &Fixings::default())
                .unwrap_or_else(|error| panic!("{src}: {error}"));
            let mismatch = site
                .admit(&refused, &Fixings::default())
                .expect_err("the contract must constrain the decoder before execution");
            assert_eq!(mismatch.failure().pointer, pointer, "{src}");
            let witness = mismatch
                .witness()
                .expect("the returned use constrains the decoder");
            assert!(
                src[witness.start as usize..witness.end as usize].contains(use_text),
                "{src}: {witness:?}"
            );
        }
    }

    #[test]
    fn prompt_and_startup_are_settings_of_a_block() {
        let (prompt, block) = (&super::SETTING_PROMPT, &super::SETTING_BLOCK);
        for (label, value, vocab, hint) in [
            (
                "prompt",
                "`set { |x| return \"> \" }",
                prompt,
                prompt.payload,
            ),
            ("prompt", "`set { echo hi }", prompt, prompt.payload),
            ("startup", "`set 5", block, block.payload),
            ("prompt", "{ return 'x' }", prompt, prompt.untagged),
        ] {
            let src = rc_source(&[(label, value)]);
            let errors = table_errors(Form::Rc, &src);
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}")
            };
            assert!(
                matches!(error.reason, Some(Reason::Vocabulary(v)) if std::ptr::eq(v, vocab)),
                "{src}: {:?}",
                error.reason
            );
            assert_eq!(error.hint().as_deref(), Some(hint), "{src}");
        }
        checked(
            Form::Rc,
            &rc_source(&[
                ("prompt", "`set { return '> ' }"),
                ("startup", "`set { echo hi }"),
            ]),
        );
    }

    #[test]
    fn handler_maps_check_shapes_and_computed_members() {
        for returned in ["[]", "[:, foo: 1]"] {
            let src = rc_source(&[("handlers", returned)]);
            assert!(!table_errors(Form::Rc, &src).is_empty(), "{src}");
        }
        for returned in [
            "[:]",
            "[$key: { |a| echo ...$a }]",
            "[:, echo: { |a| echo ...$a }]",
        ] {
            checked(
                Form::Rc,
                &format!("let key = 'foo'; {}", rc_source(&[("handlers", returned)])),
            );
        }
    }

    #[test]
    fn computed_handler_refusal_names_the_obligation_not_a_fabricated_head() {
        let errors = table_errors(
            Form::Rc,
            &format!(
                "let key = 'foo'; {}",
                rc_source(&[("handlers", "[$key: { |a| return 5 }]")])
            ),
        );
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(matches!(
            error.reason,
            Some(Reason::Collection(Collection::Handlers))
        ));
        let hint = error.hint().expect("handler command obligation");
        assert!(hint.contains("a handler stands in for a command"), "{hint}");
        assert!(!hint.contains("<computed>"), "{hint}");
        assert!(!error.to_string().contains("<computed>"));
    }

    #[test]
    fn decoded_data_is_rejected_as_handlers_before_a_later_field() {
        let src = format!(
            "let d = echo '\"x\"' | from-json; {}",
            rc_source(&[("handlers", "$d"), ("surface", "$d")])
        );
        let errors = table_errors(Form::Rc, &src);
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        let TypeErrorKind::KindMismatch { kind, witness, .. } = &error.kind else {
            panic!("{error:?}")
        };
        assert_eq!(*kind, crate::ty::Kind::Data);
        let witness = witness.expect("the decoder call imposes DATA");
        assert_eq!(
            &src[witness.start as usize..witness.end as usize],
            "from-json"
        );
        assert!(matches!(
            error.reason,
            Some(Reason::Collection(Collection::Handlers))
        ));
        let pos = error.pos.expect("the handlers use");
        assert_eq!(pos.start as usize, src.find("$d").unwrap());
        assert_eq!(&src[pos.start as usize..pos.end as usize], "$d");
    }

    #[test]
    fn written_options_refuse_a_shared_payload_at_its_second_use() {
        static TABLE: Table = Table {
            form: "test",
            total: false,
            keys: &[
                Key {
                    label: "a",
                    holds: Holds::At(|_| Ty::bool()),
                    blank: None,
                    reason: None,
                },
                Key {
                    label: "b",
                    holds: Holds::At(|_| Ty::string()),
                    blank: None,
                    reason: None,
                },
            ],
        };
        let src = "let x = echo true | from-json; return [a: $x, b: $x]";
        let ast = parse(src).expect("parse");
        let top = elaborate(&ast, [], None, &mut crate::compile::no_modules).expect("elaborate");
        let errors = typecheck(
            &top,
            crate::test_helper::core_schemes(),
            crate::typecheck::Unit::Host(&TABLE),
        )
        .expect_err("the shared payload cannot be both Bool and String");
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(matches!(&error.kind, TypeErrorKind::TyMismatch { .. }));
        assert_eq!(
            error.kind.render_message(),
            "couldn't match type String with type Bool"
        );
        let pos = error.pos.expect("second use");
        assert_eq!(pos.start as usize, src.rfind("$x").unwrap());
        assert_eq!(&src[pos.start as usize..pos.end as usize], "$x");
    }

    fn script_errors(src: &str) -> Vec<TypeError> {
        let ast = parse(src).unwrap_or_else(|e| panic!("parse error in {src:?}: {e:?}"));
        let top = elaborate(&ast, [], None, &mut crate::compile::no_modules).expect("elaborate");
        typecheck(
            &top,
            crate::test_helper::core_schemes(),
            crate::typecheck::Unit::Script,
        )
        .expect_err("expected type errors")
    }

    #[test]
    fn vocabulary_refinement_terminates_on_cyclic_lists() {
        use crate::fact::Vocabulary;
        for (rhs, expected_vocab) in [
            ("[$x]", Vocabulary::ExecTarget),
            ("[`dir $x]", Vocabulary::DirTarget),
        ] {
            let src = format!(
                "let f = {{ |x| let y = if true {{ return $x }} else {{ return {rhs} }}; \
                 grant [exec: [allow: $y]] {{ echo hi }} }}"
            );
            let errors = script_errors(&src);
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}");
            };
            assert!(
                matches!(error.reason, Some(Reason::Vocabulary(v)) if v.id == expected_vocab),
                "{src}: {:?}",
                error.reason
            );
        }
    }

    #[test]
    fn nested_vocabulary_matches_only_at_declared_list_depth() {
        use crate::fact::Vocabulary;
        for wrong_depth in ["`dir 42", "[[`dir 42]]"] {
            let src = format!("grant [exec: [allow: {wrong_depth}]] {{ return 1 }}");
            let errors = script_errors(&src);
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}");
            };
            assert!(
                matches!(error.reason, Some(Reason::Vocabulary(v)) if v.id == Vocabulary::ExecTarget),
                "{src}: {:?}",
                error.reason
            );
        }
        for (at_depth, want_hint) in [
            ("[`dir 42]", super::DIR_TARGET.untagged),
            ("[`dir `cwd 42]", super::DIR_TARGET.payload),
        ] {
            let src = format!("grant [exec: [allow: {at_depth}]] {{ return 1 }}");
            let errors = script_errors(&src);
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}");
            };
            assert!(
                matches!(error.reason, Some(Reason::Vocabulary(v)) if v.id == Vocabulary::DirTarget),
                "{src}: {:?}",
                error.reason
            );
            assert_eq!(error.hint().as_deref(), Some(want_hint), "{src}");
        }
    }

    #[test]
    fn failed_vocabulary_options_do_not_leak_nested_payload_bindings() {
        for (allow, refused) in [
            ("[[`dir $z]]", "[`dir $z]"),
            ("[`dir $z, `bogus]", "`bogus"),
        ] {
            let src = format!(
                "let f = {{ |z| grant [exec: [allow: {allow}]] {{ return 1 }}; return $[1 + $z] }}"
            );
            let errors = script_errors(&src);
            let [error] = &errors[..] else {
                panic!("{src} leaked a binding into `$z`: {errors:?}");
            };
            let pos = error.pos.expect("located at the refused element");
            assert_eq!(&src[pos.range()], refused);
        }
    }

    #[test]
    fn a_bound_rc_missing_a_key_is_worded_by_the_key_with_its_blank() {
        let rc = &super::RC;
        let without_bell = (rc_source(&[]).lines())
            .filter(|line| !line.trim_start().starts_with("bell:"))
            .collect::<Vec<_>>()
            .join("\n")
            .replacen("return", "let cfg =", 1);
        for (bound, needs) in [
            (without_bell.as_str(), "`bell: false`"),
            ("let cfg = [edit-mode: vi]", "at its default"),
        ] {
            let src = format!("{bound}\nreturn $cfg");
            let errors = table_errors(Form::Rc, &src);
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}")
            };
            assert!(
                matches!(error.reason, Some(Reason::Declared(t)) if std::ptr::eq(t, rc)),
                "{src}: {error:?}"
            );
            assert!(
                matches!(error.kind, TypeErrorKind::RowMissingField { .. }),
                "{src}: {error:?}"
            );
            let hint = error.hint().expect("the missing key");
            assert!(hint.starts_with("`rc` needs"), "{src}: {hint}");
            assert!(hint.contains(needs), "{src}: {hint}");
        }
    }

    #[test]
    fn a_nested_clash_is_worded_while_earlier_fields_hold() {
        let rc = rc_source(&[
            ("umask", "$x"),
            (
                "limits",
                "[open-files: $x, core-bytes: `inherit, stack-bytes: `inherit]",
            ),
        ]);
        let src = format!("let mk = {{ |x| {rc} }}\nmk `inherit");
        let int = &super::SETTING_INT;
        let errors = table_errors(Form::Rc, &src);
        let [error] = &errors[..] else {
            panic!("{src}: {errors:?}")
        };
        assert!(
            matches!(error.reason, Some(Reason::Vocabulary(v)) if std::ptr::eq(v, int)),
            "{src}: {error:?}"
        );
    }

    #[test]
    fn a_plugins_value_that_is_no_list_is_worded_as_a_list() {
        let manifest = &super::manifest::MANIFEST;
        for plugins in ["[:]", "$p"] {
            let src = format!("let p = [:]\n{}", rc_source(&[("plugins", plugins)]));
            let errors = table_errors(Form::Rc, &src);
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}")
            };
            assert!(
                matches!(error.reason, Some(Reason::Each { key: "plugins", .. })),
                "{src}: {error:?}"
            );
            let hint = error.hint().expect("the list's spelling");
            assert!(hint.contains("`[]`"), "{src}: {hint}");
            assert!(hint.contains("[[name: …, handlers: [:]"), "{src}: {hint}");
        }
        // Both lists: the element is worded by the manifest.
        let src = rc_source(&[("plugins", "[[:]]")]);
        let errors = table_errors(Form::Rc, &src);
        let [error] = &errors[..] else {
            panic!("{src}: {errors:?}")
        };
        assert!(
            matches!(error.reason, Some(Reason::Declared(t)) if std::ptr::eq(t, manifest)),
            "{src}: {error:?}"
        );
    }

    /// Two plugins' handlers of one event, or of their bindings, returning
    /// `()`: one a command and one whose grade a `let` fixed to a value. Each
    /// is valid alone, they clash when listed together, and a trailing
    /// `return ()` frees the grade.
    #[test]
    fn unit_handlers_of_opposite_fixed_grades_clash_unless_one_returns_afresh() {
        let twice = "let twice = { |f| let _ = !$f; !$f }";
        let hooked: fn(&str) -> String = |handler| {
            format!("[name: 'p', handlers: [:], hooks: [`chpwd {handler}], keybindings: []]")
        };
        let bound: fn(&str) -> String = |handler| {
            format!(
                "[name: 'p', handlers: [:], hooks: [], \
                 keybindings: [[key: alt-z, guard: `always, handler: {handler}]]]"
            )
        };
        let (writes, fixed, fresh) = (
            "{ |e| echo changed }",
            "{ |e| twice { return () } }",
            "{ |e| twice { return () }; return () }",
        );
        let rc = |manifests: &[String]| {
            let plugins = format!("[{}]", manifests.join(", "));
            format!("{twice}\n{}", rc_source(&[("plugins", &plugins)]))
        };
        for (manifest, sharers) in [
            (hooked, "an event's handlers"),
            (bound, "every listed binding"),
        ] {
            for alone in [writes, fixed] {
                checked(Form::Rc, &rc(&[manifest(alone)]));
            }
            let src = rc(&[manifest(writes), manifest(fixed)]);
            let errors = table_errors(Form::Rc, &src);
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}")
            };
            let hint = error.hint().expect("the grade clash's remedy");
            assert!(hint.contains(sharers), "{src}: {hint}");
            assert!(
                hint.contains("End the latter with `return ()`"),
                "{src}: {hint}"
            );
            checked(Form::Rc, &rc(&[manifest(writes), manifest(fresh)]));
        }
    }
}
