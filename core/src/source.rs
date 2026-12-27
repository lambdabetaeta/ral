//! Source positions and the loaded text they index.
//!
//! Unregistered source text uses [`FileId::DUMMY`].

use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::{DecodeCause, DecodeFailure};
use crate::path::NotUtf8;
use crate::ty::Typed;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A half-open byte range `[start, end)` in a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub(crate) file: FileId,
}

impl Span {
    /// Construct a span covering `[start, end)` in `file`.
    pub fn new(file: FileId, start: u32, end: u32) -> Self {
        debug_assert!(start <= end, "span start {start} > end {end}");
        Self { start, end, file }
    }

    /// A zero-width span at `pos`.
    pub(crate) fn point(file: FileId, pos: u32) -> Self {
        Self {
            start: pos,
            end: pos,
            file,
        }
    }

    /// Smallest span covering both `self` and `other`. Files must match.
    pub fn join(self, other: Self) -> Self {
        debug_assert!(self.file == other.file, "join across files");
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            file: self.file,
        }
    }

    /// Whether `other` lies in this span.  Files must match.
    pub(crate) const fn encloses(self, other: Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }

    /// As a `usize` range, for slicing source text.
    pub fn range(self) -> std::ops::Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// Opaque handle into a [`SourceDb`].  Spans and runtime locations carry one
/// so a diagnostic can recover the originating file at render time.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FileId(pub u32);

impl FileId {
    /// Never registered: spans tagged `DUMMY` render without source context.
    pub const DUMMY: Self = Self(u32::MAX);
}

impl Default for FileId {
    fn default() -> Self {
        Self::DUMMY
    }
}

/// A value paired with its optional source span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spanned<T> {
    pub span: Option<Span>,
    pub item: T,
}

impl<T> Spanned<T> {
    /// Construct with an explicit real span.
    pub fn new(span: Span, item: T) -> Self {
        Self {
            span: Some(span),
            item,
        }
    }

    /// Construct with no span, for elaborator-internal positions (hoisted
    /// applications, synthetic list/map elements) and test fixtures.
    pub fn synthetic(item: T) -> Self {
        Self { span: None, item }
    }

    /// Construct from an already-optional span.
    pub(crate) fn with_span(span: Option<Span>, item: T) -> Self {
        Self { span, item }
    }

    /// Borrow the item, keeping the span.
    pub(crate) fn as_ref(&self) -> Spanned<&T> {
        Spanned::with_span(self.span, &self.item)
    }

    /// Transform the item, keeping the span.
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> Spanned<U> {
        Spanned {
            span: self.span,
            item: f(self.item),
        }
    }
}

impl<T> Spanned<Box<T>> {
    /// Box `inner` and pair it with `span`.
    pub(crate) fn boxed(span: Span, inner: T) -> Self {
        Self::new(span, Box::new(inner))
    }
}

/// `text` without one leading BOM, each CRLF and CR an LF.
fn normalized(text: &str) -> Arc<str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n").into()
    } else {
        text.into()
    }
}

/// Save and restore a [`Span`] slot around a closure — how both the
/// elaborator and the typechecker narrow their diagnostic position.
pub(crate) trait WithSpan {
    fn span_slot(&mut self) -> &mut Option<Span>;

    fn with_span<T>(&mut self, sp: Option<Span>, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = *self.span_slot();
        if sp.is_some() {
            *self.span_slot() = sp;
        }
        let out = f(self);
        *self.span_slot() = saved;
        out
    }
}

// ── Loaded source text ───────────────────────────────────────────────

/// Source identity used for script-relative paths and diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Datum)]
pub enum SourceOrigin {
    /// A file on disk, by its native path.
    File(SourceFile),
    /// Text with no file behind it — the REPL, `-c`, a hook, an embedded
    /// profile — known only by the label a diagnostic shows, such as
    /// `<stdin>`.
    Virtual(Arc<str>),
}

/// The native path of a source file, UTF-8 by construction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceFile(PathBuf);

impl Datum for SourceFile {
    fn encode(self) -> FOValue {
        self.0.encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let path = PathBuf::decode(v)?;
        Self::new(path.as_path()).map_err(|_| {
            DecodeFailure::new(DecodeCause::NonUtf8Path(crate::text::quote_native(
                path.as_os_str(),
            )))
        })
    }
}

impl SourceFile {
    /// The source file at `path`.
    ///
    /// # Errors
    /// [`NotUtf8`] when `path` is not UTF-8, naming it.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, NotUtf8> {
        let path = path.into();
        crate::path::utf8(&path)?;
        Ok(Self(path))
    }

    /// The native path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl SourceOrigin {
    /// A virtual source labelled `label`.
    pub fn named(label: impl Into<Arc<str>>) -> Self {
        Self::Virtual(label.into())
    }

    /// The file this source was read from; `None` for a virtual source, which
    /// has no script identity.
    pub fn file(&self) -> Option<&Path> {
        match self {
            Self::File(file) => Some(file.path()),
            Self::Virtual(_) => None,
        }
    }
}

/// The name a diagnostic shows: a file's path [shown](crate::path::shown), a
/// virtual source's label as given.
impl std::fmt::Display for SourceOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(file) => f.write_str(&crate::path::shown(file.path())),
            Self::Virtual(label) => f.write_str(label),
        }
    }
}

/// Source text indexed by line start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    origin: SourceOrigin,
    /// `origin` as shown, derived once at load: what a rendered error names as
    /// the file its caret points into, and what a [`CallSite`] carries.
    name: Arc<str>,
    text: Arc<str>,
    /// Ascending; `[0]` is always 0 and each later entry is the byte just past
    /// a newline, so the length is one more than the newline count.
    line_starts: Arc<[u32]>,
}

impl Source {
    /// Wrap `text` read from `origin`, indexing the lines in one pass.
    pub fn new(origin: SourceOrigin, text: Arc<str>) -> Self {
        let mut starts: Vec<u32> =
            Vec::with_capacity(text.bytes().filter(|&b| b == b'\n').count() + 1);
        starts.push(0);
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "byte offset into a source that fits the u32 span system (< 4 GiB, compiler-standard)"
                )]
                starts.push((i + 1) as u32);
            }
        }
        Self {
            name: origin.to_string().into(),
            origin,
            text,
            line_starts: starts.into(),
        }
    }

    /// [`Self::new`] of `text` as it is written: all source that ral compiles
    /// passes here, and has its line ends made LF.
    pub fn from_text(origin: SourceOrigin, text: &str) -> Self {
        Self::new(origin, normalized(text))
    }

    /// Where the text came from.
    pub fn origin(&self) -> &SourceOrigin {
        &self.origin
    }

    /// The display name.
    pub fn name(&self) -> &Arc<str> {
        &self.name
    }

    /// The source text.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The source text, shared.
    pub fn text(&self) -> &Arc<str> {
        &self.text
    }

    /// The 1-indexed line and scalar column of a byte offset.
    pub(crate) fn line_col(&self, byte_offset: u32) -> (u32, u32) {
        let safe = self.text.floor_char_boundary(byte_offset as usize);
        let line_idx = self
            .line_starts
            .partition_point(|&start| start <= byte_offset)
            .saturating_sub(1);
        let line_start = self.line_starts[line_idx] as usize;
        let col = self.text[line_start..safe].chars().count() + 1;
        (saturate(line_idx + 1), saturate(col))
    }
}

/// A position's count, saturating: a source past 4 GiB already breaks spans.
fn saturate(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A [`Span`] resolved against the session's [`SourceDb`]: script name and
/// 1-indexed line/column, as it rides out on observations and capability checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Datum, Typed)]
pub struct CallSite {
    pub script: Arc<str>,
    pub line: u32,
    pub col: u32,
}

impl std::fmt::Display for CallSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}, line {}", self.script, self.line)
    }
}

/// Append-only source registry; live spans retain their [`FileId`]s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceDb {
    sources: Arc<Vec<Source>>,
    /// The length when a fork cloned this registry: below it an id names, in
    /// the parent too, the file it names here; at or above it, only here.
    inherited: u32,
}

impl SourceDb {
    /// Register `source`, returning the [`FileId`] that resolves to it.
    pub fn register(&mut self, source: Source) -> FileId {
        let id = self.next_id();
        Arc::make_mut(&mut self.sources).push(source);
        id
    }

    /// A clone for a child shell, which registers on its own from here.
    pub(crate) fn fork(&self) -> Self {
        Self {
            sources: Arc::clone(&self.sources),
            inherited: self.next_id().0,
        }
    }

    /// Take back what `fork` registered; this one registered nothing meanwhile.
    pub(crate) fn rejoin(&mut self, fork: &Self) {
        self.sources = Arc::clone(&fork.sources);
    }

    /// Whether `id` names the same file in the registry this one was forked
    /// from.
    pub(crate) fn inherits(&self, id: FileId) -> bool {
        id.0 < self.inherited
    }

    /// The [`Source`] `id` resolves to, or `None` for an id this registry
    /// does not hold — [`FileId::DUMMY`] among them, being `u32::MAX` and so
    /// past the end of any registry a session could fill.
    pub fn get(&self, id: FileId) -> Option<&Source> {
        self.sources.get(id.0 as usize)
    }

    /// The files among the registered sources.
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        (self.sources.iter()).filter_map(|source| source.origin().file())
    }

    /// `span` resolved to a script name and line/column; `None` when its
    /// source is not registered here.
    pub fn site(&self, span: Span) -> Option<CallSite> {
        let source = self.get(span.file)?;
        let (line, col) = source.line_col(span.start);
        Some(CallSite {
            script: source.name().clone(),
            line,
            col,
        })
    }

    /// The [`FileId`] the next [`register`](Self::register) will mint, so a
    /// caller can stamp it onto spans before registering the source it names —
    /// sound exactly when nothing else registers in between.
    pub fn next_id(&self) -> FileId {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "FileId is u32; a run registers a handful of sources, far below 2^32"
        )]
        FileId(self.sources.len() as u32)
    }
}

impl Serialize for SourceDb {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.sources.iter().map(|s| (s.origin(), s.text())))
    }
}

impl<'de> Deserialize<'de> for SourceDb {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let pairs = Vec::<(SourceOrigin, Arc<str>)>::deserialize(deserializer)?;
        Ok(Self {
            sources: Arc::new(
                pairs
                    .into_iter()
                    .map(|(origin, text)| Source::new(origin, text))
                    .collect(),
            ),
            inherited: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_leading_bom_is_stripped_before_line_endings_fold() {
        for (written, read) in [
            ("\u{feff}echo hi", "echo hi"),
            ("\u{feff}a\r\nb\rc", "a\nb\nc"),
            ("\u{feff}\u{feff}x", "\u{feff}x"),
            ("echo \u{feff}hi", "echo \u{feff}hi"),
        ] {
            let source = Source::from_text(SourceOrigin::named("t"), written);
            assert_eq!(source.as_str(), read);
        }
    }

    #[test]
    fn source_file_datum_uses_native_path_and_serde_uses_text() {
        let path = PathBuf::from("dir/../λ.ral");
        let file = SourceFile::new(path.clone()).unwrap();
        let data = path.encode();
        assert_eq!(file.clone().encode(), data);
        assert_eq!(SourceFile::decode(&data), Ok(file.clone()));
        let json = serde_json::to_string(&file).unwrap();
        assert_eq!(json, r#""dir/../λ.ral""#);
        assert_eq!(serde_json::from_str::<SourceFile>(&json).unwrap(), file);
    }

    #[test]
    fn a_source_file_path_must_be_utf8() {
        use crate::fact::Projection;
        #[cfg(unix)]
        use {std::ffi::OsString, std::os::unix::ffi::OsStringExt as _};
        #[cfg(windows)]
        use {std::ffi::OsString, std::os::windows::ffi::OsStringExt as _};

        #[cfg(unix)]
        let bad = PathBuf::from(OsString::from_vec(b"s\xffx.ral".to_vec()));
        #[cfg(windows)]
        let bad = PathBuf::from(OsString::from_wide(&[0xd800]));
        let shown = crate::text::quote_native(bad.as_os_str());
        SourceFile::new(bad.clone()).expect_err("not UTF-8");
        let failure =
            SourceOrigin::decode(&crate::data::datum::tag("file", Some(bad.encode()))).unwrap_err();
        assert_eq!(failure.path, [Projection::Payload("file".into())]);
        assert_eq!(*failure.cause, DecodeCause::NonUtf8Path(shown));
    }
}
