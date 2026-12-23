//! A declared table is a closed keyset.
//!
//! A total table is a closed record type; its values may be computed, and
//! literals are checked field by field. A partial table is a set of optional
//! clauses whose keys must be written.

mod grant;
mod manifest;

use std::fmt;

#[cfg(test)]
use grant::DIR_TARGET;

use super::builtins::{TypeRule, handlers_ty};
use super::error::{Clash, Collection, Reason, Standing, TypeErrorKind, UnifyError};
use super::unify::{CompHead, CompId, TyId, Unifier};
use crate::fact::{DecodeCause, GrantFailure, Vocabulary};
use crate::ty::{Binders, CompTy, Grade, Head, Kind, Label, Row, Ty, closed_record};

/// Identifier of a declared table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Within,
    Grant,
    Rc,
    Plugins,
}

/// What a table holds one of its labels to.
pub enum Holds {
    /// Held at the scheme `rule` draws, instantiated at the occurrence as a
    /// builtin's is.
    At(TypeRule),
    /// The handler map.
    Handlers,
    /// `within`'s catch-all handler, inferred in context.
    CatchAll,
    /// A nested table: a total one's type, or a partial one written as a
    /// record. A written record is checked key by key as its parent is.
    Table(&'static Table),
    /// A list of a total table, and how to write one; a written list is checked
    /// element by element.
    Each(&'static Table, &'static str),
}

/// The tags one closed variant row offers, as the words a clash with it uses.
///
/// `row` determines the admitted tags and the vocabulary shared by static
/// and decoder diagnostics.
pub struct Vocab {
    pub id: Vocabulary,
    /// The row's tags with their payloads, in the order a refusal lists them.
    pub row: fn(&mut Binders) -> Vec<(String, Ty)>,
    /// Advice for a value that is no tag at all.
    pub untagged: &'static str,
    /// Advice for a tag whose payload is the wrong type.
    pub payload: &'static str,
    /// Tags whose payload words its own clash.
    pub within: &'static [(&'static str, Reason)],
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
                    Row::extend(Label::Case(tag.into()), ty, rest)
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

    /// The advice kept for `tag`, a tag refused on purpose.
    pub fn miss(&self, tag: &str) -> Option<String> {
        self.id.miss(tag)
    }

    /// The rejected vocabulary member, without diagnostic prose as identity.
    pub fn refuse(&self, tag: &str) -> GrantFailure {
        GrantFailure::UnknownVocabulary {
            vocabulary: self.id,
            tag: tag.to_owned(),
            offered: self.names(),
        }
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
            Holds::Each(sub, _) => Ty::list(sub.ty(b)),
            Holds::Handlers => handlers_ty(),
            Holds::CatchAll => unreachable!("only within's partial table holds a catch-all"),
        }
    }

    /// The reason a clash at this key is worded by.
    pub(super) fn why(&self, table: &Table) -> Reason {
        match self.holds {
            Holds::Table(sub) => Reason::Declared(sub),
            Holds::Each(sub, written) => Reason::Each {
                key: self.label,
                table: sub,
                written,
            },
            _ => self.reason.clone().unwrap_or(Reason::OptionField {
                form: table.form,
                key: self.label,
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
    /// The closed record of a total table's keys, drawn under `b`.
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
            .map(|key| (key.label, key.ty(b)))
            .collect();
        closed_record(&fields)
    }

    /// The labels this table offers a writer.
    pub fn offered(&self) -> Vec<&'static str> {
        self.keys.iter().map(|k| k.label).collect()
    }

    /// A key this table does not name, with its declared alternatives.
    pub fn unknown_key(&self, key: &str) -> DecodeCause {
        DecodeCause::UnknownField {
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

/// The rc file's table. `RcPlan::decode` applies its values.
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

/// `plugins.ral`'s table, a file of its own so that a plugin's fault leaves the
/// rc standing.
static PLUGINS: Table = Table {
    form: "plugins file",
    keys: &[Key {
        label: "plugins",
        holds: Holds::Each(&manifest::MANIFEST, manifest::LISTING),
        blank: Some("[]"),
        reason: None,
    }],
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
        Form::Plugins => &PLUGINS,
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
    match *why {
        Reason::Declared(table) => table_clash(u, table, declared, found, err),
        // The table words a clash inside a list, or inside an element.
        Reason::Each { table, .. }
            if matches!(
                (u.inspect_ty_head(declared), u.inspect_ty_head(found)),
                (Some(Head::List), Some(Head::List)) | (Some(Head::Record), Some(Head::Record))
            ) =>
        {
            table_clash(u, table, declared, found, err)
        }
        Reason::Vocabulary(vocab) => vocab_clash(u, vocab, declared, found, err),
        Reason::Payload(_) | Reason::Keybinding => Box::new((*result_label(err), why.clone())),
        _ => Box::new((*err, why.clone())),
    }
}

/// `err`, or where it is a handler's result with a label out of place, that
/// label's own clash, which says more than the two types.
fn result_label(mut err: Box<UnifyError>) -> Box<UnifyError> {
    match err.payload.take() {
        Some(inner)
            if matches!(
                inner.kind,
                TypeErrorKind::RowExtraField { .. } | TypeErrorKind::RowMissingField { .. }
            ) =>
        {
            inner
        }
        _ => err,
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
    // Diagnose in the same probe so later fields see earlier constraints.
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
        .find_map(|(tag, inner)| {
            let (inner_decl, inner_found) = u.variant_payload_at(declared, found, tag)?;
            let err = u.probe(|u| u.unify_ty(inner_decl, inner_found).err())?;
            Some(refine(u, inner, inner_decl, inner_found, err))
        })
        .unwrap_or_else(|| Box::new((*outer, Reason::Vocabulary(vocab))))
}

#[cfg(test)]
mod tests {
    use super::{Form, Holds, Key, Reason, Table, declared};
    use crate::test_helper::{core_schemes, plugins_source, rc_source};
    use crate::ty::{Binders, Ty};
    use crate::typecheck::tests::{accepts, check, refuses};
    use crate::typecheck::{TypeErrorKind, Unit};

    const SCRIPT: Unit = Unit::Script;

    fn rc_file() -> Unit {
        Unit::Host(declared(Form::Rc))
    }

    fn plugins_file() -> Unit {
        Unit::Host(declared(Form::Plugins))
    }

    /// Every table, nested ones included, each once.
    fn all_tables() -> Vec<&'static Table> {
        let mut seen: Vec<&'static Table> = Vec::new();
        let mut pending = vec![
            declared(Form::Within),
            declared(Form::Grant),
            declared(Form::Rc),
            declared(Form::Plugins),
        ];
        while let Some(table) = pending.pop() {
            if seen.iter().any(|t| std::ptr::eq(*t, table)) {
                continue;
            }
            seen.push(table);
            pending.extend(table.keys.iter().filter_map(|key| match key.holds {
                Holds::Table(sub) | Holds::Each(sub, _) => Some(sub),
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
                    Holds::Each(sub, _) => assert!(sub.total, "{}", sub.form),
                    _ => {}
                }
            }
        }
    }

    /// Only a total table is written out in full, so only it declares blanks.
    #[test]
    fn the_blanks_are_the_total_tables() {
        for table in all_tables() {
            for key in table.keys.iter().filter(|_| !table.total) {
                assert_eq!(key.blank, None, "{} {}", table.form, key.label);
            }
        }
        for key in (declared(Form::Rc).keys.iter()).chain(declared(Form::Plugins).keys) {
            assert!(key.blank.is_some(), "{}", key.label);
            let Holds::Table(table) = &key.holds else {
                continue;
            };
            let nested = |key: &Key| format!("{}: {}", key.label, key.blank.unwrap());
            let fields: Vec<_> = table.keys.iter().map(nested).collect();
            assert_eq!(key.blank, Some(format!("[{}]", fields.join(", ")).as_str()));
        }
    }

    #[test]
    fn the_rc_type_is_a_closed_record_of_its_keys() {
        use crate::ty::{RowNode, TyNode};
        let TyNode::Record(mut row) = super::RC.ty(&mut Binders::default()).node().clone() else {
            panic!("a record")
        };
        let mut labels = Vec::new();
        while let RowNode::Extend(label, _, rest) = row.node() {
            labels.push(label.name().to_owned());
            row = rest.clone();
        }
        assert!(matches!(row.node(), RowNode::Empty));
        let mut keys: Vec<_> = super::RC.keys.iter().map(|key| key.label).collect();
        keys.sort_unstable();
        labels.sort_unstable();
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
            let ty = if name.as_ref() == label {
                value
            } else {
                Some(ty)
            };
            fields.extend(ty.map(|ty| (name.clone(), ty.clone())));
            let rest = rest.clone();
            row = rest;
        }
        let fields: Vec<_> = fields
            .iter()
            .map(|(label, ty)| (label.as_ref(), ty.clone()))
            .collect();
        crate::ty::closed_record(&fields)
    }

    /// The reason `table`'s type words its clash with `found` by.
    fn clash_with(table: &'static Table, found: impl FnOnce(&mut Binders) -> Ty) -> Reason {
        let mut u = super::Unifier::new();
        let mut draw = |scheme: &crate::ty::Scheme| {
            let id = u.import_scheme(scheme);
            u.instantiate(id)
        };
        let declared = draw(&Binders::close(|b| table.ty(b)));
        let found = draw(&Binders::close(found));
        super::unify_as(&mut u, &Reason::Declared(table), declared, found)
            .expect_err("a clash")
            .1
    }

    #[test]
    fn a_clash_with_a_total_table_is_worded_by_the_key_that_clashed() {
        use crate::ty::CompTy;
        let (rc, limits, hooks) = (&super::RC, &super::LIMITS, &super::manifest::ADDS);

        let missing = clash_with(rc, |b| {
            let partial = with_field(b, limits, "core-bytes", None);
            with_field(b, rc, "limits", Some(&partial))
        });
        assert!(
            matches!(missing, Reason::Declared(t) if std::ptr::eq(t, limits)),
            "{missing:?}"
        );

        let payload = clash_with(&super::PLUGINS, |b| {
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
            let manifest = with_field(b, &super::manifest::MANIFEST, "adds", Some(&hooks));
            with_field(b, &super::PLUGINS, "plugins", Some(&Ty::list(manifest)))
        });
        assert!(
            matches!(payload, Reason::Payload(v) if std::ptr::eq(v, hooks)),
            "{payload:?}"
        );

        let labels = clash_with(rc, |b| with_field(b, rc, "bell", None));
        assert!(
            matches!(labels, Reason::Declared(t) if std::ptr::eq(t, rc)),
            "{labels:?}"
        );
    }

    /// A handler map is checked arm by arm, each blamed where it is written;
    /// one that is computed or no map is blamed whole, and no head invented.
    #[test]
    fn a_handler_map_is_blamed_where_it_is_written() {
        let rc = |arms: &str| format!("let key = 'foo'\n{}", rc_source(&[("handlers", arms)]));
        const MAP: &str = "write `[:, foo: { |args| … }]`";
        const COMMAND: &str = "a handler stands in for a command";
        refuses(
            rc_file(),
            &[
                (
                    &rc("[foo: { |a| echo hi }]"),
                    "T0010",
                    MAP,
                    "[foo: { |a| echo hi }]",
                ),
                (
                    &rc("[:, foo: { |a| return 1 }]"),
                    "T0011",
                    "an arm for `foo`",
                    "{ |a| return 1 }",
                ),
                (&rc("[:, foo: 1]"), "T0010", "", "1"),
                (
                    &rc("[$key: { |a| return 5 }]"),
                    "T0011",
                    COMMAND,
                    "[$key: { |a| return 5 }]",
                ),
                (&rc("[]"), "T0010", "the empty one is `[:]`", "[]"),
            ],
        );
        let two = rc("[:, a: { |a| return 1 }, b: { |a| return true }]");
        assert_eq!(check(rc_file(), core_schemes(), &two).unwrap_err().len(), 2);
        accepts(
            rc_file(),
            &[
                &rc("[:]"),
                &rc("[$key: { |a| echo ...$a }]"),
                &rc("[:, echo: { |a| echo ...$a }]"),
            ],
        );
        // Decoded data is no map of handlers, whatever a later field makes it.
        let src = format!(
            "let d = echo '\"x\"' | from-json; {}",
            rc_source(&[("handlers", "$d"), ("surface", "$d")])
        );
        refuses(rc_file(), &[(&src, "T0074", "", "$d")]);
        let error = &check(rc_file(), core_schemes(), &src).unwrap_err()[0];
        assert_eq!(error.pos.unwrap().start as usize, src.find("$d").unwrap());
        let TypeErrorKind::KindMismatch { witness, .. } = &error.kind else {
            panic!("{error:?}")
        };
        assert_eq!(
            &src[witness.expect("the decoder's call").range()],
            "from-json"
        );
    }

    #[test]
    fn contracts_reach_decoder_sites_before_freezing() {
        use crate::ir::{CompKind, Phrase};
        use crate::shell::runtime::Value;
        use crate::ty::Fixings;
        for (unit, returned, accepted, (refused, pointer), use_text) in [
            (
                rc_file(),
                rc_source(&[("umask", "$d")]),
                Value::variant("set", Some(Value::string("022"))),
                (Value::int(5), ""),
                "$d",
            ),
            (
                rc_file(),
                rc_source(&[("prompt", "`set { return $d }")]),
                Value::string("> "),
                (Value::int(5), ""),
                "return $d",
            ),
            (
                rc_file(),
                rc_source(&[("env", "$d")]),
                Value::map([("A".into(), Value::string("1"))]),
                // An outer-map check alone would let this entry through.
                (Value::map([("A".into(), Value::int(1))]), "/A"),
                "$d",
            ),
            (
                plugins_file(),
                plugins_source("[[name: $d, adds: []]]"),
                Value::string("p"),
                (Value::int(5), ""),
                "$d",
            ),
        ] {
            let src = format!("let d = echo 5 | from-json; {returned}");
            let top = check(unit, core_schemes(), &src).unwrap();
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
    fn a_setting_is_worded_by_its_vocabulary() {
        let (prompt, block) = (&super::SETTING_PROMPT, &super::SETTING_BLOCK);
        let int = &super::SETTING_INT;
        let umask = super::SETTING_STRING.payload;
        let rc = |label: &str, value: &str| rc_source(&[(label, value)]);
        refuses(
            rc_file(),
            &[
                (
                    &rc("prompt", "`set { |x| return \"> \" }"),
                    "T0011",
                    prompt.payload,
                    "`set { |x| return \"> \" }",
                ),
                (
                    &rc("prompt", "`set { echo hi }"),
                    "T0011",
                    prompt.payload,
                    "`set { echo hi }",
                ),
                (
                    &rc("prompt", "{ return 'x' }"),
                    "T0010",
                    prompt.untagged,
                    "{ return 'x' }",
                ),
                (&rc("startup", "`set 5"), "T0010", block.payload, "`set 5"),
                (&rc("umask", "`set 22"), "T0010", umask, "`set 22"),
            ],
        );
        let settings = [
            ("prompt", "`set { return '> ' }"),
            ("startup", "`set { echo hi }"),
            ("umask", "`set '022'"),
        ];
        accepts(rc_file(), &[&rc_source(&settings)]);
        // The clash at the nested field is worded while the earlier one holds.
        let limits = "[open-files: $x, core-bytes: `inherit, stack-bytes: `inherit]";
        let rc = rc_source(&[("umask", "$x"), ("limits", limits)]);
        let src = format!("let mk = {{ |x| {rc} }}\nmk `inherit");
        let errors = check(rc_file(), core_schemes(), &src).unwrap_err();
        let [error] = &errors[..] else {
            panic!("{errors:?}")
        };
        assert!(
            matches!(error.reason, Some(Reason::Vocabulary(v)) if std::ptr::eq(v, int)),
            "{error:?}"
        );
    }

    #[test]
    fn a_shared_payload_is_refused_at_its_second_use() {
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
        let says = "couldn't match type String with type Bool";
        refuses(Unit::Host(&TABLE), &[(src, "T0010", says, "$x")]);
        let error = &check(Unit::Host(&TABLE), core_schemes(), src).unwrap_err()[0];
        assert_eq!(error.pos.unwrap().start as usize, src.rfind("$x").unwrap());
    }

    /// A list's vocabulary words a clash at its own depth alone, terminates
    /// on a list of itself, and leaves no binding behind an option it tried.
    #[test]
    fn a_vocabulary_refines_a_clash_at_its_declared_depth() {
        use crate::fact::Vocabulary::{DirTarget, ExecTarget};
        let grant = |allow: &str| format!("grant [exec: [allow: {allow}]] {{ return 1 }}");
        let within = |x: &str, body: String| format!("let f = {{ |{x}| {body} }}");
        let cyclic = |rhs: &str| {
            let y = format!("let y = if true {{ return $x }} else {{ return {rhs} }}");
            within("x", format!("{y}; {}", grant("$y")))
        };
        let leaky = |allow: &str| within("z", format!("{}; return $[1 + $z]", grant(allow)));
        for (src, vocabulary, at) in [
            (grant("`dir 42"), ExecTarget, "`dir 42"),
            (grant("[[`dir 42]]"), ExecTarget, "[`dir 42]"),
            (grant("[`name git, 'x']"), ExecTarget, "'x'"),
            (grant("[`dir 42]"), DirTarget, "`dir 42"),
            (cyclic("[$x]"), ExecTarget, "$y"),
            (cyclic("[`dir $x]"), DirTarget, "$y"),
            (leaky("[[`dir $z]]"), ExecTarget, "[`dir $z]"),
            (leaky("[`dir $z, `bogus]"), ExecTarget, "`bogus"),
        ] {
            let errors = check(SCRIPT, core_schemes(), &src).unwrap_err();
            let [error] = &errors[..] else {
                panic!("{src}: {errors:?}");
            };
            assert!(
                matches!(error.reason, Some(Reason::Vocabulary(v)) if v.id == vocabulary),
                "{src}: {:?}",
                error.reason
            );
            assert_eq!(&src[error.pos.unwrap().range()], at, "{src}");
        }
        let (untagged, payload) = (super::DIR_TARGET.untagged, super::DIR_TARGET.payload);
        refuses(
            SCRIPT,
            &[
                (&grant("[`dir 42]"), "T0010", untagged, "`dir 42"),
                (&grant("[`dir `cwd 42]"), "T0010", payload, "`dir `cwd 42"),
            ],
        );
    }

    #[test]
    fn a_plugins_value_that_is_no_list_is_worded_as_a_list() {
        let file = |list: &str| format!("let p = [:]\n{}", plugins_source(list));
        const LIST: &str = "`plugins: [!{$p[zoxide] [`key alt-z]}]`";
        refuses(
            plugins_file(),
            &[
                (&file("[:]"), "T0010", LIST, "[:]"),
                (&file("$p"), "T0010", LIST, "$p"),
                (&file("[zoxide: [:]]"), "T0010", LIST, "[zoxide: [:]]"),
                (&file("[[:]]"), "T0010", LIST, "[:]"),
                (
                    &file("[{ [name: p, adds: []] }]"),
                    "T0010",
                    LIST,
                    "{ [name: p, adds: []] }",
                ),
            ],
        );
    }

    /// Two plugins' handlers of one event, returning `()`: one a command and one
    /// whose grade a `let` fixed to a value.  Each is valid alone, they clash
    /// when listed together, and a trailing `return ()` frees the grade.
    #[test]
    fn unit_handlers_of_opposite_fixed_grades_clash_unless_one_returns_afresh() {
        const REMEDY: &str = "End the latter with `return ()`";
        let (writes, fixed, fresh) = (
            "{ |e| echo changed }",
            "{ |e| twice { return () } }",
            "{ |e| twice { return () }; return () }",
        );
        let rc = |handlers: &[&str]| {
            let manifests: Vec<_> = (handlers.iter())
                .map(|handler| format!("[name: 'p', adds: [`chpwd {handler}]]"))
                .collect();
            let file = plugins_source(&format!("[{}]", manifests.join(", ")));
            format!("let twice = {{ |f| let _ = !$f; !$f }}\n{file}")
        };
        let (clash, at) = (rc(&[writes, fixed]), format!("`chpwd {fixed}"));
        accepts(
            plugins_file(),
            &[&rc(&[writes]), &rc(&[fixed]), &rc(&[writes, fresh])],
        );
        for says in ["an event's handlers", REMEDY] {
            refuses(plugins_file(), &[(&clash, "T0011", says, &at)]);
        }
    }
}
