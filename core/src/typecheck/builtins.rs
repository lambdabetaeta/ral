//! Type-checker side of the builtin registry.
//!
//! Value entries select a rule through `builtin_registry!`'s `ty:` field.
//! Argv entries have the named-handler type.
//!
//! Scheme factories draw their variables from a local [`Binders`] supply,
//! independent of any inference session.

use super::error::ArmTarget;
use super::unify::{TyId, Unifier};
use crate::fact::{
    DirEntry, ErrorRecord, FileInfo, Io, Observation, Receipt, StatedFailure, WorkerRow,
};
use crate::process::CancelCause;
use crate::syntax::Name;
use crate::ty::{
    Binders, CompShape, CompTy, CompTyNode, Grade, Kind, Row, Scheme, Ty, TyNode, TyVar, Typed,
    ValShape, closed_record, closed_variant,
};
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

/// A type under the binders it draws: a builtin's, or a declared key's.
pub type TypeRule = fn(&mut Binders) -> Ty;

/// Extra non-typing behaviour a builtin's [`Decl`] carries: which diagnostic
/// an over-application or a literal misuse earns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinDiagnostic {
    None,
    /// A `from-*` decoder: an argument is not an arity slip but a misreading
    /// of where the bytes come from.
    Decoder,
    /// `fail` and `raise`: each is given what the other takes.
    StatedFailure,
}

/// The builtin's argument convention.
#[derive(Debug, Clone, Copy)]
pub enum Convention {
    /// First-class as `$name`; curried application leaves an η residual while partial.
    Value(TypeRule),
    /// An argv builtin is available to bare command heads; `^name` bypasses it.
    /// [`ArgvAdmits`] checks the arguments; the body receives the original values.
    Argv(ArgvAdmits),
}

/// Arguments admitted before opening the call's redirects.
#[derive(Debug, Clone, Copy)]
pub enum ArgvAdmits {
    /// Every value but `()`.
    Printable,
    /// Arguments that can become program words.
    Words,
}

#[derive(Clone, Copy)]
pub(crate) enum Arm<'a> {
    Named(&'a Name),
    CatchAll,
}

/// A named command's handler type: `[String] → Command`.
fn command_handler() -> CompTy {
    CompTy::fun(Ty::argv(), CompTy::command())
}

impl Arm<'_> {
    pub(crate) fn ty(self) -> CompTy {
        match self {
            Self::Named(_) => command_handler(),
            Self::CatchAll => CompTy::fun(Ty::string(), command_handler()),
        }
    }

    /// The parameters of [`Self::ty`], embedded in `u`.
    pub(crate) fn params(self, u: &mut Unifier) -> Vec<TyId> {
        let ty = self.ty();
        let mut params = Vec::new();
        let mut at = &ty;
        while let CompTyNode::Fun(param, rest) = at.node() {
            params.push(u.embed_ty(param));
            at = rest;
        }
        params
    }

    pub(crate) fn standing(self) -> ArmTarget {
        match self {
            Self::Named(name) => ArmTarget::Command(Arc::clone(name)),
            Self::CatchAll => ArmTarget::EveryCommand,
        }
    }
}

pub(super) fn handlers_ty() -> Ty {
    Ty::map(Ty::thunk(command_handler()))
}

/// The names that are read as literals, with a `$` or without, so nothing
/// binds them.
pub(crate) const LANGUAGE_CONSTANTS: [&str; 2] = ["true", "false"];

/// Curry depth and whether the scheme settles at `Unit`.
#[derive(Debug, Clone, Copy)]
struct Spine {
    arity: usize,
    settles_at_unit: bool,
}

impl Spine {
    fn of(scheme: &Arc<Scheme>) -> Self {
        let Some((params, end)) = scheme.spine() else {
            return Self {
                arity: 0,
                settles_at_unit: false,
            };
        };
        Self {
            arity: params.len(),
            settles_at_unit: matches!(
                scheme[end].shape,
                CompShape::Return(_, ret) if scheme[ret].shape == ValShape::Unit
            ),
        }
    }
}

/// A doc of the shape `usage  — prose`, split; `None` if it gives no usage.
pub(crate) fn split_usage(doc: &str) -> Option<(&str, &str)> {
    doc.split_once("  — ")
}

/// The parameters that `usage` writes, each as `<name>`.
fn param_names(usage: &str) -> Vec<Name> {
    (usage.split_whitespace())
        .filter_map(|word| word.strip_prefix('<')?.strip_suffix('>'))
        .map(Name::from)
        .collect()
}

/// A builtin declaration. `doc` is what `help` and `explain` print.
#[derive(Debug, Clone)]
pub struct Decl {
    pub name: Cow<'static, str>,
    pub convention: Convention,
    pub doc: &'static str,
    /// Special diagnostics for overapplication or literal misuse.
    pub(crate) diagnostic: BuiltinDiagnostic,
    /// Set only by the boundary constructor: a call of the row carries a
    /// [`crate::ty::Site`].
    pub(crate) boundary: bool,
    cached: OnceLock<(Arc<Scheme>, Spine)>,
}

impl Decl {
    pub(crate) const fn new(
        name: Cow<'static, str>,
        convention: Convention,
        doc: &'static str,
        boundary: bool,
    ) -> Self {
        Self {
            name,
            convention,
            doc,
            diagnostic: BuiltinDiagnostic::None,
            boundary,
            cached: OnceLock::new(),
        }
    }

    pub fn is_boundary(&self) -> bool {
        self.boundary
    }

    /// The usage line that heads `doc`.
    pub fn synopsis(&self) -> &'static str {
        split_usage(self.doc).map_or(self.doc, |(usage, _)| usage)
    }

    fn cached(&self) -> &(Arc<Scheme>, Spine) {
        self.cached.get_or_init(|| {
            /// `body` with a `Value` grade past its arrows made a fresh grade
            /// variable.
            fn quantified(body: &CompTy, binders: &mut Binders) -> CompTy {
                match body.node() {
                    CompTyNode::Fun(param, rest) => {
                        CompTy::fun(param.clone(), quantified(rest, binders))
                    }
                    CompTyNode::Return(Grade::Value, ty) => {
                        CompTy::ret(Grade::Var(binders.grade()), ty.clone())
                    }
                    CompTyNode::Return(..) | CompTyNode::Var(_) => body.clone(),
                }
            }
            let mut scheme = Binders::close(|binders| match self.convention {
                Convention::Argv(_) => Ty::thunk(command_handler()),
                Convention::Value(rule) => {
                    let ty = rule(binders);
                    match ty.node() {
                        TyNode::Thunk(body) if !self.is_boundary() => {
                            Ty::thunk(quantified(body, binders))
                        }
                        _ => ty,
                    }
                }
            });
            let spine = Spine::of(&scheme);
            let names = param_names(self.synopsis());
            if names.len() == spine.arity {
                Arc::make_mut(&mut scheme).name_params(names);
            }
            (scheme, spine)
        })
    }

    /// The row's closed type; value rows quantify ordinary result grades.
    pub fn scheme(&self) -> &Arc<Scheme> {
        &self.cached().0
    }

    fn spine(&self) -> Spine {
        self.cached().1
    }

    /// The curry depth of the row's type: the argument count a `$name`
    /// reference saturates at, and what the checker's arity diagnostics at
    /// command position read.
    pub(crate) fn fixed_arity(&self) -> usize {
        self.spine().arity
    }

    /// The declared scheme is the authority on what a row settles to.
    pub(crate) fn settles_at_unit(&self) -> bool {
        self.spine().settles_at_unit
    }
}

/// The checker's Σ: every installed set's declarations, newest set first.
/// Names are disjoint across sets, so lookup order never shadows.
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    sets: imbl::Vector<Arc<[Decl]>>,
}

impl Manifest {
    /// Panics when `set` repeats a name or collides with an installed one.
    pub(crate) fn push(&mut self, set: Arc<[Decl]>) {
        let mut seen = std::collections::HashSet::new();
        for decl in set.iter() {
            let name = decl.name.as_ref();
            assert!(
                seen.insert(name),
                "builtin installation failed: builtin `{name}` is installed twice in one builtin set"
            );
            assert!(
                self.get(name).is_none(),
                "builtin installation failed: builtin `{name}` conflicts with an installed builtin"
            );
        }
        self.sets.push_back(set);
    }

    /// Whether this exact set, or one carrying the same names, is installed.
    pub(crate) fn holds(&self, set: &[Decl]) -> bool {
        self.sets.iter().any(|have| {
            have.len() == set.len() && set.iter().all(|d| have.iter().any(|h| h.name == d.name))
        })
    }

    fn rows(&self) -> impl Iterator<Item = &Decl> {
        self.sets.iter().rev().flat_map(|set| set.iter())
    }

    /// Any row by name, either half: what `help` and `explain` document.
    pub fn get(&self, name: &str) -> Option<&Decl> {
        self.rows().find(|decl| decl.name == name)
    }

    /// The value builtin reached by an application or `$name` reference.
    pub fn value(&self, name: &str) -> Option<&Decl> {
        self.rows()
            .find(|decl| decl.name == name && matches!(decl.convention, Convention::Value(_)))
    }

    /// The argv builtin for `name`, independent of installed handlers.
    pub(crate) fn argv_builtin(&self, name: &str) -> Option<&Decl> {
        self.argv_builtins().find(|decl| decl.name == name)
    }

    pub(crate) fn argv_builtins(&self) -> impl Iterator<Item = &Decl> {
        self.rows()
            .filter(|decl| matches!(decl.convention, Convention::Argv(_)))
    }

    /// Names a `$name` reference reaches: the value rows.
    pub(crate) fn value_names(&self) -> impl Iterator<Item = &str> {
        self.rows()
            .filter(|decl| matches!(decl.convention, Convention::Value(_)))
            .map(|decl| decl.name.as_ref())
    }

    /// Names of installed builtins, newest installed set first.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.rows().map(|decl| decl.name.as_ref())
    }
}

pub fn thunk(cty: CompTy) -> Ty {
    Ty::thunk(cty)
}
pub fn fun(param: Ty, body: CompTy) -> CompTy {
    CompTy::fun(param, body)
}
pub fn pure(ty: Ty) -> CompTy {
    CompTy::pure(ty)
}
pub fn command() -> CompTy {
    CompTy::command()
}

// ── Scheme DSL ──────────────────────────────────────────────────────
//
// `scheme!` writes a builtin's polytype declaratively: `<tv>` draws fresh
// type vars, `[...]` params curry left-to-right, `pure` means a thunked
// constant, and `writes` a command in place of a result.  Each arm is
// labelled with the spelling it accepts.
//
// Expansions resolve against the imports of `mod scheme`.

macro_rules! scheme {
    // scheme!(help: writes);
    ($name:ident: writes) => { scheme!(@ $name: [] => command()); };
    // scheme!(temp_path: pure Ty::string());
    ($name:ident: pure $ret:expr) => { scheme!(@ $name: [] => pure($ret)); };
    // scheme!(to_bytes: [Ty::bytes()] -> writes);
    ($name:ident: [$($p:expr),*] -> writes) => { scheme!(@ $name: [$($p),*] => command()); };
    // scheme!(str_to_str: [Ty::string()] -> Ty::string());
    ($name:ident: [$($p:expr),*] -> $ret:expr) => { scheme!(@ $name: [$($p),*] => pure($ret)); };
    // scheme!(to_line<av: Kind::Data>: [Ty::var(av)] -> writes);
    ($name:ident<$($tv:ident: $kind:path),+>: [$($p:expr),*] -> writes) => {
        scheme!(@ $name<$($tv: $kind),+>: [$($p),*] => command());
    };
    // scheme!(length<av: Kind::Any>: [Ty::list(Ty::var(av))] -> Ty::int());
    // scheme!(has<av: Kind::Any, bv: Kind::Any>: [..] -> ..): any number.
    ($name:ident<$($tv:ident: $kind:path),+>: [$($p:expr),*] -> $ret:expr) => {
        scheme!(@ $name<$($tv: $kind),+>: [$($p),*] => pure($ret));
    };
    // The two expansions: `tail` past the curried parameters, under no type
    // variable, or one of the kind declared.
    (@ $name:ident: [$($p:expr),*] => $tail:expr) => {
        pub fn $name(_: &mut Binders) -> Ty {
            thunk(CompTy::arrows([$($p),*], $tail))
        }
    };
    (@ $name:ident<$($tv:ident: $kind:path),+>: [$($p:expr),*] => $tail:expr) => {
        pub fn $name(binders: &mut Binders) -> Ty {
            $(let $tv = binders.ty($kind);)+
            thunk(CompTy::arrows([$($p),*], $tail))
        }
    };
}

/// The record `audit { … }` produces. Its `` `err `` outcome carries the
/// same error record as a `try` handler receives.
pub(super) fn audit_record(u: &mut Unifier, value_ty: TyId) -> TyId {
    // The declared types around it are closed, so `value` is the only variable.
    let value = TyVar(0);
    let record = closed_record(&[
        ("outcome", outcome_ty(Ty::var(value))),
        ("trail", Vec::<Observation>::ty()),
    ]);
    u.embed_ty_with(&record, &[(value, value_ty)])
}

/// The `` `ok α | `err `` a body's outcome is read as: the failure is the
/// record `try` hands its handler.
pub(crate) fn outcome_ty(value_ty: Ty) -> Ty {
    closed_variant(&[
        (crate::fact::tag::OK, value_ty),
        (crate::fact::tag::ERR, ErrorRecord::ty()),
    ])
}

/// How an evaluation ended, as `poll` and a `guard`'s release read it: the
/// failure is the record `try` hands its handler.
pub(crate) fn exit_case_ty(value_ty: Ty) -> Ty {
    closed_variant(&[
        (crate::fact::tag::OK, value_ty),
        (crate::fact::tag::ERR, ErrorRecord::ty()),
        (crate::fact::tag::EXITED, Ty::int()),
        (crate::fact::tag::STOPPED, CancelCause::ty()),
    ])
}

/// The `{stdout, stderr, elapsed, outcome}` record `poll` carries in its
/// `` `ready `` arm.
fn settle_record(value_ty: Ty) -> Ty {
    Io::ty()
        .extend("elapsed", Ty::float())
        .extend("outcome", exit_case_ty(value_ty))
}

/// The variant `poll` returns: [`settle_record`] in `` `ready `` once the block
/// has finished with an unclaimed result, what it has written so far while it
/// runs in `` `running `` (a cumulative, non-destructive snapshot), and
/// `[elapsed: Float]` in `` `stopping `` or `` `consumed `` once its result has
/// been claimed.
pub(crate) fn poll_variant(value_ty: Ty) -> Ty {
    closed_variant(&[
        ("running", Io::ty().extend("elapsed", Ty::float())),
        ("stopping", closed_record(&[("elapsed", Ty::float())])),
        ("ready", settle_record(value_ty)),
        ("consumed", closed_record(&[("elapsed", Ty::float())])),
    ])
}

/// Scheme factories for builtin entries.
pub mod scheme {
    use super::{
        Binders, CompTy, DirEntry, ErrorRecord, FileInfo, Grade, Kind, Receipt, Row, StatedFailure,
        Ty, WorkerRow, closed_record, command, fun, poll_variant, pure, thunk,
    };
    use crate::ty::TyNode;
    use crate::ty::Typed as _;

    // ── List operations ──────────────────────────────────────────────────

    scheme!(length<av: Kind::Any>: [Ty::list(Ty::var(av))] -> Ty::int());
    scheme!(nth<av: Kind::Any>: [Ty::int(), Ty::list(Ty::var(av))] -> Ty::var(av));

    /// `surface :: ∀ρ. Variant ρ → F ()` — forward a tagged event to the host's
    /// event sink.  The row stays open: the host decides which tags it knows.
    ///
    /// `pub`: a host declares its own [`BuiltinEntry`](crate::builtin::BuiltinEntry)
    /// over this scheme under its own name; see
    /// [`crate::shell::builtins::SURFACE_BUILTIN`].
    pub fn surface_op(binders: &mut Binders) -> Ty {
        let row = binders.row(false);
        thunk(fun(Ty::variant(Row::var(row)), pure(Ty::unit())))
    }

    // keys :: ∀α. Map<α> → F [Str]
    scheme!(keys<av: Kind::Any>: [Ty::map(Ty::var(av))] -> Ty::list(Ty::string()));

    // has :: ∀α. Map<α> → Str → F Bool
    scheme!(has<av: Kind::Any>: [Ty::map(Ty::var(av)), Ty::string()] -> Ty::bool());

    scheme!(elem<av: Kind::Data>: [Ty::var(av), Ty::list(Ty::var(av))] -> Ty::bool());

    scheme!(sort_indices<kv: Kind::Number>: [Ty::list(Ty::var(kv))] -> Ty::list(Ty::int()));

    // ── Strings & paths ──────────────────────────────────────────────────

    scheme!(str_to_str: [Ty::string()] -> Ty::string());

    scheme!(str_to_strs: [Ty::string()] -> Ty::list(Ty::string()));

    scheme!(re_match: [Ty::string(), Ty::string()] -> Ty::bool());

    scheme!(re_find_match: [Ty::string(), Ty::string()] -> Ty::string());

    scheme!(re_split: [Ty::string(), Ty::string()] -> Ty::list(Ty::string()));

    scheme!(replace_3: [Ty::string(), Ty::string(), Ty::string()] -> Ty::string());

    scheme!(slice: [Ty::string(), Ty::int(), Ty::int()] -> Ty::string());

    // intercalate :: ∀α. Str → [α] → F Str
    scheme!(intercalate<av: Kind::Any>: [Ty::string(), Ty::list(Ty::var(av))] -> Ty::string());

    // ── File system & paths ──────────────────────────────────────────────

    // list-dir :: Str → F [{name, type, size, mtime}]
    scheme!(list_dir: [Ty::string()] -> Ty::list(DirEntry::ty()));

    // file-info :: Str → F {…full stat…}
    scheme!(file_info: [Ty::string()] -> FileInfo::ty());

    scheme!(temp_path: pure Ty::string());

    scheme!(glob: [Ty::string()] -> Ty::list(Ty::string()));

    // ── Streaming reducers ───────────────────────────────────────────────

    scheme!(fold_lines<av: Kind::Any>: [
        thunk(fun(Ty::var(av), fun(Ty::string(), pure(Ty::var(av))))),
        Ty::var(av)
    ] -> Ty::var(av));

    // ── Concurrency ──────────────────────────────────────────────────────

    /// `∀ε α. body(Handle^ε α, F^ε α, α)`: a scheme over one handle, its
    /// grade and value quantified.
    fn on_handle(binders: &mut Binders, body: impl FnOnce(Ty, CompTy, Ty) -> CompTy) -> Ty {
        let (a, e) = (Ty::var(binders.ty(Kind::Any)), Grade::Var(binders.grade()));
        let handle = Ty::handle(e, a.clone());
        let produce = CompTy::ret(e, a.clone());
        thunk(body(handle, produce, a))
    }

    /// `watch :: ∀ε α. String → U(F^ε α) → F (Handle^p α)`: the block runs
    /// in a worker, its lines streamed as written, so the handle holds its
    /// value only.
    pub(crate) fn watch(binders: &mut Binders) -> Ty {
        on_handle(binders, |_, body, a| {
            let handle = Ty::handle(Grade::Value, a);
            fun(Ty::string(), fun(thunk(body), pure(handle)))
        })
    }

    /// `is-done :: ∀ε α. Handle^ε α → F Bool`: whether execution has ended.
    pub(crate) fn is_done(binders: &mut Binders) -> Ty {
        on_handle(binders, |handle, _, _| fun(handle, pure(Ty::bool())))
    }

    /// `await :: ∀ε α. Handle^ε α → F^ε α`: the block, run here.
    pub(crate) fn await_op(binders: &mut Binders) -> Ty {
        on_handle(binders, |handle, body, _| fun(handle, body))
    }

    /// `poll :: ∀ε α. Handle^ε α → F <running: {stdout, stderr, elapsed} | stopping: {elapsed} | ready: {stdout, stderr, elapsed, outcome: <ok: α | err: ErrRecord | exited: Int | stopped: Cause>} | consumed: {elapsed}>`
    pub(crate) fn poll(binders: &mut Binders) -> Ty {
        on_handle(binders, |handle, _, a| fun(handle, pure(poll_variant(a))))
    }

    /// `race :: ∀ε α. [Handle^ε α] → F^ε α`: the winner, run here.
    pub(crate) fn race(binders: &mut Binders) -> Ty {
        on_handle(binders, |handle, body, _| fun(Ty::list(handle), body))
    }

    /// `first-settled :: ∀ε α. [Handle^ε α] → F Int`: which settled first.
    pub(crate) fn first_settled(binders: &mut Binders) -> Ty {
        on_handle(binders, |handle, _, _| {
            fun(Ty::list(handle), pure(Ty::int()))
        })
    }

    /// `cancel :: ∀ε α. Handle^ε α → F Unit`
    pub(crate) fn cancel_op(binders: &mut Binders) -> Ty {
        on_handle(binders, |handle, _, _| fun(handle, pure(Ty::unit())))
    }

    // workers :: F [WorkerRow]
    scheme!(workers_op: pure Ty::list(WorkerRow::ral_ty()));

    scheme!(detach: [Ty::string(), Ty::string(), Ty::argv()] -> Receipt::ty());

    // ── First-class constants / queries ──────────────────────────────────

    scheme!(pure_string: pure Ty::string());

    scheme!(pure_int: pure Ty::int());

    scheme!(pure_strs: pure Ty::list(Ty::string()));

    scheme!(pure_bool: pure Ty::bool());

    // ── Host-backed queries ───────────────────────────────────────────────

    scheme!(ask: [Ty::string()] -> Ty::string());

    // ── Terminal, help & encoders ────────────────────────────────────────
    //
    // Each is a command: its value is what it writes.

    scheme!(terminal_control: writes);
    scheme!(help: writes);
    scheme!(explain: [Ty::string()] -> writes);
    scheme!(to_bytes: [Ty::bytes()] -> writes);
    scheme!(ints_to_bytes: [Ty::list(Ty::int())] -> writes);
    scheme!(to_any_bytes<av: Kind::Data>: [Ty::var(av)] -> writes);
    scheme!(to_line<av: Kind::Data>: [Ty::var(av)] -> writes);
    scheme!(to_lines<av: Kind::Data>: [Ty::list(Ty::var(av))] -> writes);
    scheme!(to_csv<av: Kind::Data>: [Ty::list(Ty::string()), Ty::list(Ty::var(av))] -> writes);

    // ── Decoders ─────────────────────────────────────────────────────────
    //
    // Nullary: the bytes come from the channel, not an argument.

    scheme!(from_bytes: pure Ty::bytes());
    scheme!(from_string: pure Ty::string());
    scheme!(from_lines: pure Ty::list(Ty::string()));
    /// `from-json`, `env` :: ∀α:nonunit. F α.
    pub fn from_json(binders: &mut Binders) -> Ty {
        thunk(pure(Ty::var(binders.ty(Kind::Nonunit))))
    }

    /// `from-json-at` :: ∀α:nonunit. [String] → F α.
    pub fn from_json_at(binders: &mut Binders) -> Ty {
        let tokens = Ty::list(Ty::string());
        thunk(fun(tokens, pure(Ty::var(binders.ty(Kind::Nonunit)))))
    }

    /// `from-jsonl` :: ∀α:nonunit. F \[α\].
    pub fn from_jsonl(binders: &mut Binders) -> Ty {
        thunk(pure(Ty::list(Ty::var(binders.ty(Kind::Nonunit)))))
    }

    /// `from-csv` :: ∀α:nonunit. F \[columns: \[String\], rows: \[α\]\].
    pub fn from_csv(binders: &mut Binders) -> Ty {
        let columns = Ty::list(Ty::string());
        let rows = Ty::list(Ty::var(binders.ty(Kind::Nonunit)));
        thunk(pure(closed_record(&[("columns", columns), ("rows", rows)])))
    }

    scheme!(bytes_to_string: [Ty::bytes()] -> Ty::string());

    // ── Range, paths, parsing ────────────────────────────────────────────

    scheme!(range: [Ty::int(), Ty::int()] -> Ty::list(Ty::int()));
    scheme!(chdir: [Ty::string()] -> Ty::unit());
    scheme!(path_bool: [Ty::string()] -> Ty::bool());
    scheme!(int_parse<av: Kind::Numeric>: [Ty::var(av)] -> Ty::int());
    scheme!(float_parse<av: Kind::Numeric>: [Ty::var(av)] -> Ty::float());
    scheme!(str_parse<av: Kind::Data>: [Ty::var(av)] -> Ty::string());
    scheme!(round: [Ty::float(), Ty::int()] -> Ty::float());
    scheme!(float_to_int: [Ty::float()] -> Ty::int());

    scheme!(string_to_unit: [Ty::string()] -> Ty::unit());

    // ── Divergence ───────────────────────────────────────────────────────

    /// `∀ε α. F^ε α`: a divergent computation inhabits every producer type,
    /// so it joins whatever the other arm of an `if` is, a command included.
    fn divergent(binders: &mut Binders) -> CompTy {
        let a = Ty::var(binders.ty(Kind::Any));
        CompTy::ret(Grade::Var(binders.grade()), a)
    }

    /// A failure as a script writes it: `record`, its status a number or text
    /// that spells one.
    fn written(record: &Ty, binders: &mut Binders) -> Ty {
        let status = Ty::var(binders.ty(Kind::Numeric));
        let TyNode::Record(row) = record.node() else {
            unreachable!("a failure is a record")
        };
        let fields: Vec<_> = (row.fields())
            .map(|(label, ty)| match label.name() {
                "status" => ("status", status.clone()),
                name => (name, ty.clone()),
            })
            .collect();
        closed_record(&fields)
    }

    pub(crate) fn fail(binders: &mut Binders) -> Ty {
        thunk(fun(
            written(&StatedFailure::ty(), binders),
            divergent(binders),
        ))
    }

    pub(crate) fn raise(binders: &mut Binders) -> Ty {
        thunk(fun(
            written(&ErrorRecord::ty(), binders),
            divergent(binders),
        ))
    }

    /// `exit`/`quit` :: ∀α:numeric. ∀ε β. α → F^ε β — a status, and no return.
    /// The elaborator sugars bare `exit` to `exit $[0]`.
    pub(crate) fn exit(binders: &mut Binders) -> Ty {
        let status = Ty::var(binders.ty(Kind::Numeric));
        thunk(fun(status, divergent(binders)))
    }

    /// `∀ε α. F^ε α` — nullary; for a host builtin that never returns (a
    /// test-only Rust panic trigger, say).
    pub fn diverges(binders: &mut Binders) -> Ty {
        thunk(divergent(binders))
    }
}

/// The formatted type of any manifest row, either half.
///
/// `help` and `explain` include argv builtins, although `$name` cannot
/// reference them. An unknown name returns `None`.
pub fn builtin_type_hint(manifest: &Manifest, name: &str) -> Option<String> {
    Some(manifest.get(name)?.scheme().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argv_row_has_a_fixed_command_scheme() {
        let decl = Decl::new(
            Cow::Borrowed("host"),
            Convention::Argv(ArgvAdmits::Printable),
            "",
            false,
        );
        let expected = Ty::thunk(CompTy::arrows([Ty::argv()], CompTy::command()));
        assert_eq!(*decl.scheme(), Binders::close(|_| expected.clone()));
        assert_eq!(handlers_ty(), Ty::map(expected));
    }

    #[test]
    fn value_unit_results_instantiate_at_independent_grades() {
        let decl = Decl::new(
            Cow::Borrowed("host"),
            Convention::Value(scheme::string_to_unit),
            "",
            false,
        );
        let mut unifier = super::super::Unifier::new();
        let imported = unifier.import_scheme(decl.scheme());
        for grade in [Grade::Value, Grade::Output] {
            let instance = unifier.instantiate(imported);
            let wanted = unifier.embed_ty(&thunk(CompTy::arrows(
                [Ty::string()],
                CompTy::ret(grade, Ty::unit()),
            )));
            unifier
                .unify_ty(instance, wanted)
                .expect("independent result grade");
        }
    }

    fn set(names: &[&'static str]) -> Arc<[Decl]> {
        names
            .iter()
            .map(|name| {
                Decl::new(
                    Cow::Borrowed(*name),
                    Convention::Value(scheme::str_to_str),
                    "",
                    false,
                )
            })
            .collect()
    }

    #[test]
    #[should_panic(expected = "installed twice")]
    fn a_set_repeating_a_name_is_refused() {
        Manifest::default().push(set(&["a", "a"]));
    }

    #[test]
    #[should_panic(expected = "conflicts with an installed builtin")]
    fn a_set_colliding_with_an_installed_name_is_refused() {
        let mut manifest = Manifest::default();
        manifest.push(set(&["a"]));
        manifest.push(set(&["b", "a"]));
    }

    #[test]
    fn a_manifest_handle_shares_its_rows_and_their_cached_schemes() {
        let mut manifest = Manifest::default();
        manifest.push(set(&["a"]));
        assert!(manifest.value("a").expect("row").cached.get().is_none());
        let handle = manifest.clone();
        let warmed = handle.value("a").expect("row").scheme();
        let cached = manifest.value("a").expect("row").cached.get();
        assert!(cached.is_some_and(|(cached, _)| Arc::ptr_eq(cached, warmed)));
    }

    /// Every doc is headed by a usage line.  A `[arg]` in it reads as optional,
    /// and no argument is: every template is one the caller must write.  A bracket
    /// spelling a record type — `[status: Int, ...]`, one required argument —
    /// is not that: only a field-free bracket reads as an optional argument.
    /// `exit`/`quit` are exempt: `[status]` is elaborator sugar over a fixed-1
    /// form.
    #[test]
    fn no_builtin_doc_reads_as_optional() {
        let manifest = crate::Builtins::default().manifest();
        for name in manifest.names() {
            let entry = manifest.get(name).unwrap();
            let synopsis = entry.synopsis();
            assert_ne!(synopsis, entry.doc, "builtin '{name}': doc gives no usage");
            if name == "exit" || name == "quit" {
                continue;
            }
            let optional_looking = synopsis.split('[').skip(1).any(|rest| {
                let bracketed = rest.split(']').next().unwrap_or(rest);
                !bracketed.contains(':')
            });
            assert!(
                !optional_looking,
                "builtin '{name}': doc reads as optional, but every template is required"
            );
        }
    }
}
