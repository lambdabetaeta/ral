//! Path identity: which spellings of a name, a path's or a command's, are
//! one name, and how a rule holds a subject — a position containing another
//! ([`RealPath::contains`]), and an exclusion's evidence matching an access by
//! position or by the identities its walk passed ([`Excluded::matches`]).
//!
//! The firmlink table lives in [`super::canon`], so the matcher and the
//! renderers can never see different aliases.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::{Component, Path};

use icu_casemap::CaseMapper;
use icu_locale_core::LanguageIdentifier;
use icu_normalizer::DecomposingNormalizerBorrowed;
use strum::{IntoStaticStr, VariantArray};

use super::PathRules;
use super::canon::twins;
use super::handle::{EntryName, Excluded, ExclusionEvidence, Listed, RealPath, Step, Trace};
use super::lex::{WINDOWS_EXEC_EXTENSIONS, windows_components};
use super::site::Silent;
use crate::site::site;

/// Which spellings of a name count as one name.  A positive reading is under
/// [`Stored`](Self::Stored), a negative one under [`Collision`](Self::Collision).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Identity {
    /// The name as stored, with Windows heads and separators normalised.
    Stored,
    /// Every name some filesystem takes for the same: `collision_key` per
    /// component.
    Collision,
}

/// How an exclusion matched, in citation order: the least is cited.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum MatchedBy {
    Name,
    FoldedName,
    Identity,
}

/// What a rule is asked about: an access, by its transcript; a listing's
/// record of an entry, for a name shown; a position, for a scope's own
/// subject and a listing entry never seen; everywhere, the universal
/// allowance's own subject.  `Listed` is not `Access`: a call that mints
/// authority takes a `Located`, so a listing's record can reach `admits` and
/// never `judge`.
#[derive(Clone, Copy)]
pub(crate) enum Subject<'a> {
    Access(&'a Trace),
    Listed(&'a Listed<'a>),
    Position(&'a RealPath),
    Everywhere,
}

impl<'a> Subject<'a> {
    /// The position the subject is at; `None` for everywhere, which is none.
    pub(crate) fn position(self) -> Option<Cow<'a, RealPath>> {
        match self {
            Self::Access(trace) => Some(Cow::Borrowed(trace.real())),
            Self::Listed(listed) => Some(Cow::Owned(listed.real())),
            Self::Position(position) => Some(Cow::Borrowed(position)),
            Self::Everywhere => None,
        }
    }

    /// Whether the subject is at `position` or beneath it, names as stored:
    /// the positive reading, never true of everywhere.
    pub(crate) fn beneath(self, position: &RealPath) -> bool {
        self.position().is_some_and(|at| position.contains(&at))
    }
}

/// How far an exclusion reaches: the subject at or beneath it (fs, an exec
/// directory), or exactly it (an exec file).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Depth {
    Within,
    Exact,
}

impl RealPath {
    /// Whether `other` is this position or lies beneath it, component by
    /// component, names as stored: the positive reading.
    pub fn contains(&self, other: &Self) -> bool {
        path_within(other.as_path(), self.as_path(), Identity::Stored)
    }

    /// The same under `collision_key`, every spelling some filesystem takes
    /// for one name: the negative reading by position alone, for a refusal
    /// that must catch every spelling of a protected place and holds nothing.
    pub fn contains_folded(&self, other: &Self) -> bool {
        path_within(other.as_path(), self.as_path(), Identity::Collision)
    }

    /// Whether `self` and `other` name the same position under
    /// `collision_key`, component by component.
    pub fn same_folded(&self, other: &Self) -> bool {
        self.contains_folded(other) && other.contains_folded(self)
    }

    /// Whether the path prefixes rooted here and at `other` intersect under `collision_key`.
    pub fn overlaps_folded(&self, other: &Self) -> bool {
        self.contains_folded(other) || other.contains_folded(self)
    }

    /// The names of this position past `root`, for a key or a shown name;
    /// `None` where `root` does not contain it.
    ///
    /// Read off the first spelling pair that `contains` accepts, so a
    /// firmlink twin's names are as spelled.
    pub fn relative_to(&self, root: &Self) -> Option<Vec<EntryName>> {
        let qs = twins(root.as_path());
        let (p, q) = twins(self.as_path()).find_map(|p| {
            let q = qs.clone().find(|q| within_one(&p, q, Identity::Stored))?;
            Some((p, q))
        })?;
        let (own, base) = (normal_names(&p), normal_names(&q));
        own.get(base.len()..)?
            .iter()
            .map(|n| EntryName::parse(n).ok())
            .collect()
    }

    /// How this exclusion holds `path`, if it does: `Name` as stored,
    /// `FoldedName` only under another spelling of a name.  `Within` holds
    /// this position and everything beneath it, `Exact` this position alone.
    fn matched_by(&self, path: &Path, depth: Depth) -> Option<MatchedBy> {
        let matches = |identity| {
            path_within(path, self.as_path(), identity)
                && (depth == Depth::Within || path_within(self.as_path(), path, identity))
        };
        if matches(Identity::Stored) {
            Some(MatchedBy::Name)
        } else {
            matches(Identity::Collision).then_some(MatchedBy::FoldedName)
        }
    }
}

/// Names after the `at`th object (root = 0), optionally ending in a listed entry.
fn names_after<'a>(
    trace: &'a Trace,
    at: usize,
    listed: Option<&'a EntryName>,
) -> (usize, impl Iterator<Item = &'a EntryName>) {
    let steps = trace.steps();
    let tail = trace.tail();
    let len = steps.len() + tail.len() + usize::from(listed.is_some()) - at;
    let names = steps
        .iter()
        .map(Step::name)
        .chain(tail)
        .chain(listed)
        .skip(at);
    (len, names)
}

/// Whether `rule`'s names are a prefix of `access`'s under `collision_key`
/// (the whole of them under `Exact`).
fn names_fit<'a>(
    (rule_len, rule): (usize, impl Iterator<Item = &'a EntryName>),
    (access_len, access): (usize, impl Iterator<Item = &'a EntryName>),
    depth: Depth,
) -> bool {
    fn key(name: &EntryName) -> Cow<'_, [u8]> {
        encoded_collision_key(name.as_os_str().as_encoded_bytes())
    }
    let long_enough = match depth {
        Depth::Within => rule_len <= access_len,
        Depth::Exact => rule_len == access_len,
    };
    long_enough && rule.zip(access).all(|(r, a)| key(r) == key(a))
}

impl ExclusionEvidence {
    /// A position match takes precedence over an identity match. For
    /// each step `k` of the rule and each object `j` the access passed (the
    /// root counted) with the same identity, the rule's names past `k` fit
    /// the access's past `j`.  The rule's root is never matched: every walk
    /// shares it, and a match there is the position.
    fn matches(&self, subject: Subject<'_>, depth: Depth) -> Option<MatchedBy> {
        let position = subject.position()?;
        let by_position = self.trace().real().matched_by(position.as_path(), depth);
        by_position.or_else(|| {
            let (access, listed) = match subject {
                Subject::Access(trace) => (trace, None),
                Subject::Listed(entry) => (entry.parent(), Some(entry)),
                Subject::Position(_) | Subject::Everywhere => return None,
            };
            let access_ids = std::iter::once(access.root_id())
                .chain(access.steps().iter().map(Step::id))
                .chain(listed.map(Listed::id));
            let rule = self.trace();
            let reaches = rule.steps().iter().enumerate().any(|(k, step)| {
                access_ids.clone().enumerate().any(|(j, id)| {
                    step.id() == id
                        && names_fit(
                            names_after(rule, k + 1, None),
                            names_after(access, j, listed.map(Listed::name)),
                            depth,
                        )
                })
            });
            reaches.then_some(MatchedBy::Identity)
        })
    }
}

impl Excluded {
    /// The least [`MatchedBy`] across the exclusion's evidence.
    /// `Within`: the subject at or beneath
    /// the rule; `Exact`: the rule's position itself, or the identity reading
    /// with the rule's remaining names matching the whole rest of the
    /// subject's.  A `Position` is read positionally alone; `Everywhere` is
    /// excluded by nothing.
    pub(crate) fn matches(&self, subject: Subject<'_>, depth: Depth) -> Option<MatchedBy> {
        self.evidence()
            .filter_map(|evidence| evidence.matches(subject, depth))
            .min()
    }
}

/// The name a filesystem may take `name` for: compatibility caseless
/// matching (Unicode D147) of the uppercase image of its compatibility
/// decomposition.  A name that is not UTF-8 is its own key; no filesystem
/// folds one.
///
/// Coarser than or equal to every identity in play (case-insensitive APFS
/// and Seatbelt, NTFS `$UpCase`, Linux casefold, ZFS under every
/// `casesensitivity` and `normalization`) and so fail-closed where a volume
/// is finer.  NFKD comes first: `𝚤` decomposes to ı, which ZFS upcases to I,
/// yet has no uppercase of its own.
///
/// Used by the macOS host's stored-name rule alone, to narrow a directory's
/// entries to the spellings the name asked may be; a lookup, not the key,
/// decides which of them reaches the object.
#[cfg(any(target_os = "macos", test))]
pub(super) fn collision_key(name: &OsStr) -> Cow<'_, OsStr> {
    let Some(s) = site!(Silent::CollisionKey, name => to_str()) else {
        return Cow::Borrowed(name);
    };
    match collision_fold(s) {
        Cow::Borrowed(_) => Cow::Borrowed(name),
        Cow::Owned(folded) => Cow::Owned(folded.into()),
    }
}

/// `collision_key` of a name as its host encodes it
/// ([`OsStr::as_encoded_bytes`]): a name that is not UTF-8 is its own key
/// here too, byte for byte, so no two such names merge as their
/// replacement-character decodings would.
fn encoded_collision_key(name: &[u8]) -> Cow<'_, [u8]> {
    match std::str::from_utf8(name).map(collision_fold) {
        Ok(Cow::Owned(folded)) => Cow::Owned(folded.into_bytes()),
        Ok(Cow::Borrowed(_)) | Err(_) => Cow::Borrowed(name),
    }
}

/// `collision_key` of a name that is UTF-8.
fn collision_fold(s: &str) -> Cow<'_, str> {
    if s.is_ascii() {
        return if s.as_bytes().iter().any(u8::is_ascii_uppercase) {
            Cow::Owned(s.to_ascii_lowercase())
        } else {
            Cow::Borrowed(s)
        };
    }
    let nfd = DecomposingNormalizerBorrowed::new_nfd();
    let nfkd = DecomposingNormalizerBorrowed::new_nfkd();
    let case = CaseMapper::new();
    let upper = case
        .uppercase_to_string(&nfkd.normalize(s), &LanguageIdentifier::UNKNOWN)
        .into_owned();
    let once = nfkd
        .normalize(&case.fold_string(&nfd.normalize(&upper)))
        .into_owned();
    Cow::Owned(nfkd.normalize(&case.fold_string(&once)).into_owned())
}

/// A command name as a deny holds it: the host's name for it, under every
/// spelling some filesystem takes for that.
pub(crate) fn command_name_key(name: &str) -> String {
    let key = name_key_on(name, PathRules::HOST);
    match collision_fold(&key) {
        Cow::Borrowed(_) => key.into_owned(),
        Cow::Owned(folded) => folded,
    }
}

/// Off Windows the name itself; on Windows ASCII lower-case, a trailing
/// executable extension stripped.
fn name_key_on(name: &str, rules: PathRules) -> Cow<'_, str> {
    if rules == PathRules::Posix {
        return Cow::Borrowed(name);
    }
    let lower = name.to_ascii_lowercase();
    match lower.rsplit_once('.') {
        Some((stem, ext)) if WINDOWS_EXEC_EXTENSIONS.contains(&ext) => Cow::Owned(stem.to_string()),
        _ => Cow::Owned(lower),
    }
}

/// The names of `p`, without a head or a root: a verbatim UNC head carries a
/// root that a plain one lacks.
fn normal_names(p: &Path) -> Vec<&OsStr> {
    site!(Silent::NormalNames, p => components())
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n),
            _ => None,
        })
        .collect()
}

/// True iff some alias of `path` starts with some alias of `prefix`: `path`
/// lies inside `prefix` modulo firmlinks and `identity`, on Windows with
/// heads and separators normalised under either.
///
/// Every authority judgment, fs and exec, decides containment through it.
///
/// Private to `crate::path`: the kernel is form-blind, and under which
/// identity a containment question is asked is settled by the methods beside
/// it — [`RealPath::contains`] and [`contains_folded`](RealPath::contains_folded)
/// for positions, [`Excluded::matches`] for exclusions, and
/// `Rendered::holds_position` for kernel names — and never by a caller holding
/// two bare paths.
pub(super) fn path_within(path: &Path, prefix: &Path, identity: Identity) -> bool {
    let qs = twins(prefix);
    twins(path).any(|p| qs.clone().any(|q| within_one(&p, &q, identity)))
}

/// `p` starts with `q` under `identity`, spellings taken as given: no alias
/// of either is tried.
///
/// Every arm compares names as the host encodes them, never their
/// `to_string_lossy` forms: two distinct names that are not Unicode (bytes
/// off Windows, an unpaired surrogate on it) can decode to one
/// replacement-character string, and the matcher would call them one.
fn within_one(p: &Path, q: &Path, identity: Identity) -> bool {
    let rules = PathRules::HOST;
    match identity {
        Identity::Stored if rules == PathRules::Windows => components_start_with(
            windows_stored_components(p.as_os_str()),
            windows_stored_components(q.as_os_str()),
            |p, q| p == q,
        ),
        Identity::Stored => site!(Silent::ContainmentPrefix, p => starts_with(q)),
        Identity::Collision => starts_with_collision(p, q, rules),
    }
}

/// [`path_within`] on strings, names as stored, for the renderers that hold the
/// kernel's names.
#[cfg(target_os = "linux")]
pub(super) fn path_within_str(path: &str, prefix: &str) -> bool {
    path_within(
        site!(Silent::ContainmentStr, Path::new(path)),
        site!(Silent::ContainmentStr, Path::new(prefix)),
        Identity::Stored,
    )
}

/// Component-wise prefix test under `collision_key`: split as
/// [`starts_with_identity`] splits under Windows rules, by
/// [`Path::components`] otherwise, then compared key by key, so no fold
/// crosses a component boundary (`/w/secretsx` is not within `/w/Secrets`).
fn starts_with_collision(path: &Path, prefix: &Path, rules: PathRules) -> bool {
    let same_key = |p: &[u8], q: &[u8]| encoded_collision_key(p) == encoded_collision_key(q);
    match rules {
        PathRules::Windows => components_start_with(
            windows_components(path.as_os_str().as_encoded_bytes()),
            windows_components(prefix.as_os_str().as_encoded_bytes()),
            same_key,
        ),
        PathRules::Posix => components_start_with(
            site!(Silent::CollisionComponents, path => components()),
            site!(Silent::CollisionComponents, prefix => components()),
            |p, q| {
                same_key(
                    p.as_os_str().as_encoded_bytes(),
                    q.as_os_str().as_encoded_bytes(),
                )
            },
        ),
    }
}

fn components_start_with<T>(
    mut path: impl Iterator<Item = T>,
    mut prefix: impl Iterator<Item = T>,
    same: impl Fn(T, T) -> bool,
) -> bool {
    prefix.all(|q| path.next().is_some_and(|p| same(p, q)))
}

/// Component-wise prefix test: byte-exact under POSIX rules (via
/// [`Path::starts_with`], so `/tmp` never matches `/tmpx`), and under Windows
/// rules by Windows path identity: `/` ≡ `\`, ASCII-case-insensitive
/// components, a `\\?\`-verbatim prefix equivalent to its plain spelling.
/// The ASCII-only comparison can miss non-ASCII NTFS equivalences.
///
/// Display only, for abbreviating home to `~`. Grant containment uses
/// [`path_within`]: allowances compare stored names; exclusions compare
/// collision keys.
pub(crate) fn starts_with_identity(path: &str, prefix: &str, rules: PathRules) -> bool {
    if rules == PathRules::Posix {
        let (path, prefix) = (
            site!(Silent::PosixIdentity, Path::new(path)),
            site!(Silent::PosixIdentity, Path::new(prefix)),
        );
        return site!(Silent::PosixIdentity, path => starts_with(prefix));
    }
    components_start_with(
        windows_components(path.as_bytes()),
        windows_components(prefix.as_bytes()),
        <[u8]>::eq_ignore_ascii_case,
    )
}

/// A native path as one key under which every spelling some filesystem may
/// take for the same object collides: split as
/// [`windows_components`] splits, each component through
/// `collision_key`.  For a caller that must name a kernel object by a path
/// and errs safe by merging, never by splitting: a lock.
///
/// Coarser than NTFS, which upcases each UTF-16 unit by its volume's
/// `$UpCase` table, one simple (single-character) uppercase mapping per
/// unit: every pair of names that table equates shares a compatibility
/// caseless key, so two spellings of one NTFS name never part.  The excess,
/// `ß` with `SS` or `ﬁ` with `fi`, merges names NTFS keeps apart, which a
/// lock pays for in a wait.  Not for a witness or a capability, which would
/// fail open by merging.
///
/// Defined on absolute paths alone: the key keeps no root separators, so a
/// relative `srv\sh\x` keys as `\\srv\sh\x` does, and `x` as `\x`.
///
/// Bytes in the host's encoding ([`OsStr::as_encoded_bytes`]), not a
/// `String`: a component that is not Unicode keys as itself, so two such
/// names never merge through a replacement character.
#[cfg(any(windows, test))]
pub(crate) fn windows_collision_key(p: &OsStr) -> Vec<u8> {
    windows_components(p.as_encoded_bytes())
        .map(encoded_collision_key)
        .collect::<Vec<_>>()
        .join(&b'\\')
}

/// Canonical names keep their case; a drive letter is not a directory entry.
///
/// Each component in the host's encoding ([`OsStr::as_encoded_bytes`]), so
/// the identity is lossless: a name holding an unpaired surrogate is not the
/// name holding U+FFFD that its lossy decoding would be.
pub(crate) fn windows_stored_components(p: &OsStr) -> impl Iterator<Item = Cow<'_, [u8]>> {
    windows_components(p.as_encoded_bytes())
        .enumerate()
        .map(|(i, part)| {
            if i == 0 && part.ends_with(b":") && part.iter().any(u8::is_ascii_uppercase) {
                Cow::Owned(part.to_ascii_lowercase())
            } else {
                Cow::Borrowed(part)
            }
        })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn os(s: &str) -> &OsStr {
        OsStr::new(s)
    }

    /// Every comparison and key, of `raw` and of `lossy`, a name that is not
    /// Unicode and the replacement-character spelling it decodes to: none
    /// may call them one.
    fn assert_lossless(raw: &Path, lossy: &Path) {
        assert_eq!(
            raw.to_string_lossy(),
            lossy.to_string_lossy(),
            "the two must decode alike, or this proves nothing"
        );
        for identity in [Identity::Stored, Identity::Collision] {
            assert!(!path_within(raw, lossy, identity), "{identity:?}");
            assert!(!path_within(lossy, raw, identity), "{identity:?}");
        }
        for (p, q) in [(raw, lossy), (lossy, raw)] {
            assert!(!starts_with_collision(p, q, PathRules::Windows));
            assert!(!starts_with_collision(p, q, PathRules::Posix));
        }
        assert!(
            !windows_stored_components(raw.as_os_str())
                .eq(windows_stored_components(lossy.as_os_str()))
        );
        assert_ne!(
            windows_collision_key(raw.as_os_str()),
            windows_collision_key(lossy.as_os_str())
        );
    }

    /// A byte that is not UTF-8 is not U+FFFD, under either identity and
    /// either split.
    #[cfg(unix)]
    #[test]
    fn a_non_utf8_byte_is_not_its_replacement_character() {
        use std::os::unix::ffi::OsStrExt;
        assert_lossless(
            Path::new(OsStr::from_bytes(b"/opt/\xFFsecret")),
            Path::new("/opt/\u{FFFD}secret"),
        );
    }

    /// An unpaired surrogate is not U+FFFD, under either identity and
    /// either split.
    #[cfg(windows)]
    #[test]
    fn an_unpaired_surrogate_is_not_its_replacement_character() {
        use std::os::windows::ffi::OsStringExt;
        let wide: Vec<u16> = r"C:\opt\"
            .encode_utf16()
            .chain([0xD800])
            .chain("secret".encode_utf16())
            .collect();
        assert_lossless(
            &PathBuf::from(std::ffi::OsString::from_wide(&wide)),
            Path::new("C:\\opt\\\u{FFFD}secret"),
        );
    }

    #[test]
    fn spellings_of_one_windows_path_share_a_collision_key() {
        let key = windows_collision_key(os(r"C:\Tmp\Foo"));
        for spelling in [r"c:\tmp\foo", r"\\?\C:\TMP\foo", "c:/tmp/foo/"] {
            assert_eq!(windows_collision_key(os(spelling)), key, "{spelling}");
        }
        assert_eq!(
            windows_collision_key(os(r"\\?\UNC\Srv\Sh\x")),
            windows_collision_key(os(r"\\srv\sh\X"))
        );
        assert_ne!(
            windows_collision_key(os(r"C:\tmp\foo")),
            windows_collision_key(os(r"C:\tmp\fo"))
        );
    }

    /// NTFS upcases beyond ASCII, so a lock keyed by a path must too: the
    /// two spellings below are one NTFS name.
    #[test]
    fn a_collision_key_folds_beyond_ascii() {
        for (a, b) in [
            (r"C:\Ä\state", r"C:\ä\state"),
            (r"C:\Σ\x", r"C:\σ\x"),
            (r"C:\work\ÉCLAIR", r"c:\WORK\éclair"),
        ] {
            assert_eq!(
                windows_collision_key(os(a)),
                windows_collision_key(os(b)),
                "{a} {b}"
            );
        }
    }

    #[test]
    fn path_within_is_component_wise_modulo_aliases() {
        let rows = [
            ("/a/b", "/a/b", true),
            ("/a/b/c", "/a/b", true),
            ("/a/b", "/a/c", false),
            ("/a", "/a/b", false),
            ("/tmpx", "/tmp", false),
            #[cfg(target_os = "macos")]
            ("/tmp/foo", "/private/tmp", true),
            #[cfg(target_os = "macos")]
            ("/private/tmp/foo", "/tmp", true),
        ];
        for (path, dir, want) in rows {
            assert_eq!(
                path_within(Path::new(path), Path::new(dir), Identity::Stored),
                want,
                "{path} within {dir}"
            );
        }
    }

    /// Security regression: two distinct non-UTF-8 byte sequences can decode
    /// to the same U+FFFD-substituted string, so comparing lossy forms would
    /// let an unrelated path match a grant prefix.
    #[cfg(unix)]
    #[test]
    fn path_within_does_not_collide_distinct_non_utf8_paths() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        // `/opt` (unlike `/tmp`, `/var`, `/etc`) is no firmlink source, so
        // these never reach `twins`: what is under test is
        // `path_within`'s comparison, not the aliasing.
        let prefix_bytes: &[u8] = b"/opt/\xFFsecret";
        let candidate_bytes: &[u8] = b"/opt/\xFEsecret";
        // Sanity: the two invalid bytes really do lossy-collide, or this
        // test proves nothing.
        assert_eq!(
            Path::new(OsStr::from_bytes(prefix_bytes)).to_string_lossy(),
            Path::new(OsStr::from_bytes(candidate_bytes)).to_string_lossy(),
        );

        let prefix = Path::new(OsStr::from_bytes(prefix_bytes));
        let candidate_path = PathBuf::from(OsStr::from_bytes(candidate_bytes)).join("file");
        assert!(
            !path_within(&candidate_path, prefix, Identity::Stored),
            "distinct non-UTF-8 paths must not collide via lossy string comparison"
        );
    }

    #[test]
    fn only_lowercase_ascii_takes_the_borrowed_fold_path() {
        assert!(matches!(collision_fold("secret-1"), Cow::Borrowed(_)));
        assert!(matches!(collision_fold("Secret-1"), Cow::Owned(_)));
        assert_eq!(collision_fold("𝚤"), "i");
    }

    /// The key merges every pair some filesystem merges, and nothing
    /// finer.
    #[test]
    fn collision_key_merges_what_some_filesystem_merges() {
        let key = |s: &str| collision_key(OsStr::new(s)).into_owned();
        for (a, b) in [
            ("Secrets", "secrets"),
            ("caf\u{e9}", "cafe\u{301}"),
            ("stra\u{df}e", "strasse"),
            ("\u{df}", "\u{1e9e}"),
            ("\u{fb01}le", "file"),
            ("\u{212a}ey", "key"),
            ("\u{3c3}", "\u{3c2}"),
            ("\u{130}", "i\u{307}"),
            ("f\u{131}le", "FILE"),
            ("\u{1d6a4}", "\u{131}"),
            ("\u{ff21}", "a"),
        ] {
            assert_eq!(key(a), key(b), "{a:?} and {b:?} must collide");
        }
        for (a, b) in [("abc", "abd"), ("secret", "secrets")] {
            assert_ne!(key(a), key(b), "{a:?} and {b:?} must stay distinct");
        }
    }

    /// No filesystem folds a name that is not UTF-8, so the key is the
    /// name, byte for byte.
    #[cfg(unix)]
    #[test]
    fn collision_key_leaves_a_non_utf8_name_its_own() {
        use std::os::unix::ffi::OsStrExt;
        let (ff, fe) = (OsStr::from_bytes(b"\xFF"), OsStr::from_bytes(b"\xFE"));
        assert_eq!(collision_key(ff), ff);
        assert_ne!(collision_key(ff), collision_key(fe));
    }

    /// A deny's relation folds within a component and never across one;
    /// an allow's does not fold at all.
    #[test]
    fn collision_folds_components_and_stored_does_not() {
        let within = |p: &str, q: &str, identity| path_within(Path::new(p), Path::new(q), identity);
        assert!(within("/w/secrets/t", "/w/Secrets", Identity::Collision));
        assert!(within("/w/SECRETS", "/w/Secrets", Identity::Collision));
        assert!(!within("/w/secretsx", "/w/Secrets", Identity::Collision));
        assert!(!within("/w", "/w/Secrets", Identity::Collision));
        assert!(!within("/w/other/t", "/w/Secrets", Identity::Collision));
        assert!(!within("/w/secrets/t", "/w/Secrets", Identity::Stored));
    }

    #[test]
    fn folded_prefixes_intersect_when_equal_or_nested_in_either_direction() {
        let p = |parts: &[&str]| {
            let base = if cfg!(windows) { r"C:\w" } else { "/w" };
            let sep = std::path::MAIN_SEPARATOR_STR;
            RealPath::unwalked_for_test(&format!("{base}{sep}{}", parts.join(sep)))
        };
        assert!(p(&["caf\u{e9}"]).same_folded(&p(&["cafe\u{301}"])));
        let out = p(&["Out"]);
        for (other, same, overlap) in [
            (p(&["out"]), true, true),
            (p(&["out", "sub"]), false, true),
            (p(&["outside"]), false, false),
        ] {
            assert_eq!(out.same_folded(&other), same);
            assert_eq!(out.overlaps_folded(&other), overlap);
            assert_eq!(other.overlaps_folded(&out), overlap);
        }
    }

    /// The Windows split, pinned on every host: heads and
    /// separators fold as [`starts_with_identity`] folds them, and non-ASCII
    /// case, which the stored identity misses, collides.
    #[test]
    fn windows_collision_folds_non_ascii_case() {
        let within = |p: &str, q: &str| {
            starts_with_collision(Path::new(p), Path::new(q), PathRules::Windows)
        };
        assert!(within(r"\\?\C:\w\éclair\x", "c:/W/ÉCLAIR"));
        assert!(!within(r"C:\w\eclair", r"C:\w\Éclair"));
        assert!(!starts_with_identity(
            r"C:\w\éclair",
            r"C:\w\Éclair",
            PathRules::Windows
        ));
    }

    const W: PathRules = PathRules::Windows;

    #[test]
    fn windows_stored_names_distinguish_case_except_in_the_drive() {
        assert!(
            windows_stored_components(os(r"\\?\C:\Work\file"))
                .eq(windows_stored_components(os("c:/Work/file")))
        );
        assert!(
            !windows_stored_components(os(r"C:\Work"))
                .eq(windows_stored_components(os(r"C:\work")))
        );
    }

    /// `(path, prefix, rules, expected)`.  The forward-slash verbatim rows
    /// matter: a `//?/`-spelled access must not bypass a `\\?\`- or
    /// plain-spelled deny, so `/` and `\` are interchangeable throughout; a
    /// `UNC` head folds only after a verbatim prefix.
    #[test]
    fn starts_with_identity_table() {
        const P: PathRules = PathRules::Posix;
        let rows = [
            (r"C:\WORK\sub", r"c:\work", W, true),
            (r"c:\Work\Sub", r"C:\WORK", W, true),
            (r"c:/work/sub", r"C:\work", W, true),
            (r"C:\work\sub", "c:/work", W, true),
            (r"\\?\C:\work\sub", r"C:\work", W, true),
            (r"C:\work\sub", r"\\?\C:\work", W, true),
            (r"\\?\C:\work\sub", r"\\?\c:\WORK", W, true),
            (r"\\?\UNC\server\share\sub", r"\\server\share", W, true),
            (r"//?/C:/work/sub", r"C:\work", W, true),
            (r"C:\work\sub", "//?/c:/work", W, true),
            (r"//?/C:/work/sub", r"\\?\c:\WORK", W, true),
            (r"//?\C:\work/sub", r"C:\work", W, true),
            ("//?/UNC/server/share/sub", r"\\server\share", W, true),
            (r"\\?\unc\srv\sh\x", r"\\srv\sh", W, true),
            (r"UNC\srv\x", r"\\srv", W, false),
            (r"C:\workshop", r"C:\work", W, false),
            (r"D:\work\sub", r"C:\work", W, false),
            (r"C:\WORK", r"C:\work", P, false),
        ];
        for (path, prefix, rules, want) in rows {
            assert_eq!(
                starts_with_identity(path, prefix, rules),
                want,
                "{path} under {prefix} ({rules:?})"
            );
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn relative(position: &str, root: &str) -> Option<Vec<String>> {
        let names = RealPath::unwalked_for_test(position)
            .relative_to(&RealPath::unwalked_for_test(root))?;
        Some(
            names
                .iter()
                .map(|n| n.as_os_str().to_string_lossy().into_owned())
                .collect(),
        )
    }

    /// Roots compare under the stored identity, not as raw paths: a verbatim
    /// head, a drive's case and a UNC head's spelling are one root.
    #[cfg(windows)]
    #[test]
    fn relative_to_compares_roots_under_the_stored_identity() {
        assert_eq!(
            relative(r"\\?\C:\Users\Alice\.ssh", r"C:\Users\Alice"),
            Some(vec![".ssh".into()])
        );
        assert_eq!(relative(r"c:\x\y", r"C:\x"), Some(vec!["y".into()]));
        assert_eq!(
            relative(r"\\?\UNC\srv\sh\x", r"\\srv\sh\"),
            Some(vec!["x".into()])
        );
        assert_eq!(relative(r"C:\x", r"D:\"), None);
        assert_eq!(relative(r"C:\x", r"C:\x"), Some(vec![]));
    }

    /// A position under one spelling of a `canon::FIRMLINKS` pair reads past
    /// the root's other spelling, by the names it was given.
    #[cfg(target_os = "macos")]
    #[test]
    fn relative_to_reads_a_firmlink_twin() {
        assert_eq!(
            relative("/private/tmp/x/y", "/tmp/x"),
            Some(vec!["y".into()])
        );
        assert_eq!(
            relative("/tmp/x/y", "/private/tmp/x"),
            Some(vec!["y".into()])
        );
    }

    #[test]
    fn windows_name_key_folds_case_and_strips_an_executable_extension() {
        for name in [
            "git", "GIT", "git.exe", "Git.EXE", "git.cmd", "git.com", "git.bat",
        ] {
            assert_eq!(name_key_on(name, PathRules::Windows), "git", "{name}");
        }
        assert_eq!(name_key_on("git.tool", PathRules::Windows), "git.tool");
        assert_eq!(name_key_on("gitk.exe", PathRules::Windows), "gitk");
    }

    /// A deny holds a command name under every spelling, as it holds a path.
    #[test]
    fn the_command_name_key_folds_case_and_normalisation() {
        assert_eq!(command_name_key("SH"), command_name_key("sh"));
        assert_eq!(
            command_name_key("caf\u{e9}"),
            command_name_key("cafe\u{301}")
        );
        assert_ne!(command_name_key("shx"), command_name_key("sh"));
    }
}
