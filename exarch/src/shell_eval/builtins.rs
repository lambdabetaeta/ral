//! Exarch's agent search-and-edit builtins: static Rust atoms registered with
//! `ral-core` before any user or model source compiles. They are the agent's tools,
//! which do not belong in core.

use crate::card::{HostSurface, fault};
use crate::enquiry::{Give, Look, Request};
use crate::failure::{ExarchFailure, SkillFailure};
use crate::skill::{self, Judge as _};
use grep::matcher::LineTerminator;
use grep::regex::RegexMatcherBuilder;
use grep::searcher::{BinaryDetection, SearcherBuilder, sinks::Lossy};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::{
    CodecFailure, Denial, Grep, InvalidCause, InvalidFailure, IoOperation, IoSubject, Projection,
    ProtocolData, Read, Reason, RegexCause, RegexFailure, Utf8Subject,
};
use ral_core::io::{TEXT_LIMIT, read_whole};
use ral_core::path::tree::{Filter, Walk, WalkEntry};
use ral_core::path::{LeafMode, LexicalPath, Reading, basename};
use ral_core::shell::builtins::builtin_surface;
use ral_core::shell::runtime::{AdmittedWalk, Break, Mooring, Observed, Settled, Surfaced};
use ral_core::text::{quote_native, rank};
use ral_core::ty::{Binders, Ty, closed_record};
use ral_core::typecheck::builtins::{fun, pure, thunk};
use ral_core::{Builtins, Shell, Value};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::io::Read as _;

mod edit;
pub(crate) mod harness;

fn invalid(failure: InvalidFailure) -> Error {
    Error::new(Reason::Invalid(Box::new(failure)))
}

/// The attach tag for exarch's entry in [`crate::ENGINE_DEFINITIONS`].
pub const ENGINE_TAG: &str = "exarch-agent";

/// Exarch's builtin sets. The prompt's builtin index ([`crate::prompt`])
/// reads them from the booted shell, so the two cannot drift.
pub fn builtins() -> Builtins {
    Builtins {
        statics: vec![EXARCH_BUILTINS, harness::HARNESS_BUILTINS],
        captured: Vec::new(),
    }
}

/// A text file's line ending.  `Crlf` only when every `\n` follows a `\r`; a
/// mixed file is `Lf`, its stray `\r`s kept as text.  So `encode` inverts
/// `decode` byte for byte, and an edit rewrites no line it did not touch.
#[derive(Clone, Copy)]
enum Eol {
    Lf,
    Crlf,
}

impl Eol {
    fn of(bytes: &[u8]) -> Self {
        let mut scan = EolScan::default();
        scan.feed(bytes);
        scan.eol()
    }

    const fn terminator(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }

    fn decode(self, body: String) -> String {
        match self {
            Self::Lf => body,
            Self::Crlf => body.replace("\r\n", "\n"),
        }
    }

    fn encode(self, text: &str) -> Cow<'_, str> {
        match self {
            Self::Lf => Cow::Borrowed(text),
            Self::Crlf => Cow::Owned(text.replace('\n', "\r\n")),
        }
    }
}

/// Split on raw `\n`, keeping the empty tail a terminal newline leaves, so
/// `join("\n")` reproduces the body byte for byte: what lets a file's trailing
/// newline survive an edit, where the edge-trimming `lines` would eat it.
fn rows_of(body: &str) -> Vec<String> {
    body.split('\n').map(str::to_string).collect()
}

/// Raise the one read observation for a whole-file read: the readers read in
/// Rust below the ral line, so no redirect frame speaks for them.
fn surface_read(shell: &Shell, mooring: &Mooring, path: &str) {
    let read = Observed::Read(Read {
        path: path.to_string(),
    });
    mooring.surface_data(Surfaced::Observed(Box::new(shell.observation(read))));
}

/// The whole number `arg`, which `tool` calls `which` and wants at least `minimum`.
fn at_least(minimum: i64, arg: &Value, which: &str, tool: &str) -> Settled<usize> {
    let whole = arg.expect_in(tool, minimum, i64::MAX);
    whole.map_err(|error| error.at(Projection::Field(which.into())).into())
}

/// The lines of `PATH` and the half-open slice of them `[START, END)` names,
/// clamped to the file — what both readers show, differing only in what each
/// row carries.
fn view_range(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
    tool: &str,
) -> Settled<(Vec<String>, std::ops::Range<usize>)> {
    let path = args[0].as_str(tool)?;
    let start = at_least(1, &args[1], "start", tool)?;
    let end = at_least(1, &args[2], "end", tool)?;
    if end <= start {
        return Err(invalid(InvalidFailure::new(
            tool.into(),
            InvalidCause::HalfOpenRange {
                start: start.into(),
                end: end.into(),
            },
        ))
        .into());
    }

    let (_, body) = read_text_file(shell, path, tool)?;
    surface_read(shell, mooring, path);
    let rows = rows_of(&body);
    let hi = (end - 1).min(rows.len());
    Ok((rows, start - 1..hi))
}

/// A row index as the 1-based line number the model reads.
fn line_no(i: usize) -> Value {
    #[allow(
        clippy::cast_possible_wrap,
        reason = "line index bounded by file length; no i64 wrap"
    )]
    let line = i as i64 + 1;
    Value::int(line)
}

/// `view-text PATH START END` — the half-open line range `[START, END)` as
/// `[line, text]` rows.  The text is the whole address here: `edit-replace`
/// matches it verbatim, so a row is copied as it stands.
fn builtin_view_text(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let (rows, range) = view_range(args, mooring, shell, "view-text")?;
    Ok(Value::list(
        range
            .map(|i| {
                Value::map(vec![
                    ("line".into(), line_no(i)),
                    ("text".into(), Value::string(rows[i].as_str())),
                ])
            })
            .collect(),
    ))
}

/// `view-hash PATH START END` — the same range with each row's witness, the
/// handle `edit-hash` checks.  Hashes the whole file even for a small slice,
/// since a witness depends on file-wide uniqueness.
fn builtin_view_hash(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let (rows, range) = view_range(args, mooring, shell, "view-hash")?;
    let hashes = edit::window_hashes(&rows);
    Ok(Value::list(
        range
            .map(|i| {
                Value::map(vec![
                    ("line".into(), line_no(i)),
                    ("hash".into(), Value::string(hashes[i].as_str())),
                    ("text".into(), Value::string(rows[i].as_str())),
                ])
            })
            .collect(),
    ))
}

/// [`Eol::of`] as a fold, for bytes that arrive in chunks.
#[derive(Default)]
struct EolScan {
    lf: bool,
    bare_lf: bool,
    last: Option<u8>,
}

impl EolScan {
    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                self.lf = true;
                self.bare_lf |= self.last != Some(b'\r');
            }
            self.last = Some(b);
        }
    }

    const fn eol(&self) -> Eol {
        if self.lf && !self.bare_lf {
            Eol::Crlf
        } else {
            Eol::Lf
        }
    }
}

/// The longest line a search buffers; past it the file is skipped.
const LONGEST_LINE: usize = 16 << 20;

/// A line past [`LONGEST_LINE`], by its 1-based number.
#[derive(Debug, thiserror::Error)]
#[error(
    "line {0} is longer than {mib} MiB; is the file minified or generated?",
    mib = LONGEST_LINE >> 20
)]
struct LongLine(u64);

/// The line a stream is in, and how far into it.
struct LineRun {
    line: u64,
    run: usize,
}

impl Default for LineRun {
    fn default() -> Self {
        Self { line: 1, run: 0 }
    }
}

impl LineRun {
    fn feed(&mut self, bytes: &[u8]) -> Result<(), LongLine> {
        let mut segments = bytes.split(|&b| b == b'\n');
        self.run += segments.next().map_or(0, <[u8]>::len);
        for segment in segments {
            self.check()?;
            self.line += 1;
            self.run = segment.len();
        }
        self.check()
    }

    const fn check(&self) -> Result<(), LongLine> {
        if self.run > LONGEST_LINE {
            Err(LongLine(self.line))
        } else {
            Ok(())
        }
    }
}

/// A file as [`search_tree`] streams it: each read first polls the shell's
/// scope, so a stop lands mid-file, and the bytes feed its [`EolScan`] and
/// [`LineRun`], whose limit is what bounds the searcher's buffer.
struct Scanned<'a> {
    file: std::fs::File,
    shell: &'a Shell,
    eol: EolScan,
    run: LineRun,
}

impl<'a> Scanned<'a> {
    fn new(file: std::fs::File, shell: &'a Shell) -> Self {
        Self {
            file,
            shell,
            eol: EolScan::default(),
            run: LineRun::default(),
        }
    }
}

impl std::io::Read for Scanned<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // grep-searcher does not retry a read a signal cuts.
        let n = loop {
            if self.shell.poll().is_err() {
                return Err(std::io::Error::other("stopped"));
            }
            match self.file.read(buf) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                read => break read?,
            }
        };
        self.eol.feed(&buf[..n]);
        self.run.feed(&buf[..n]).map_err(std::io::Error::other)?;
        Ok(n)
    }
}

/// One matching line from [`search_tree`], its file named as `view-text` takes it.
struct SearchHit {
    file: String,
    line: u64,
    text: String,
}

/// The builtin a search runs as: `hidden` is `grep-hidden`.
const fn grep_name(hidden: bool) -> &'static str {
    if hidden { "grep-hidden" } else { "grep-files" }
}

/// [`Shell::admitted_walk`], refusing an absent root with the walker hint.
fn walk_beneath<F: Filter>(
    shell: &mut Shell,
    named: &str,
    who: &'static str,
    walk: impl FnOnce(&LexicalPath) -> Walk<F>,
) -> Settled<AdmittedWalk<F>> {
    shell.admitted_walk(named, who, walk)?.ok_or_else(|| {
        let shown = quote_native(OsStr::new(named));
        let hint = format!(
            "{shown} does not exist; the path is a file or directory, relative to the cwd or absolute"
        );
        let absent = std::io::Error::from(std::io::ErrorKind::NotFound);
        Error::io(IoOperation::Walk, IoSubject::Path(shown), &absent)
            .with_context(who)
            .with_hint(hint)
            .into()
    })
}

/// Tell on stderr of a file that a search left out.
fn skipped(shell: &mut Shell, name: &str, entry: &WalkEntry, e: &std::io::Error) {
    let shown = ral_core::path::shown(entry.shown.as_path());
    let _ = shell.write_stderr(format!("{name}: {shown}: skipped: {e}\n").as_bytes());
}

/// The next entry a search reads.  An entry the walk could not read is
/// reported on stderr and skipped.
fn next_read<F: Filter>(
    walk: &mut AdmittedWalk<F>,
    shell: &mut Shell,
) -> Settled<Option<WalkEntry>> {
    while let Some(entry) = walk.next()? {
        match entry {
            Ok(entry) => return Ok(Some(entry)),
            Err(e) => drop(shell.write_stderr(format!("{e}; skipped\n").as_bytes())),
        }
    }
    Ok(None)
}

/// Search `path`, a file or a directory walked recursively (Rust regex),
/// streaming each file once.  Beneath `path` the walk skips hidden and
/// ignored entries, or with `hidden` only `.git`, and never leaves `path`'s
/// filesystem; `path` itself is always searched.  A file is read through the
/// guard on the object it names, binary detection quits at NUL, and a file
/// whose read fails midway is noted on stderr and skipped; this is the one
/// site both grep builtins compose over.  A hit names its file as its
/// admitted [`Walk`] does.
fn search_tree(
    shell: &mut Shell,
    hidden: bool,
    pattern: &str,
    path: &str,
) -> Settled<Vec<SearchHit>> {
    let name = grep_name(hidden);
    let matcher = RegexMatcherBuilder::new()
        .crlf(true)
        .build(pattern)
        .map_err(|error| {
            invalid(InvalidFailure::new(
                name.into(),
                InvalidCause::Codec(CodecFailure::Regex(RegexFailure {
                    pattern: pattern.into(),
                    cause: RegexCause::GrepCompiler(error.to_string()),
                })),
            ))
        })?;
    let mut walk = walk_beneath(shell, path, name, |root| Walk::search(root, hidden))?;
    let mut searcher = SearcherBuilder::new()
        .line_terminator(LineTerminator::crlf())
        .line_number(true)
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .build();

    let mut results = Vec::new();
    // What the hits come to, against the most that ral holds of a text.
    let mut held = 0;
    while let Some(entry) = next_read(&mut walk, shell)? {
        if !entry.is_file() {
            continue;
        }
        let Some(located) = shell.locate_if_admitted::<Reading>(&entry.shown, LeafMode::Follow)
        else {
            continue;
        };
        let file = match located.read_regular() {
            Ok(file) => file,
            // What is no regular file has nothing to search.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => continue,
            Err(e) => {
                skipped(shell, name, &entry, &e);
                continue;
            }
        };
        let mut scanned = Scanned::new(file, shell);
        let mut lines = Vec::new();
        let named = size_of::<SearchHit>() + entry.shown.as_path().as_os_str().len();
        let searched = searcher.search_reader(
            &matcher,
            &mut scanned,
            Lossy(|line, text| {
                held += named + text.len();
                lines.push((line, text.to_string()));
                Ok(held <= TEXT_LIMIT)
            }),
        );
        let eol = scanned.eol.eol();
        shell.poll()?;
        if held > TEXT_LIMIT {
            let over = Error::new(Reason::host(&ExarchFailure::TooManyMatches));
            return Err(over.with_context(name).into());
        }
        if let Err(e) = searched {
            skipped(shell, name, &entry, &e);
            continue;
        }
        if !lines.is_empty() {
            // Cut by the file's own ending, so a hit is the row `view-text` shows.
            let term = eol.terminator();
            let file = walk.name(&entry)?;
            results.extend(lines.into_iter().map(|(line, mut text)| {
                if text.ends_with(term) {
                    text.truncate(text.len() - term.len());
                }
                SearchHit {
                    file: file.clone(),
                    line,
                    text,
                }
            }));
        }
    }
    Ok(results)
}

fn builtin_grep_files(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    grep(false, args, mooring, shell)
}

fn builtin_grep_hidden(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    grep(true, args, mooring, shell)
}

/// `grep-files`/`grep-hidden PATTERN PATH` — [`search_tree`] over `PATH`,
/// emitting exactly one `grep` surface for the whole walk rather than a card
/// per file read.
fn grep(hidden: bool, args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let pattern = args[0].as_str(grep_name(hidden))?;
    let path = args[1].as_str(grep_name(hidden))?;

    let grep = Observed::Grep(Grep {
        scope: path.to_string(),
        pattern: pattern.to_string(),
    });
    mooring.surface_data(Surfaced::Observed(Box::new(shell.observation(grep))));

    let results = search_tree(shell, hidden, pattern, path)?
        .into_iter()
        .map(|hit| {
            #[allow(
                clippy::cast_possible_wrap,
                reason = "line number bounded by file length; no i64 wrap"
            )]
            let line = hit.line as i64;
            Value::map(vec![
                ("file".into(), Value::string(hit.file)),
                ("line".into(), Value::int(line)),
                ("text".into(), Value::string(hit.text)),
            ])
        })
        .collect();
    Ok(Value::list(results))
}

/// At most `most` bytes of `path`, and no more than [`read_whole`] takes, gating on the live grant as a `< path`
/// redirect would but staying in Rust, below the redirect frame — so each caller
/// owns its own surface.  `tool` names the calling builtin in the error.
fn read_file(shell: &mut Shell, path: &str, tool: &str, most: u64) -> Settled<Vec<u8>> {
    let rp = shell.resolve(path);
    let located = shell.locate::<Reading>(&rp)?;
    let shown = quote_native(OsStr::new(path));
    let failed = |operation, error: &std::io::Error| {
        Error::io(operation, IoSubject::Path(shown.clone()), error).with_context(tool)
    };
    let file = located.read_regular().map_err(|error| {
        let hint = match error.kind() {
            std::io::ErrorKind::NotFound if error.get_ref().is_none() => Some(format!(
                "{shown} does not exist; {tool} never creates a file; `to-string BODY > path` writes a new one"
            )),
            std::io::ErrorKind::InvalidInput => Some(
                "these tools read regular files; read a pipe or device with a `<` redirect".into(),
            ),
            _ => None,
        };
        failed(IoOperation::Open, &error).with_hints(hint)
    })?;
    Ok(read_whole(file.take(most)).map_err(|error| failed(IoOperation::Read, &error))?)
}

/// `exarch-look PATH`. One byte past the limit is enough for the host to refuse the
/// file.
fn builtin_look(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let path = args[0].as_str("exarch-look")?;
    let most = crate::picture::MOST_BYTES as u64 + 1;
    let read = read_file(shell, path, "exarch-look", most);
    let enquire = |read| {
        let path = path.to_owned();
        let request = Request::Look(Look { path, read });
        harness::ask("exarch-look", request, mooring, shell)
    };
    match read {
        Ok(bytes) => enquire(Ok(bytes.into())),
        Err(refused) => {
            // The host only draws the act: the script's error is this one,
            // whether or not the host could be asked.
            if let Break::Error(error) = &refused {
                drop(enquire(Err(unread(&error.reason))));
            }
            Err(refused)
        }
    }
}

/// `exarch-give PATH`. A file that cannot be read is the call's own error.
fn builtin_give(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let path = args[0].as_str("exarch-give")?;
    let bytes = read_file(shell, path, "exarch-give", u64::MAX)?.into();
    let name = basename(path).to_owned();
    let request = Request::Give(Give { name, bytes });
    harness::ask("exarch-give", request, mooring, shell)
}

/// Why a file was not read, without its name, which the act's row shows.
fn unread(reason: &Reason) -> String {
    match reason {
        Reason::Denied(denial) => match denial.as_ref() {
            Denial::Fs { op, .. } => {
                format!("grant does not allow {} access", <&str>::from(*op))
            }
            _ => reason.to_string(),
        },
        Reason::Io(failure) => failure.cause.to_string(),
        _ => reason.to_string(),
    }
}

/// [`read_file`] of a whole text, decoded through its [`Eol`], which the writer
/// re-encodes.
fn read_text_file(shell: &mut Shell, path: &str, tool: &str) -> Settled<(Eol, String)> {
    let bytes = read_file(shell, path, tool, u64::MAX)?;
    let eol = Eol::of(&bytes);
    let body = String::from_utf8(bytes).map_err(|error| {
        invalid(InvalidFailure::new(
            tool.into(),
            InvalidCause::Codec(CodecFailure::Utf8 {
                subject: Utf8Subject::Path(path.into()),
                cause: error.utf8_error().into(),
            }),
        ))
        .with_hint("these tools read and edit text only")
    })?;
    Ok((eol, eol.decode(body)))
}

/// `explore-dir DEPTH PATH` — list PATH's tree (ignore-aware) to `DEPTH`.
fn builtin_explore_dir(args: &[Value], _mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let depth = at_least(0, &args[0], "depth", "explore-dir")?;
    let path = args[1].as_str("explore-dir")?;
    let mut walk = walk_beneath(shell, path, "explore-dir", |root| {
        Walk::search(root, false).max_depth(Some(depth))
    })?;
    let mut entries = Vec::new();
    while let Some(entry) = next_read(&mut walk, shell)? {
        if entry.depth() > 0 {
            entries.push(Value::string(walk.name(&entry)?));
        }
    }
    Ok(Value::list(entries))
}

/// `find-files`' cut, a literal so the help text can quote it.
macro_rules! find_limit {
    () => {
        50
    };
}
const FIND_LIMIT: usize = find_limit!();

/// `find-files QUERY PATH` — the files under PATH, walked as `grep-files`
/// walks, ranked by path against QUERY.  The grant filters before the ranking
/// cuts, so a denied match neither takes a slot nor shows in the count.
fn builtin_find_files(args: &[Value], _mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let query = args[0].as_str("find-files")?;
    let path = args[1].as_str("find-files")?;
    let mut walk = walk_beneath(shell, path, "find-files", |root| Walk::search(root, false))?;
    let mut files = Vec::new();
    while let Some(entry) = next_read(&mut walk, shell)? {
        if entry.is_file() {
            files.push(walk.name(&entry)?);
        }
    }
    let best = rank(query, files).into_iter().take(FIND_LIMIT);
    Ok(Value::list(best.map(Value::string).collect()))
}

fn scheme_grep_files(_: &mut Binders) -> Ty {
    thunk(fun(
        Ty::string(),
        fun(
            Ty::string(),
            pure(Ty::list(closed_record(&[
                ("file", Ty::string()),
                ("line", Ty::int()),
                ("text", Ty::string()),
            ]))),
        ),
    ))
}

/// `view-text :: Str → Int → Int → F [[line: Int, text: Str]]`
fn scheme_view_text(_: &mut Binders) -> Ty {
    scheme_view_range(&[("line", Ty::int()), ("text", Ty::string())])
}

/// `exarch-look :: Str → F Unit`
fn scheme_look(_: &mut Binders) -> Ty {
    thunk(fun(Ty::string(), pure(Ty::unit())))
}

/// `exarch-give :: Str → F Str`
fn scheme_give(_: &mut Binders) -> Ty {
    thunk(fun(Ty::string(), pure(Ty::string())))
}

/// `view-hash :: Str → Int → Int → F [[line: Int, hash: Str, text: Str]]`
fn scheme_view_hash(_: &mut Binders) -> Ty {
    scheme_view_range(&[
        ("line", Ty::int()),
        ("hash", Ty::string()),
        ("text", Ty::string()),
    ])
}

/// `Str → Int → Int → F [row]` — both readers' shape, over the row each carries.
fn scheme_view_range(row: &[(&str, Ty)]) -> Ty {
    thunk(fun(
        Ty::string(),
        fun(
            Ty::int(),
            fun(Ty::int(), pure(Ty::list(closed_record(row)))),
        ),
    ))
}

fn scheme_explore_dir(_: &mut Binders) -> Ty {
    thunk(fun(
        Ty::int(),
        fun(Ty::string(), pure(Ty::list(Ty::string()))),
    ))
}
fn scheme_find_files(_: &mut Binders) -> Ty {
    thunk(fun(
        Ty::string(),
        fun(Ty::string(), pure(Ty::list(Ty::string()))),
    ))
}

fn scheme_skill(_: &mut Binders) -> Ty {
    thunk(fun(Ty::string(), pure(Ty::string())))
}

/// `skill NAME` — load a skill's full body, rescanning at each call so a skill
/// added or edited mid-session is found; a built-in answers only where no root
/// holds the name.
fn builtin_skill(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let name = args[0].as_str("skill")?;
    // Rejecting it here is what keeps `root.join(&name)` inside the skills root.
    if !skill::valid_skill_name(name) {
        return Err(skill::refusal(SkillFailure::InvalidName(name.into())).into());
    }
    // A root that lacks the skill, or may not be read, is not a miss for the
    // name: walk to the next.
    let on_disk = skill::roots(shell.cwd()).into_iter().find_map(|root| {
        let dir = root.join(name);
        let file = shell.file(&shell.anchor(&dir.join("SKILL.md")))?;
        Some(skill::SkillLocation {
            name: name.to_owned(),
            source: skill::SkillSource::Disk {
                dir,
                file: Box::new(file),
            },
        })
    });
    let found = on_disk
        .or_else(|| skill::builtin(name))
        .ok_or_else(|| skill::refusal(SkillFailure::Missing(name.into())))?;
    let place = found.place();
    let body = skill::read_skill_body(&found)?;
    // Only once the body is in hand, so no load is claimed that did not happen.
    mooring.surface_data(Surfaced::Host(HostSurface::Skill(name.to_owned()).encode()));
    Ok(Value::string(format!("// skill root: {place}\n\n{body}")))
}

fn scheme_skill_list(_: &mut Binders) -> Ty {
    thunk(pure(Ty::string()))
}

/// `skill-list` — every discoverable skill, one `name: description` per line,
/// fresh-scanned and filtered by the live grant.
#[allow(
    clippy::unnecessary_wraps,
    reason = "registered as a `BuiltinBody::Static` fn pointer; the `Settled<Value>` return is the shape the builtin table dispatches through, not a choice of this body."
)]
fn builtin_skill_list(_args: &[Value], _mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let (mut entries, mut errors) = (Vec::new(), Vec::new());
    for found in skill::discover_all(&skill::roots(shell.cwd()), shell) {
        match skill::parse_skill(&found) {
            Ok(s) => entries.push(format!("{}: {}", s.name, s.description)),
            Err(why) => errors.push(format!(
                "⚠ skipped {} in {}: {}",
                found.name,
                found.place(),
                why.describe()
            )),
        }
    }
    let sections: Vec<_> = [entries, errors]
        .iter()
        .filter(|v| !v.is_empty())
        .map(|v| v.join("\n"))
        .collect();
    Settled::Ok(Value::string(sections.join("\n\n")))
}

/// `exarch-surface EVENT`: the core's surface, after refusing here, where the
/// script can be told, a card with something wrong in it.
fn builtin_exarch_surface(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let event = FOValue::try_from(&args[0]).ok();
    if let Some(why) = event.as_ref().and_then(fault) {
        let refused = harness::decode_error("exarch-surface", ProtocolData::Request, why);
        return Err(refused.into());
    }
    builtin_surface(args, mooring, shell)
}

const SURFACE_DOC: &str = r#"exarch-surface <event>  — show the user a card on the rail.

    exarch-surface `card [
      `text    [spans: [[role: `strong, text: "tests "], [role: `ok, text: "42 passed"]]],
      `measure [label: "crates", value: $[7], max: $[12]],
      `fields  [rows: [[label: "size", value: `measure [value: $[4096], unit: "B"]]]],
    ]

A card is a list of marks, drawn from top to bottom:

- `text [spans: [[role: <role>, text: <Str>], ...]] is a run of text. A role is `plain,
  `strong, which makes a heading, `ok, `warn, `bad, `muted, `path or `code. A number is
  written as text: "$n".
- `measure [label: <Str>, value: <Int>, max: <Int>, unit: <Str>] is a bar: value against
  max, or, without max, the size on a log2 scale. max and unit may be left out.
- `fields [rows: [[label: <Str>, value: <mark>], ...]] is a table. Each value is a `text,
  or a `measure without its label; one table has values of one kind.
- `raw [bytes: <Str or Bytes>] is printed as it stands, for output that has its own ink.

Diffs are drawn for you by the edits. A list holds one type, so spans and rows each have the
same fields throughout. A tag stands on the line of its backtick. A card with something wrong
in it is refused with the field's name. A mark alone is a card of one; any other value is shown
as it prints. To keep a card in sight, pin it: explain exarch-pins."#;

// A named array, not a promoted temporary: rustc refuses promotion once an
// entry carries `BuiltinEntry`'s interior-mutable arity cache.
static EXARCH_BUILTINS_ARR: [BuiltinEntry; 13] = [
    BuiltinEntry::new(
        Cow::Borrowed("exarch-surface"),
        ral_core::typecheck::builtins::scheme::surface_op,
        SURFACE_DOC,
        BuiltinBody::Static(builtin_exarch_surface),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("view-text"),
        scheme_view_text,
        "view-text <path> <start> <end>  — show the half-open line range [start, end) of PATH as one record per line, [{line: Int, text: String}]. The text is verbatim, which is what `edit-replace` matches on: copy a row as it stands, indentation included.",
        BuiltinBody::Static(builtin_view_text),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("exarch-look"),
        scheme_look,
        "exarch-look <path>  — see the PNG or JPEG file PATH, such as a plot you drew: your next request shows it to you, after this call's answer. At most 2 MiB, 8 to 3000 pixels a side and 512 in all, and four pictures in one turn, however many calls it makes.",
        BuiltinBody::Static(builtin_look),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("exarch-give"),
        scheme_give,
        "exarch-give <path>  — give the user the file PATH: exarch keeps it, and an app shows it with a button to save it. For finished results only; give several files as one .zip. At most 64 MiB a file and 1 GiB in all. Returns the name that it was kept under. A helper cannot give: it names the file in its reply.",
        BuiltinBody::Static(builtin_give),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("view-hash"),
        scheme_view_hash,
        "view-hash <path> <start> <end>  — the same range as `view-text`, each record carrying [{line: Int, hash: String, text: String}]. The hash is the witness `edit-hash` checks; copy it, never recompute it. Reads the whole file (the witness depends on file-wide uniqueness).",
        BuiltinBody::Static(builtin_view_hash),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("grep-files"),
        scheme_grep_files,
        "grep-files <pattern> <path>  — search PATH, a file or a directory walked recursively (Rust regex), giving [{file, line, text}]; `file` is named as view-text takes it. The walk skips hidden and ignored entries beneath PATH, never PATH itself: name one to search it. It stays on PATH's filesystem, so `/proc` and other mounts beneath PATH are not searched.",
        BuiltinBody::Static(builtin_grep_files),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("grep-hidden"),
        scheme_grep_files,
        "grep-hidden <pattern> <path>  — `grep-files`, whose walk enters every entry beneath PATH, hidden (`.env`, `.github`) and gitignored alike, except `.git`.",
        BuiltinBody::Static(builtin_grep_hidden),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("edit-hash"),
        edit::scheme_edit_hash,
        "edit-hash <path> <edits>  — apply a batch of [hash: HASH, line: TEXT] records in one read/write pass: each replaces the line whose witness is HASH with TEXT verbatim (a real newline inside '…' splits the line into several, \\n does not; empty deletes). Atomic; all hashes resolve against the file as read, so edits never interfere; fails writing nothing unless every hash picks exactly one line and no two records name the same one.",
        BuiltinBody::Static(edit::builtin_edit_hash),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("edit-replace"),
        edit::scheme_edit_replace,
        "edit-replace <path> <from> <to>  — read PATH, replace the one literal occurrence of FROM with TO, write the result back; errors leaving the file untouched on zero or several matches, naming the count and the lines. FROM and TO are verbatim: \\n is a backslash and an n, so write real newlines inside a raw #'…'# string, which may span lines; so may FROM. It never creates a file (`to-string BODY > path` does). For a target that repeats, compose string-replace / re-replace-all over from-string and to-string instead.",
        BuiltinBody::Static(edit::builtin_edit_replace),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("explore-dir"),
        scheme_explore_dir,
        "explore-dir <n> <path>  — the entries beneath PATH up to depth n, as [String], each named as view-text takes it. The walk skips hidden and ignored entries beneath PATH, as grep-files does.",
        BuiltinBody::Static(builtin_explore_dir),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("skill-list"),
        scheme_skill_list,
        "skill-list  — list the skills that your grant lets you read, as they are now: one `name: description` per line.",
        BuiltinBody::Static(builtin_skill_list),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("skill"),
        scheme_skill,
        "skill <name>  — load the whole SKILL.md of the named skill and return its Markdown instructions. One of the project or the user comes before a built-in one of the same name; `skill exarch-settings` says where each is looked for.",
        BuiltinBody::Static(builtin_skill),
    ),
    BuiltinEntry::new(
        Cow::Borrowed("find-files"),
        scheme_find_files,
        concat!(
            "find-files <query> <path>  — the files under PATH, a file or a directory, fuzzy-ranked by path against QUERY, best first, at most ",
            find_limit!(),
            ", as [String]; each is named as view-text takes it. The walk skips hidden and ignored entries beneath PATH, as grep-files does."
        ),
        BuiltinBody::Static(builtin_find_files),
    ),
];
pub static EXARCH_BUILTINS: &[BuiltinEntry] = &EXARCH_BUILTINS_ARR;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
