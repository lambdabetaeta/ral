//! Paths in the host or guest filesystem namespace. [`GuestPath`] follows
//! POSIX rules even on a Windows host; [`EnginePath`] records the namespace
//! of a path passed to an engine.

use super::PathRules;
use super::lex::{Rerooting, absolute_under, join_under};
use super::site::Silent;
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::DecodeFailure;
use crate::site::site;
use crate::variant;
use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

/// A path inside a Posix guest: `/`-separated, and held as the string the
/// guest spells it, since the host has no type for another machine's paths.
///
/// A convention (`/tmp`) is a `const` built [`from_static`](Self::from_static);
/// a path a machine reports is taken [`new`](Self::new); either grows by
/// [`join`](Self::join).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GuestPath(Cow<'static, str>);

impl GuestPath {
    /// The guest path `path` spells.
    #[must_use]
    pub const fn from_static(path: &'static str) -> Self {
        Self(Cow::Borrowed(path))
    }

    /// The guest path `path` spells.
    #[must_use]
    pub fn new(path: String) -> Self {
        Self(Cow::Owned(path))
    }

    /// The path as the guest spells it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the path is absolute by the guest's rule — a leading `/` —
    /// and not the host's, under which, on Windows, `/work` is not.
    #[must_use]
    pub fn is_absolute(&self) -> bool {
        absolute_under(self.as_str(), PathRules::Posix)
    }

    /// [`join_slash`](super::lex::join_slash) in the guest's namespace: `sub`
    /// joined onto this path under Posix rules, whatever the host
    /// ([`join_under`]).
    ///
    /// Empty components from leading, repeated or trailing `/` are ignored.
    #[must_use]
    pub fn join(&self, sub: &'static str) -> Self {
        let joined = join_under(&self.0, sub, PathRules::Posix)
            .unwrap_or_else(|Rerooting| unreachable!("Posix rules re-root no join"));
        Self(Cow::Owned(joined))
    }
}

impl Datum for GuestPath {
    fn encode(self) -> FOValue {
        self.0.into_owned().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        String::decode(v).map(Self::new)
    }
}

/// As the guest spells it: a guest path is already `/`-separated, which is
/// how ral shows every path.
impl fmt::Display for GuestPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A path on the machine an engine runs on, named by the front-end that
/// attaches it, in the namespace the front-end can name it in.
///
/// An engine that shares the front-end's computer — in its process, or a
/// child of it — is told a [`Host`](Self::Host) path; one inside a guest is
/// told a [`Guest`](Self::Guest) path, which the front-end has no `PathBuf`
/// for.  Either way it is the engine's own namespace, so the engine reads both
/// as [`native`](Self::native).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnginePath {
    /// A path on the front-end's own computer, which the engine shares.
    Host(PathBuf),
    /// A path inside the guest the engine runs in.
    Guest(GuestPath),
}

variant!(EnginePath { Host(PathBuf): "host", Guest(GuestPath): "guest" });

impl EnginePath {
    /// The path as the engine's operating system names it.
    ///
    /// Engine-side only: a [`Guest`](Self::Guest) path is native to the
    /// guest whose engine reads it, and to no front-end.
    pub(crate) fn native(&self) -> &Path {
        match self {
            Self::Host(path) => path,
            Self::Guest(path) => site!(Silent::GuestNative, Path::new(path.as_str())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GuestPath;

    #[test]
    fn a_guest_join_is_slash_separated_on_every_host() {
        let tmp = GuestPath::from_static("/tmp");
        assert_eq!(tmp.join("pip").as_str(), "/tmp/pip");
        assert_eq!(tmp.join("/a//b/").as_str(), "/tmp/a/b");
        assert_eq!(GuestPath::from_static("/").join("work").as_str(), "/work");
        // A drive is a name to the guest, whatever the host reads it as.
        assert_eq!(tmp.join("C:/x").as_str(), "/tmp/C:/x");
    }

    #[test]
    fn a_guest_path_is_absolute_by_the_guests_rule() {
        assert!(GuestPath::from_static("/work").is_absolute());
        assert!(!GuestPath::from_static(r"C:\work").is_absolute());
        assert!(!GuestPath::from_static("work").is_absolute());
    }
}
