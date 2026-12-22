//! Editor builtins — line editor interface exposed to plugin handlers.
//!
//! Each op (`_ed-get`, `_ed-set`, `_ed-push`, …) is its own builtin so the
//! type checker sees the actual return type, arity is fixed per op, and the
//! `_` prefix hides them from `help`.  Each is a thin engine-side wrapper: it
//! keeps its capability and argument checks, and puts the rest to the host
//! as a `` `repl-editor `` enquiry, which the host answers only while an
//! editor context is installed for the dispatch — inside a plugin handler.

use ral_core::authority::policy::{EditorVerb, Flag};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::fact::{
    DecodeCause, Expected, FailureCode as _, InvalidCause, Projection, ProtocolData,
    ProtocolFailure, Reason, ValueShape,
};
use ral_core::shell::runtime::{Break, CommandAt, Mooring, Settled};
use ral_core::ty::Site;
use ral_core::ty::{
    Binders, CompTy, Grade, Kind, Ty, Typed, closed_record, closed_variant, open_record,
};
use ral_core::typecheck::builtins::{fun, pure, thunk};
use ral_core::{Shell, Value, View};
use std::borrow::Cow;
use std::sync::Arc;

use crate::protocol::enquiry::{ClipboardReq, EditorOp, EditorSnapshot, Gated, HighlightReq};

/// Put `op` to the host, which `name` may do under `op`'s grant only.
fn ask(shell: &Shell, mooring: &Mooring, name: &str, op: impl Gated) -> Settled<Value> {
    answer::<FOValue>(shell, mooring, name, op).map(Value::from)
}

/// `op`'s answer, decoded as a `T`.
fn answer<T: Datum>(shell: &Shell, mooring: &Mooring, name: &str, op: impl Gated) -> Settled<T> {
    shell.check(op.flag(), name)?;
    Ok(
        T::decode(&shell.enquire(mooring, op.into().encode())?).map_err(|cause| {
            Error::new(Reason::Protocol(Box::new(ProtocolFailure::Decode {
                kind: ProtocolData::Answer,
                operation: name.into(),
                cause,
            })))
        })?,
    )
}

/// A non-negative offset, flooring a negative one at zero.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "floored to 0; char offsets far below usize::MAX"
)]
fn offset(n: i64) -> usize {
    n.max(0) as usize
}

// ─── State read ──────────────────────────────────────────────────────────────

/// `_ed-get` → `[text: Str, cursor: Int, keymap: Str]`
pub fn builtin_ed_get(_args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    ask(shell, mooring, "_ed-get", EditorOp::Get)
}

// ─── State write ─────────────────────────────────────────────────────────────

/// `_ed-set`'s request: each field is `` `keep `` or `` `set v ``.
fn set_op(arg: &Value) -> Settled<EditorOp> {
    const OP: &str = "_ed-set";
    let map = arg.as_map(OP)?;
    let choice = |key: &str| {
        let value = map
            .get(key)
            .ok_or_else(|| Error::invalid(OP, DecodeCause::MissingField(key.into())))?;
        let offered = || vec!["keep".into(), "set".into()];
        match value.view() {
            View::Variant { label, payload } => match (&**label, payload.view()) {
                ("keep", View::Unit) => Ok(None),
                ("keep", _) => Err(Error::invalid(
                    OP,
                    DecodeCause::UnexpectedPayload {
                        tag: label.to_string(),
                        found: payload.found(),
                    },
                )),
                ("set", View::Unit) => Err(Error::invalid(
                    OP,
                    DecodeCause::MissingPayload(label.to_string()),
                )),
                ("set", _) => Ok(Some(payload)),
                _ => Err(Error::invalid(
                    OP,
                    DecodeCause::UnknownTag {
                        tag: label.to_string(),
                        offered: offered(),
                    },
                )),
            },
            _ => Err(value.expected(OP, Expected::Tags(offered()))),
        }
        .map_err(|error| error.at(Projection::Field(key.into())))
    };
    let text = choice("text")?
        .map(|v| v.as_str(OP).map(str::to_owned))
        .transpose()
        .map_err(|error| {
            error
                .at(Projection::Payload("set".into()))
                .at(Projection::Field("text".into()))
        })?;
    let cursor = choice("cursor")?
        .map(|v| match v.view() {
            View::Int(n) => Ok(offset(n)),
            _ => Err(v
                .expected(OP, Expected::Shape(ValueShape::Int))
                .at(Projection::Payload("set".into()))
                .at(Projection::Field("cursor".into()))),
        })
        .transpose()?;
    Ok(EditorOp::Set { text, cursor })
}

/// `_ed-set [text: `keep|`set Str, cursor: `keep|`set Int]` — partial write.
pub fn builtin_ed_set(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    ask(shell, mooring, "_ed-set", set_op(&args[0])?)
}

/// `_ed-set-lbuffer <l>` — replace text left of cursor; right side preserved.
pub fn builtin_ed_set_lbuffer(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    ask(
        shell,
        mooring,
        "_ed-set-lbuffer",
        EditorOp::SetLbuffer(args[0].as_str("_ed-set-lbuffer")?.to_owned()),
    )
}

/// `_ed-insert <str>` — insert at cursor; cursor advances to end of insertion.
pub fn builtin_ed_insert(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    ask(
        shell,
        mooring,
        "_ed-insert",
        EditorOp::Insert(args[0].as_str("_ed-insert")?.to_owned()),
    )
}

/// `_ed-push` — save buffer to stack, clear.
pub fn builtin_ed_push(_args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    ask(shell, mooring, "_ed-push", EditorOp::Push)
}

/// `_ed-accept` — mark buffer for immediate execution.
pub fn builtin_ed_accept(_args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    ask(shell, mooring, "_ed-accept", EditorOp::Accept)
}

// ─── TUI ─────────────────────────────────────────────────────────────────────

/// Captured stdout as one line of terminal text: one trailing LF or CRLF
/// removed, the rest decoded lossily.
fn captured_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(ral_core::io::without_terminator(bytes)).into_owned()
}

/// Build the `[output: .., status: Int]` record returned by `_ed-tui`.
fn tui_result(output: Value, status: i64) -> Value {
    Value::map(vec![
        ("output".into(), output),
        ("status".into(), Value::int(status)),
    ])
}

/// `_ed-tui {body}` — suspend editor, run body, return `[output: Str, status: Int]`.
///
/// On success: `status: 0`, `output: <the body's captured stdout>`.
/// On error  : `status: <error exit code>`, `output: <error message>`.
///
/// The body's stdout is captured so that a TUI command (e.g. `fzf`) which
/// prints its selection on stdout can have that selection delivered back to
/// the plugin as a String.  The TUI itself draws on /dev/tty via stderr, so
/// capturing stdout does not disrupt the interface.  The body is a command, and
/// the captured bytes are decoded, lossily,
/// one trailing LF or CRLF stripped — the call displays a terminal selection rather
/// than computing with it.
///
/// The pipeline foreground signal is a derived [`Mooring`]:
/// [`Mooring::lend_terminal`] raises `terminal_access` to `ExplicitLoan`,
/// which the pipeline foreground rule honors, keeping `_ed-tui`'s body in
/// the foreground process group despite the captured stdout pipe.  The
/// loaned mooring dies with the call — nothing to restore.  The loan exists
/// only in a run holding the terminal, once, so `_ed-tui` reports status 1
/// anywhere else or nested.
pub fn builtin_ed_tui(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    shell.check(Flag::Editor(EditorVerb::Tui), "_ed-tui")?;
    let Some(loaned) = mooring.lend_terminal() else {
        return Ok(tui_result(
            Value::string(
                "_ed-tui: this run holds no terminal to lend (a TUI opens from a keybinding handler, and not inside another)",
            ),
            1,
        ));
    };
    // A TUI plugin's own screen output, not a value the program binds: the
    // kept prefix is the whole report a 16 MiB draw deserves.
    let (result, retained) = ral_core::shell::evaluator::with_capture(shell, |shell| {
        ral_core::shell::evaluator::apply(&args[0], Vec::new(), &loaned, shell)
    });
    match result {
        Ok(_) => Ok(tui_result(Value::string(captured_line(&retained.bytes)), 0)),
        Err(Break::Error(e)) => Ok(tui_result(
            Value::string(e.describe().into_owned()),
            i64::from(e.failure_code().get()),
        )),
        Err(other) => Err(other),
    }
}

// ─── Queries ─────────────────────────────────────────────────────────────────

/// `_ed-history <prefix> <limit>` — prefix search over history; `limit=0` for unbounded.
pub fn builtin_ed_history(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let prefix = args[0].as_str("_ed-history")?;
    let limit = match args[1].view() {
        View::Int(n) => offset(n),
        _ => {
            return Err(args[1]
                .expected("_ed-history", Expected::Shape(ValueShape::Int))
                .at(Projection::Index(1_usize.into()))
                .into());
        }
    };
    let history: Vec<String> = answer(shell, mooring, "_ed-history", EditorOp::History)?;
    let mut results: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in history {
        if !entry.starts_with(prefix) || !seen.insert(entry.clone()) {
            continue;
        }
        results.push(Value::string(entry));
        if limit > 0 && results.len() >= limit {
            break;
        }
    }
    Ok(Value::list(results))
}

/// `_ed-parse` → `[words: [Str], current: Int, offset: Int, prefix: Str, end: Int]`
/// — the simple command at the cursor. `words` is empty when the buffer does not lex.
pub fn builtin_ed_parse(_args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    answer::<CommandAt>(shell, mooring, "_ed-parse", EditorOp::Parse).map(|at| at.encode().into())
}

// ─── Output channels ─────────────────────────────────────────────────────────

/// `_ed-ghost <text>` — set ghost text (empty string clears).
pub fn builtin_ed_ghost(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    ask(
        shell,
        mooring,
        "_ed-ghost",
        EditorOp::Ghost(args[0].as_str("_ed-ghost")?.to_owned()),
    )
}

/// `_ed-hyperlink <uri> <text>` — wrap `text` in an OSC 8 hyperlink to
/// `uri` when the host terminal recognises them; otherwise return `text`
/// unchanged.
///
/// Pure formatter — emits nothing.  Plugins decide where the result goes
/// (ghost text, an echo, a highlight message body).  The fallback to
/// plain `text` means the return value is always safe to display: the
/// worst case in a hyperlink-free terminal is an unformatted label.
///
/// No `editor.write` check: this is a string-shaping operation, not a
/// side effect on editor or system state.
pub fn builtin_ed_hyperlink(
    args: &[Value],
    _mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let uri = args[0].as_str("_ed-hyperlink")?;
    let text = args[1].as_str("_ed-hyperlink")?;
    let rendered = if shell.terminal().ui_hyperlinks_ok() {
        ral_core::io::ansi::osc8_link(uri, text)
    } else {
        text.to_owned()
    };
    Ok(Value::string(rendered))
}

/// `_ed-clipboard <text>` — copy `text` to the system clipboard.
///
/// Returns `Bool`: whether the whole text reached the clipboard, natively when
/// ral runs on this machine and else by OSC 52 (which also needs the
/// `ui_clipboard_write_ok` capability surfaced by `$TERMINAL`).  Gated on
/// `editor.write`.
pub fn builtin_ed_clipboard(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let req = ClipboardReq {
        text: args[0].as_str("_ed-clipboard")?.to_owned(),
        osc52: shell.terminal().ui_clipboard_write_ok(),
    };
    answer(shell, mooring, "_ed-clipboard", req).map(Value::bool)
}

/// `_ed-highlight <spans>` — set highlight spans (empty list clears).
pub fn builtin_ed_highlight(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let spans = args[0]
        .as_list("_ed-highlight")?
        .iter()
        .enumerate()
        .map(|(index, v)| highlight_req(index, v))
        .collect::<Settled<_>>()?;
    ask(shell, mooring, "_ed-highlight", EditorOp::Highlight(spans))
}

/// One `_ed-highlight` span: row-polymorphic; the host checks its style.
fn highlight_req(index: usize, v: &Value) -> Settled<HighlightReq> {
    const OP: &str = "_ed-highlight";
    let at_span = |error: Error| error.at(Projection::Index(index.into()));
    let int_field = |v: &Value, field: &str| match v.view() {
        View::Int(n) => Ok(offset(n)),
        _ => Err(at_span(
            v.expected(OP, Expected::Shape(ValueShape::Int))
                .at(Projection::Field(field.into())),
        )),
    };
    let m = v.as_map(OP).map_err(at_span)?;
    let mut span = HighlightReq {
        start: 0,
        end: 0,
        style: String::new(),
    };
    for (k, v) in m.iter() {
        match k {
            "start" => span.start = int_field(v, "start")?,
            "end" => span.end = int_field(v, "end")?,
            "style" => span.style = v.to_string(),
            _ => {}
        }
    }
    Ok(span)
}

// ─── Plugin-local state ──────────────────────────────────────────────────────

/// `_ed-state <default> <updater>` — read-modify-write on the plugin's
/// persistent cell.  `default` is used on first call; `updater` is invoked
/// with the current value and its return becomes the new value, which the
/// host keeps, so it must be data.
///
/// A boundary: the cell lives for the session, so the value the host hands
/// back was decided by whichever run last wrote it, and is admitted against
/// this call's type before the updater runs.  The updater's own result was
/// produced by typed code and is stored as it is.
pub fn builtin_ed_state(
    args: &[Value],
    site: &Arc<Site>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    // Write is checked before the updater runs, not after it.
    shell.check(Flag::Editor(EditorVerb::Write), "_ed-state")?;
    let current = match answer::<Option<FOValue>>(shell, mooring, "_ed-state", EditorOp::StateGet)?
    {
        Some(stored) => {
            let stored = Value::from(stored);
            // The cell outlives each run, so what it holds was decided by
            // whichever run last wrote it.
            site.admit(&stored, shell.fixings())
                .map_err(|mismatch| mismatch.refusal("_ed-state"))?;
            stored
        }
        None => args[0].clone(),
    };
    let new_val = ral_core::shell::evaluator::apply(&args[1], vec![current], mooring, shell)?;
    let data = FOValue::try_from(&new_val).map_err(|e| {
        Error::invalid("_ed-state", InvalidCause::NonData(e))
            .with_hint("the plugin's persistent state cell holds only data")
    })?;
    ask(shell, mooring, "_ed-state", EditorOp::StateSet(data))?;
    Ok(new_val)
}

// ─── Host registration ───────────────────────────────────────────────────────
//
// Every facet that `ral_core::shell::builtins` exposes is carried by the entry
// that owns the call function.  This is a static host extension: plugins
// remain host source/handler/hook loaders above this surface.

fn scheme_ed_get(_: &mut Binders) -> Ty {
    thunk(pure(EditorSnapshot::ty()))
}

fn scheme_unit_thunk(_: &mut Binders) -> Ty {
    thunk(pure(Ty::unit()))
}

fn scheme_ed_set(_: &mut Binders) -> Ty {
    let field = |ty| closed_variant(&[("keep", Ty::unit()), ("set", ty)]);
    let record = closed_record(&[("text", field(Ty::string())), ("cursor", field(Ty::int()))]);
    thunk(fun(record, pure(Ty::unit())))
}

fn scheme_string_to_bool(_: &mut Binders) -> Ty {
    thunk(fun(Ty::string(), pure(Ty::bool())))
}

fn scheme_string_string_to_string(_: &mut Binders) -> Ty {
    thunk(fun(Ty::string(), fun(Ty::string(), pure(Ty::string()))))
}

fn scheme_highlight(binders: &mut Binders) -> Ty {
    let span = open_record(
        &[
            ("start", Ty::int()),
            ("end", Ty::int()),
            ("style", Ty::string()),
        ],
        binders.row(false),
    );
    thunk(fun(Ty::list(span), pure(Ty::unit())))
}

fn scheme_history(_: &mut Binders) -> Ty {
    thunk(fun(
        Ty::string(),
        fun(Ty::int(), pure(Ty::list(Ty::string()))),
    ))
}

fn scheme_parse(_: &mut Binders) -> Ty {
    thunk(pure(CommandAt::ty()))
}

/// `_ed-tui :: ∀ε α. U(F^ε α) → F [output: Str, status: Int]` — absorbs its
/// body, whatever it produces; the output is the record's.
fn scheme_tui(binders: &mut Binders) -> Ty {
    let a = Ty::var(binders.ty(Kind::Any));
    let body = CompTy::ret(Grade::Var(binders.grade()), a);
    thunk(fun(
        thunk(body),
        pure(closed_record(&[
            ("output", Ty::string()),
            ("status", Ty::int()),
        ])),
    ))
}

fn scheme_state(binders: &mut Binders) -> Ty {
    let a = Ty::var(binders.ty(Kind::Data));
    thunk(fun(
        a.clone(),
        fun(thunk(fun(a.clone(), pure(a.clone()))), pure(a)),
    ))
}

// A named array, not a promoted temporary: rustc refuses promotion once an
// entry carries `BuiltinEntry`'s interior-mutable arity cache.
static ED_BUILTINS_ARR: [BuiltinEntry; 14] = [
    BuiltinEntry::new(
        Cow::Borrowed("_ed-get"),
        scheme_ed_get,
        "_ed-get  — return editor state record [text, cursor, keymap].",
        BuiltinBody::Static(builtin_ed_get),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-set"),
        scheme_ed_set,
        "_ed-set [text: `keep|`set <Str>, cursor: `keep|`set <Int>]  — partial write of editor state; `keep leaves a field as it is.",
        BuiltinBody::Static(builtin_ed_set),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-set-lbuffer"),
        ral_core::typecheck::builtins::scheme::string_to_unit,
        "_ed-set-lbuffer <text>  — replace text left of cursor; right side preserved.",
        BuiltinBody::Static(builtin_ed_set_lbuffer),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-insert"),
        ral_core::typecheck::builtins::scheme::string_to_unit,
        "_ed-insert <text>  — insert text at cursor; cursor advances past insertion.",
        BuiltinBody::Static(builtin_ed_insert),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-push"),
        scheme_unit_thunk,
        "_ed-push  — save buffer to stack, clear.",
        BuiltinBody::Static(builtin_ed_push),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-accept"),
        scheme_unit_thunk,
        "_ed-accept  — mark buffer for immediate execution.",
        BuiltinBody::Static(builtin_ed_accept),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-tui"),
        scheme_tui,
        "_ed-tui <thunk>  — suspend editor, run thunk, return [output: Str, status: Int]; never raises on body status.",
        BuiltinBody::Static(builtin_ed_tui),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-history"),
        scheme_history,
        "_ed-history <prefix> <limit>  — prefix search over history; limit=0 for unbounded.",
        BuiltinBody::Static(builtin_ed_history),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-parse"),
        scheme_parse,
        "_ed-parse  — the simple command at the cursor as [words, current, offset, prefix, end]: words[current] spans characters offset..end, and prefix is its lexer-derived text up to the cursor.",
        BuiltinBody::Static(builtin_ed_parse),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-ghost"),
        ral_core::typecheck::builtins::scheme::string_to_unit,
        "_ed-ghost <text>  — set ghost text (empty string clears).",
        BuiltinBody::Static(builtin_ed_ghost),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-highlight"),
        scheme_highlight,
        "_ed-highlight <spans>  — set highlight spans (empty list clears).",
        BuiltinBody::Static(builtin_ed_highlight),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-clipboard"),
        scheme_string_to_bool,
        "_ed-clipboard <text>  — copy to the system clipboard, natively when local, else by OSC 52; returns Bool (true when all of it landed).",
        BuiltinBody::Static(builtin_ed_clipboard),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("_ed-hyperlink"),
        scheme_string_string_to_string,
        "_ed-hyperlink <uri> <text>  — wrap text in OSC 8 hyperlink; returns plain text when terminal can't render hyperlinks.",
        BuiltinBody::Static(builtin_ed_hyperlink),
    ),
    BuiltinEntry::boundary(
        Cow::Borrowed("_ed-state"),
        scheme_state,
        "_ed-state <default> <updater>  — read-modify-write the plugin's persistent cell.",
        builtin_ed_state,
    ),
];

/// Builtins installed into the REPL's own shell at startup
/// (see [`super::repl_surface`]).
pub static ED_BUILTINS: &[BuiltinEntry] = &ED_BUILTINS_ARR;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::enquiry::Enquiry;
    use crate::repl::line_run;
    use crate::testkit::eval;
    use ral_core::fact::{AdmissionCause, AdmissionFailure, Found, StateFailure};
    use ral_core::process::Scope;
    use ral_core::shell::run::RunRequest;
    use ral_core::shell::runtime::EnquiryHandler;
    use ral_core::{RequestedTerminalAccess, protocol::Run};
    use std::cell::Cell;

    /// The perimeter test's plugin half: a row whose result only its own call
    /// determines is a boundary, and `_ed-state` is the editor surface's one.
    #[test]
    fn a_result_only_variable_in_the_editor_surface_is_a_boundary() {
        for entry in ED_BUILTINS {
            let scheme = ral_core::test_access::builtin_scheme(entry);
            assert!(
                !ral_core::test_access::has_result_only_var(scheme) || entry.decl.is_boundary(),
                "{}: a result only its own call determines, and it is no boundary",
                entry.decl.name
            );
        }
        let boundaries: Vec<&str> = ED_BUILTINS
            .iter()
            .filter(|entry| entry.decl.is_boundary())
            .map(|entry| entry.decl.name.as_ref())
            .collect();
        assert_eq!(boundaries, ["_ed-state"]);
    }

    /// A host giving one answer to every read and counting what it is asked.
    struct Host {
        answer: Settled<FOValue>,
        asked: Cell<usize>,
    }

    impl EnquiryHandler for Host {
        fn enquire(&self, request: FOValue, _: &Scope) -> Settled<FOValue> {
            self.asked.set(self.asked.get() + 1);
            match Enquiry::decode(&request) {
                Ok(Enquiry::Editor(EditorOp::StateSet(_))) => Ok(FOValue::Unit),
                _ => self.answer.clone(),
            }
        }
    }

    /// Run `run` before a host answering `answer`: its result and how often the
    /// host was asked.
    fn run_before(answer: Settled<FOValue>, run: Run) -> (Settled<Value>, usize) {
        let host = Host {
            answer,
            asked: Cell::new(0),
        };
        let mut runtime = ral_core::test_helper::core_runtime();
        runtime.install_builtins(ED_BUILTINS);
        let mut shell = Shell::fresh(runtime.into(), ral_core::test_helper::process_cwd(), true);
        shell.set_interactive(true);
        let report = shell.run(RunRequest {
            enquiry: Some(&host),
            ..RunRequest::from(run)
        });
        (report.expect_ran().into_settled(), host.asked.get())
    }

    fn raised<T>(refused: Settled<T>) -> Error {
        match refused {
            Err(Break::Error(error)) => error,
            _ => panic!("expected a refusal"),
        }
    }

    const BUMP: &str = "_ed-state 0 { |n| return $[$n + 1] }";

    /// The cell persists across sessions, so what it holds is admitted against
    /// the type this call uses it at before the updater runs, and the grant is
    /// checked before the host is asked.
    #[test]
    fn a_state_cell_is_admitted_before_the_updater_and_asked_for_under_the_grant() {
        let stored = |value: FOValue| Ok(Some(value).encode());
        let (result, asked) = run_before(stored(FOValue::Int { value: 4 }), line_run(BUMP));
        assert_eq!(
            (result.unwrap(), asked),
            (Value::int(5), 2),
            "a read, a write"
        );

        let (result, asked) = run_before(stored("stale".to_owned().encode()), line_run(BUMP));
        let error = raised(result);
        let Reason::Invalid(failure) = &error.reason else {
            panic!("expected an admission failure, got {error:?}")
        };
        assert_eq!(failure.operation, "_ed-state");
        assert!(
            matches!(&failure.detail.cause, InvalidCause::Admission(AdmissionFailure {
                pointer,
                cause: AdmissionCause::Decode(DecodeCause::Shape { found: Found::Text(text), .. }),
            }) if pointer.is_empty() && text.preview() == "stale"),
            "{error:?}"
        );
        assert!(error.witness().is_some());
        assert_eq!(asked, 1, "the updater must not have run");

        let read_only = format!("grant [editor: [`read]] {{ {BUMP} }}");
        let (result, asked) = run_before(stored(FOValue::Unit), line_run(&read_only));
        let said = raised(result).describe().into_owned();
        assert!(
            said.contains("_ed-state requires editor: [`write]"),
            "{said}"
        );
        assert_eq!(asked, 0, "the host must not have been asked");
    }

    /// A run holding no terminal has none to lend: `_ed-tui` reports status 1
    /// and asks the host nothing.
    #[test]
    fn tui_without_a_held_terminal_reports_status_one() {
        let run = Run {
            terminal: RequestedTerminalAccess::Denied,
            ..line_run("_ed-tui { echo hi }")
        };
        let (result, asked) = run_before(Ok(FOValue::Unit), run);
        let value = result.expect("_ed-tui reports rather than raises");
        let result = value.as_map("_ed-tui").expect("a result record");
        assert_eq!(result.get("status"), Some(&Value::int(1)));
        assert_eq!(asked, 0);
    }

    /// An answer that is no answer is the protocol's failure; a refusal is
    /// raised as the host made it.
    #[test]
    fn a_malformed_answer_and_a_refusal_stay_distinct() {
        let malformed = FOValue::Int { value: 9 };
        let error = raised(run_before(Ok(malformed.clone()), line_run("_ed-parse")).0);
        assert_eq!(
            error.reason,
            Reason::Protocol(Box::new(ProtocolFailure::Decode {
                kind: ProtocolData::Answer,
                operation: "_ed-parse".into(),
                cause: CommandAt::decode(&malformed).unwrap_err(),
            }))
        );
        let refusal = Error::new(Reason::State(Box::new(StateFailure::NoEnquiryHandler)))
            .with_context("host transaction")
            .with_hints(["first", "second"]);
        let error = raised(run_before(Err(refusal.clone().into()), line_run("_ed-parse")).0);
        assert_eq!(error.reason, refusal.reason);
        assert_eq!(error.context(), refusal.context());
        assert_eq!(error.hints(), refusal.hints());
    }

    /// A negative cursor floors at zero; the host clamps the rest.
    #[test]
    fn ed_set_reads_a_literal_record_over_its_captures() {
        let mut shell = ral_core::test_helper::core_shell();
        for (src, text, cursor) in [
            (
                "let t = 'edited'; let c = 4; return [text: `set $t, cursor: `set $c]",
                Some("edited"),
                Some(4),
            ),
            ("return [text: `keep, cursor: `set -4]", None, Some(0)),
        ] {
            let op = set_op(&eval(&mut shell, src)).unwrap();
            let expected = EditorOp::Set {
                text: text.map(str::to_owned),
                cursor,
            };
            assert_eq!(op, expected);
        }
    }

    #[test]
    fn editor_shape_failures_keep_field_payload_and_index_paths() {
        let field = |name: &str| Projection::Field(name.into());
        let cursor = Value::map(vec![
            ("text".into(), Value::variant("keep", None)),
            (
                "cursor".into(),
                Value::variant("set", Some(Value::bool(false))),
            ),
        ]);
        let span = Value::map(vec![("end".into(), Value::bool(false))]);
        for (error, path) in [
            (
                raised(set_op(&cursor)),
                vec![field("cursor"), Projection::Payload("set".into())],
            ),
            (
                raised(highlight_req(2, &span)),
                vec![Projection::Index(2_usize.into()), field("end")],
            ),
        ] {
            let Reason::Invalid(failure) = error.reason else {
                panic!("expected a shape failure")
            };
            assert_eq!(failure.detail.path, path);
            assert_eq!(
                failure.detail.cause,
                InvalidCause::Decode(DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::Int),
                    found: Found::Bool(false)
                })
            );
        }
    }

    #[test]
    fn captured_line_removes_only_one_line_terminator() {
        for (bytes, expected) in [
            (b"x\n".as_slice(), "x"),
            (b"x\r", "x\r"),
            (b"x\n\r\n", "x\n"),
            (b"", ""),
            (b"\xff\r\n", "\u{fffd}"),
        ] {
            assert_eq!(captured_line(bytes), expected);
        }
    }
}
