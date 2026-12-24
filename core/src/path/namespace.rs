//! Paths in this computer's file system or another machine's. [`FarPath`] follows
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

/// A path on another machine, a guest's or a place's: `/`-separated, and held as that
/// machine spells it. It is shown here, and opened only there.
///
/// A convention (`/tmp`) is a `const` built [`from_static`](Self::from_static);
/// a path a machine reports is taken [`new`](Self::new); either grows by
/// [`join`](Self::join).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FarPath(Cow<'static, str>);

impl FarPath {
    /// The far path `path` spells.
    #[must_use]
    pub const fn from_static(path: &'static str) -> Self {
        Self(Cow::Borrowed(path))
    }

    /// The far path `path` spells.
    #[must_use]
    pub fn new(path: String) -> Self {
        Self(Cow::Owned(path))
    }

    /// The path as its machine spells it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the path is absolute by its machine's rule — a leading `/` —
    /// and not the host's, under which, on Windows, `/work` is not.
    #[must_use]
    pub fn is_absolute(&self) -> bool {
        absolute_under(self.as_str(), PathRules::Posix)
    }

    /// [`join_slash`](super::lex::join_slash) in the far namespace: `sub`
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

impl Datum for FarPath {
    fn encode(self) -> FOValue {
        self.0.into_owned().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        String::decode(v).map(Self::new)
    }
}

/// As its machine spells it: already `/`-separated, which is how ral shows
/// every path.
impl fmt::Display for FarPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A path on the machine an engine runs on, named by the front-end that
/// attaches it, in the namespace the front-end can name it in.
///
/// An engine that shares the front-end's computer — in its process, or a
/// child of it — is told a [`Host`](Self::Host) path; one on another machine is
/// told a [`Far`](Self::Far) path, which the front-end has no `PathBuf`
/// for.  Either way it is the engine's own namespace, so the engine reads both
/// as [`native`](Self::native).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnginePath {
    /// A path on the front-end's own computer, which the engine shares.
    Host(PathBuf),
    /// A path on the other machine the engine runs on.
    Far(FarPath),
}

variant!(EnginePath { Host(PathBuf): "host", Far(FarPath): "far" });

impl EnginePath {
    /// The path as the engine's operating system names it.
    ///
    /// Engine-side only: a [`Far`](Self::Far) path is native to the
    /// machine whose engine reads it, and to no front-end.
    pub(crate) fn native(&self) -> &Path {
        match self {
            Self::Host(path) => path,
            Self::Far(path) => site!(Silent::FarNative, Path::new(path.as_str())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FarPath;

    #[test]
    fn a_far_join_is_slash_separated_on_every_host() {
        let tmp = FarPath::from_static("/tmp");
        assert_eq!(tmp.join("pip").as_str(), "/tmp/pip");
        assert_eq!(tmp.join("/a//b/").as_str(), "/tmp/a/b");
        assert_eq!(FarPath::from_static("/").join("work").as_str(), "/work");
        // A drive is a name there, whatever the host reads it as.
        assert_eq!(tmp.join("C:/x").as_str(), "/tmp/C:/x");
    }

    #[test]
    fn a_far_path_is_absolute_by_its_machines_rule() {
        assert!(FarPath::from_static("/work").is_absolute());
        assert!(!FarPath::from_static(r"C:\work").is_absolute());
        assert!(!FarPath::from_static("work").is_absolute());
    }
}
