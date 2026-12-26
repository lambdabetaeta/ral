//! XDG base directories. Linux defaults apply on every platform, and only
//! absolute `XDG_*_HOME` overrides are accepted.
//!
//! [`crate::host::xdg`] reads the process environment. Runtime path expansion
//! and grant resolution read through an [`EnvVars`](crate::environ::EnvVars)
//! overlay.

use super::lex::{fold_dots, is_absolute, join_slash};
use crate::data::datum::Datum;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use strum::{EnumString, IntoStaticStr, VariantArray};

/// An XDG basedir role.  `Bin` is outside the spec, but `XDG_BIN_HOME` is
/// conventional enough that we honour it identically.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    EnumString,
    serde::Serialize,
    serde::Deserialize,
    Datum,
    IntoStaticStr,
    VariantArray,
)]
#[strum(serialize_all = "kebab-case")]
pub enum XdgKind {
    Config,
    Data,
    Cache,
    State,
    Bin,
}

impl XdgKind {
    /// The env var that overrides this kind's default.
    pub fn env_var(self) -> &'static str {
        match self {
            Self::Config => "XDG_CONFIG_HOME",
            Self::Data => "XDG_DATA_HOME",
            Self::Cache => "XDG_CACHE_HOME",
            Self::State => "XDG_STATE_HOME",
            Self::Bin => "XDG_BIN_HOME",
        }
    }

    /// The home-relative default used when the env var is unset or relative.
    pub(crate) fn default_suffix(self) -> &'static str {
        match self {
            Self::Config => ".config",
            Self::Data => ".local/share",
            Self::Cache => ".cache",
            Self::State => ".local/state",
            Self::Bin => ".local/bin",
        }
    }
}

/// Resolve an XDG kind: an absolute `XDG_*_HOME` read through `env`, else
/// `home` joined with the kind's [default suffix](XdgKind::default_suffix).
///
/// `home` is supplied by the caller, so a shell-scoped `HOME=` applies here
/// too. Returns `None` if both the absolute override and `home` are absent.
/// A `..` is folded here, so that ral's own files and a grant's places, which
/// hold none, are in one folder.
pub(crate) fn resolve_xdg_in(
    env: impl Fn(&str) -> Option<String>,
    kind: XdgKind,
    home: Option<&str>,
) -> Option<PathBuf> {
    // The spec ignores a relative override.
    env(kind.env_var())
        .map(PathBuf::from)
        .filter(|p| is_absolute(p))
        // `default_suffix()` is spelled with the spec's `/`.
        .or_else(|| Some(join_slash(home?, kind.default_suffix())))
        .map(|base| fold_dots(&base))
}

/// Every tree where programs keep settings: the defaults under `home`, and
/// wherever `env` moves them. Each comes with the one folder in it that holds documents, if any.
///
/// `~/.local` is listed besides the three defaults it holds, as it may be a link.
pub fn settings_trees(
    os: &str,
    home: &Path,
    env: impl Fn(&str) -> Option<OsString>,
) -> Vec<(PathBuf, Option<PathBuf>)> {
    let (vars, dirs): (&[_], &[_]) = if os == "windows" {
        (
            &["APPDATA", "LOCALAPPDATA"],
            &[(".local", None), ("AppData", None)],
        )
    } else if os == "macos" {
        let icloud_drive = Some("Mobile Documents/com~apple~CloudDocs");
        (&[], &[(".local", None), ("Library", icloud_drive)])
    } else {
        (&[], &[(".local", None)])
    };
    let kinds = XdgKind::VARIANTS.iter();
    let defaults = kinds.clone().map(|kind| (kind.default_suffix(), None));
    let moved = kinds.map(|kind| kind.env_var()).chain(vars.iter().copied());
    defaults
        .chain(dirs.iter().copied())
        .map(|(sub, documents)| {
            let tree = join_slash(home, sub);
            let documents = documents.map(|sub| join_slash(&tree, sub));
            (tree, documents)
        })
        .chain(
            moved
                .filter_map(env)
                .map(PathBuf::from)
                .filter(|dir| is_absolute(dir))
                .map(|dir| (dir, None)),
        )
        .collect()
}

/// `app`'s own directory under the host's `kind` base:
/// `$XDG_<kind>_HOME/<app>/`.  `None` where [`crate::host::xdg`] is, leaving
/// the caller its own fallback.
pub fn app_dir(kind: XdgKind, app: &str) -> Option<PathBuf> {
    crate::host::xdg(kind).map(|base| base.join(app))
}

// Unix-only: the resolver is platform-agnostic, the asserted literals are not.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Without a home, only an absolute override can resolve the base.
    #[test]
    fn resolution_follows_the_override_then_the_home_default() {
        use XdgKind::*;
        let cases = [
            (State, None, Some("/h"), Some("/h/.local/state")),
            (
                Cache,
                Some("/var/cache/me"),
                Some("/h"),
                Some("/var/cache/me"),
            ),
            (
                Config,
                Some("relative/conf"),
                Some("/h"),
                Some("/h/.config"),
            ),
            (Data, None, None, None),
            (Data, Some("/srv/data"), None, Some("/srv/data")),
            (State, Some("/link/../state"), None, Some("/state")),
        ];
        for (kind, var, home, want) in cases {
            let env = |k: &str| var.filter(|_| k == kind.env_var()).map(String::from);
            assert_eq!(
                resolve_xdg_in(env, kind, home),
                want.map(PathBuf::from),
                "{kind:?} with {var:?} under {home:?}"
            );
        }
    }
}
