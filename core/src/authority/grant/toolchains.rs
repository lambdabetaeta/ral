//! The directories the host chooses: the package managers a `dir` selector
//! names, as one table, and the system reads beside them.
//!
//! A [`Toolchain`] is a set of [`Location`]s, and so is [`LISTED`], the
//! system reads no selector names.  A location's directories are chosen from
//! the host environment alone: the first usable [`Override`] chooses and is
//! all the location has, else every [`Base`] default is chosen.  An override
//! naming a missing directory allows nothing, since the environment disowned
//! the defaults.  The rules are stated once, in `docs/ral-wiki/design/grant.md`
//! §Selectors; the table is the data.
//!
//! [`chosen`] is pure over an injected environment and home.  [`walked`]
//! holds each chosen directory as [`host_absolute`] does, refusing a malformed
//! one, and walks it.  A `dir` selector keeps the directories, refusing one
//! that names the world ([`expand_in`]; `expand`, under `test-util`, is its live wrapper); the
//! system reads keep what exists outside the world and the home
//! ([`system_reads_in`]).

use super::Polar;
use super::freeze::{Home, Selector, host_absolute, refuse_the_world, the_world};
use crate::authority::policy::GrantPath;
use crate::error::Error;
use crate::path::{Kind, RealPath, Trace, is_absolute, join_slash, path_entries, shown};
use crate::path::{XdgKind, resolve_xdg_in};
use crate::text::code;
use std::path::PathBuf;
use strum::{EnumString, IntoStaticStr, VariantArray};

/// A package manager, or `system`: the selector names `dir` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, VariantArray, EnumString, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum Toolchain {
    System,
    Homebrew,
    Macports,
    Nix,
    Pkgsrc,
    Rustup,
    Cargo,
    Go,
    Nvm,
    Fnm,
    Volta,
    Pnpm,
    Npm,
    Bun,
    Deno,
    Pyenv,
    Uv,
    Pipx,
    Poetry,
    Pdm,
    Pipenv,
    Hatch,
    Virtualenvwrapper,
    Conda,
    Rbenv,
    Ghcup,
    Cabal,
    Stack,
    Opam,
    Elan,
    Juliaup,
    Sdkman,
    Jdk,
    Asdf,
    Mise,
    Dotnet,
    Coursier,
    Texlive,
    Scoop,
    Chocolatey,
    Winget,
}

/// The system-wide prefixes outside any home: world-readable trees of the
/// standing of `/usr`, so system reads include them.
const SYSTEM_READS: [Toolchain; 4] = [
    Toolchain::Homebrew,
    Toolchain::Macports,
    Toolchain::Nix,
    Toolchain::Pkgsrc,
];

/// The folders of `system` that are too large to search for denied names at
/// each launch.
pub(super) const LIBRARIES: [&str; 3] = ["/usr/lib", "/usr/lib64", "/usr/share"];

/// One place a toolchain keeps what runs: tried overrides, then defaults.
pub struct Location {
    pub overrides: &'static [Override],
    pub defaults: &'static [Base],
}

/// A host environment variable and a `/`-separated subpath under its value.
#[derive(Clone, Copy)]
pub enum Override {
    Var(&'static str, &'static str),
    /// The first entry of a path-list variable.
    Head(&'static str, &'static str),
}

/// Where a default is anchored; the subpath is `/`-separated.
#[derive(Clone, Copy)]
pub enum Base {
    Abs(&'static str),
    Home(&'static str),
    Config(&'static str),
    Data(&'static str),
    Cache(&'static str),
}

macro_rules! loc {
    ([$($o:expr),*], [$($d:expr),*]) => {
        Location { overrides: &[$($o),*], defaults: &[$($d),*] }
    };
}

impl Toolchain {
    /// The table, one exhaustive `match`.
    #[allow(clippy::too_many_lines, reason = "the table is data")]
    pub fn locations(self) -> &'static [Location] {
        use Base::{Abs, Cache, Config, Data, Home};
        use Override::{Head, Var};
        match self {
            Self::System => &[
                loc!(
                    [],
                    [
                        Abs("/usr/bin"),
                        Abs("/bin"),
                        Abs("/usr/sbin"),
                        Abs("/sbin"),
                        Abs("/usr/libexec"),
                        Abs("/usr/lib"),
                        Abs("/usr/lib32"),
                        Abs("/usr/lib64"),
                        Abs("/usr/libx32"),
                        Abs("/usr/share"),
                        Abs("/usr/games"),
                        // Named again, to be searched for denied names.
                        Abs("/usr/lib/git-core"),
                        Abs("/usr/lib/gcc"),
                        Abs("/usr/lib/cargo/bin"),
                        Abs("/Library/Developer/CommandLineTools"),
                        Abs("/Applications/Xcode.app/Contents/Developer")
                    ]
                ),
                loc!(
                    [Var("SystemRoot", "System32")],
                    [Abs(r"C:\Windows\System32")]
                ),
                loc!(
                    [Var("SystemRoot", "System32/WindowsPowerShell/v1.0")],
                    [Abs(r"C:\Windows\System32\WindowsPowerShell\v1.0")]
                ),
                loc!([Var("ProgramFiles", "Git/usr/bin")], []),
                loc!([Var("ProgramFiles(x86)", "Git/usr/bin")], []),
            ],
            Self::Homebrew => &[loc!(
                [Var("HOMEBREW_PREFIX", "")],
                [Abs("/opt/homebrew"), Abs("/home/linuxbrew/.linuxbrew")]
            )],
            Self::Macports => &[loc!([], [Abs("/opt/local")])],
            Self::Nix => &[loc!([], [Abs("/nix/store")])],
            Self::Pkgsrc => &[loc!([], [Abs("/usr/pkg"), Abs("/opt/pkg")])],
            Self::Rustup => &[loc!([Var("RUSTUP_HOME", "")], [Home(".rustup")])],
            Self::Cargo => &[loc!(
                [Var("CARGO_INSTALL_ROOT", "bin"), Var("CARGO_HOME", "bin")],
                [Home(".cargo/bin")]
            )],
            Self::Go => &[
                loc!(
                    [Var("GOROOT", "")],
                    [
                        Abs("/usr/local/go"),
                        Abs("/usr/lib/go"),
                        Abs("/usr/lib/golang")
                    ]
                ),
                loc!([Var("GOBIN", ""), Head("GOPATH", "bin")], [Home("go/bin")]),
            ],
            Self::Nvm => &[loc!([Var("NVM_DIR", "")], [Home(".nvm"), Config("nvm")])],
            Self::Fnm => &[loc!(
                [Var("FNM_DIR", "")],
                [
                    Data("fnm"),
                    Home(".fnm"),
                    Home("Library/Application Support/fnm")
                ]
            )],
            Self::Volta => &[loc!([Var("VOLTA_HOME", "")], [Home(".volta")])],
            Self::Pnpm => &[loc!(
                [Var("PNPM_HOME", "")],
                [Data("pnpm"), Home("Library/pnpm")]
            )],
            Self::Npm => &[loc!(
                [Var("npm_config_prefix", "lib/node_modules")],
                [
                    Abs("/usr/local/lib/node_modules"),
                    Abs("/usr/lib/node_modules"),
                    Home(".local/lib/node_modules")
                ]
            )],
            Self::Bun => &[loc!([Var("BUN_INSTALL", "")], [Home(".bun")])],
            Self::Deno => &[
                loc!([Var("DENO_INSTALL", "")], [Home(".deno")]),
                loc!([Var("DENO_INSTALL_ROOT", "bin")], [Home(".deno/bin")]),
            ],
            Self::Pyenv => &[loc!([Var("PYENV_ROOT", "")], [Home(".pyenv")])],
            Self::Uv => &[
                loc!([Var("UV_TOOL_DIR", "")], [Data("uv/tools")]),
                loc!([Var("UV_PYTHON_INSTALL_DIR", "")], [Data("uv/python")]),
            ],
            Self::Pipx => &[loc!(
                [Var("PIPX_HOME", "")],
                [
                    Data("pipx"),
                    Home(".local/pipx"),
                    Home("Library/Application Support/pipx")
                ]
            )],
            Self::Poetry => &[
                loc!(
                    [Var("POETRY_HOME", "")],
                    [
                        Data("pypoetry"),
                        Home("Library/Application Support/pypoetry")
                    ]
                ),
                loc!(
                    [
                        Var("POETRY_VIRTUALENVS_PATH", ""),
                        Var("POETRY_CACHE_DIR", "virtualenvs")
                    ],
                    [
                        Cache("pypoetry/virtualenvs"),
                        Home("Library/Caches/pypoetry/virtualenvs")
                    ]
                ),
            ],
            Self::Pdm => &[loc!(
                [Var("PDM_HOME", "")],
                [Data("pdm"), Home("Library/Application Support/pdm")]
            )],
            Self::Pipenv => &[loc!([Var("WORKON_HOME", "")], [Data("virtualenvs")])],
            Self::Hatch => &[loc!(
                [Var("HATCH_DATA_DIR", "env")],
                [
                    Data("hatch/env"),
                    Home("Library/Application Support/hatch/env")
                ]
            )],
            Self::Virtualenvwrapper => &[loc!([Var("WORKON_HOME", "")], [Home(".virtualenvs")])],
            Self::Conda => &[
                loc!(
                    [],
                    [
                        Home("miniforge3"),
                        Home("miniconda3"),
                        Home("anaconda3"),
                        Home("mambaforge"),
                        Abs("/opt/anaconda3"),
                        Abs("/opt/conda")
                    ]
                ),
                loc!([], [Home(".conda/envs")]),
                loc!(
                    [Var("MAMBA_ROOT_PREFIX", "")],
                    [Data("mamba"), Home("micromamba")]
                ),
            ],
            Self::Rbenv => &[loc!([Var("RBENV_ROOT", "")], [Home(".rbenv")])],
            Self::Ghcup => &[loc!(
                [Var("GHCUP_INSTALL_BASE_PREFIX", ".ghcup")],
                [Home(".ghcup"), Data("ghcup")]
            )],
            Self::Cabal => &[loc!([Var("CABAL_DIR", "bin")], [Home(".cabal/bin")])],
            Self::Stack => &[loc!(
                [Var("STACK_ROOT", "programs")],
                [Home(".stack/programs"), Data("stack/programs")]
            )],
            Self::Opam => &[loc!([Var("OPAMROOT", "")], [Home(".opam")])],
            Self::Elan => &[loc!([Var("ELAN_HOME", "")], [Home(".elan")])],
            Self::Juliaup => &[
                loc!([Var("JULIAUP_BIN_DIR", "")], [Home(".juliaup/bin")]),
                loc!(
                    [Var("JULIAUP_DEPOT_PATH", "juliaup")],
                    [Home(".julia/juliaup")]
                ),
            ],
            Self::Sdkman => &[loc!([Var("SDKMAN_DIR", "")], [Home(".sdkman")])],
            Self::Jdk => &[
                loc!(
                    [],
                    [
                        Abs("/Library/Java/JavaVirtualMachines"),
                        Home("Library/Java/JavaVirtualMachines"),
                        Abs("/usr/lib/jvm"),
                        Home(".jdks")
                    ]
                ),
                loc!([Var("JAVA_HOME", "")], []),
            ],
            Self::Asdf => &[loc!([Var("ASDF_DATA_DIR", "")], [Home(".asdf")])],
            Self::Mise => &[loc!([Var("MISE_DATA_DIR", "")], [Data("mise")])],
            Self::Dotnet => &[
                loc!(
                    [Var("DOTNET_ROOT", "")],
                    [
                        Home(".dotnet"),
                        Abs("/usr/local/share/dotnet"),
                        Abs("/usr/share/dotnet"),
                        Abs("/usr/lib/dotnet"),
                        Abs("/usr/lib64/dotnet")
                    ]
                ),
                loc!(
                    [Var("DOTNET_CLI_HOME", ".dotnet/tools")],
                    [Home(".dotnet/tools")]
                ),
            ],
            Self::Coursier => &[loc!(
                [
                    Var("COURSIER_BIN_DIR", ""),
                    Var("COURSIER_INSTALL_DIR", ""),
                    Var("COURSIER_DATA_DIR", "bin")
                ],
                [
                    Data("coursier/bin"),
                    Home("Library/Application Support/Coursier/bin")
                ]
            )],
            Self::Texlive => &[loc!([], [Abs("/usr/local/texlive")])],
            Self::Scoop => &[
                loc!([Var("SCOOP", "shims")], [Home("scoop/shims")]),
                loc!([Var("SCOOP", "apps")], [Home("scoop/apps")]),
            ],
            Self::Chocolatey => &[
                loc!(
                    [Var("ChocolateyInstall", "bin")],
                    [Abs(r"C:\ProgramData\chocolatey\bin")]
                ),
                loc!(
                    [Var("ChocolateyInstall", "lib")],
                    [Abs(r"C:\ProgramData\chocolatey\lib")]
                ),
            ],
            Self::Winget => &[loc!([Var("LOCALAPPDATA", "Microsoft/WinGet/Packages")], [])],
        }
    }
}

/// The system reads no selector names, beside the rows of [`SYSTEM_READS`]:
/// what every program on this platform reads to start.  One may be a file
/// (`/etc/passwd`).  Every platform's table is taken on every host, so that a
/// test can judge any.
const LISTED: &[Location] = if cfg!(windows) {
    WINDOWS_LISTED
} else if cfg!(target_os = "linux") {
    LINUX_LISTED
} else if cfg!(target_os = "macos") {
    MACOS_LISTED
} else {
    &[]
};

const LINUX_LISTED: &[Location] = {
    use Base::Abs;
    &[loc!(
        [],
        [
            Abs("/bin"),
            Abs("/usr"),
            Abs("/lib"),
            Abs("/lib64"),
            // `/dev`, `/proc` and `/sys/fs/cgroup` are absent: the envelope
            // mounts its own.  Of `/etc` and `/sys`, only what dynamic
            // linking, name resolution, user lookup, toolchain resolution and
            // hardware sizing need: the rest of `/sys` describes the host, not
            // the envelope (`class/net` is the mounter's netns whatever
            // `--unshare-net` did; `class/dmi` and `bus` name the machine).
            Abs("/sys/devices/system/cpu"),
            Abs("/sys/kernel/mm/transparent_hugepage"),
            Abs("/etc/ld.so.conf"),
            Abs("/etc/ld.so.conf.d"),
            Abs("/etc/ld.so.cache"),
            Abs("/etc/resolv.conf"),
            Abs("/etc/nsswitch.conf"),
            Abs("/etc/hosts"),
            Abs("/etc/ssl"),
            Abs("/etc/ca-certificates"),
            Abs("/etc/pki"),
            // getpwuid/getgrgid sit in libc startup paths: without these many
            // programs cannot even resolve HOME.
            Abs("/etc/passwd"),
            Abs("/etc/group"),
            // Debian/Ubuntu toolchain symlinks (cc → gcc-13, etc.).
            Abs("/etc/alternatives")
        ]
    )]
};

const MACOS_LISTED: &[Location] = {
    use Base::Abs;
    &[loc!(
        [],
        [
            Abs("/bin"),
            Abs("/usr"),
            // Rosetta's runtime, the loader analogue: no grant should name it.
            Abs("/Library/Apple/usr"),
            Abs("/Library/Developer/CommandLineTools"),
            Abs("/Applications/Xcode.app/Contents/Developer"),
            Abs("/lib"),
            Abs("/System"),
            Abs("/dev"),
            Abs("/private/var/db/dyld"),
            // Wholesale: tools read whatever they read (gitconfig, paths.d,
            // zshenv, nix.conf, …); nothing user-secret sits here unprotected.
            Abs("/private/etc"),
            // xcode-select state; denied, build drivers report a broken install.
            Abs("/private/var/select"),
            // resolv.conf's target and the mDNSResponder socket.
            Abs("/private/var/run")
        ]
    )]
};

/// `%SystemRoot%`, `%ProgramFiles%`, `%ProgramFiles(x86)%` and Visual Studio's
/// part of `%ProgramData%`: an unset variable lists nothing.
const WINDOWS_LISTED: &[Location] = {
    use Override::Var;
    &[
        loc!([Var("SystemRoot", "")], []),
        loc!([Var("ProgramFiles", "")], []),
        loc!([Var("ProgramFiles(x86)", "")], []),
        // By its installer's list there, rustc finds the linker.
        loc!([Var("ProgramData", "Microsoft/VisualStudio")], []),
    ]
};

/// Every variable by which the table, and the listed system reads, find a folder.
pub(crate) fn variables() -> impl Iterator<Item = &'static str> {
    (Toolchain::VARIANTS.iter().flat_map(|t| t.locations()))
        .chain(LISTED)
        .flat_map(|location| location.overrides)
        .map(|over| over.var())
}

impl Override {
    fn var(self) -> &'static str {
        let (Self::Var(var, _) | Self::Head(var, _)) = self;
        var
    }

    fn sub(self) -> &'static str {
        let (Self::Var(_, sub) | Self::Head(_, sub)) = self;
        sub
    }

    /// The directory the variable names, if usable: non-empty and absolute
    /// under the host's rules.  An empty or relative one is skipped, as
    /// `path` skips a relative `$PATH` entry.
    fn value(self, env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
        let raw = env(self.var())?;
        let value = match self {
            Self::Var(..) => PathBuf::from(raw),
            Self::Head(..) => path_entries(raw.as_ref()).next()?,
        };
        is_absolute(&value).then_some(value)
    }
}

impl Base {
    /// The directory, or `None` where its anchor is unbound or it is not
    /// absolute under the host's rules: a foreign-rooted default belongs to
    /// the other platform.
    fn dir(self, env: &impl Fn(&str) -> Option<String>, home: Option<&str>) -> Option<PathBuf> {
        let xdg = |kind| resolve_xdg_in(env, kind, home);
        let (root, sub) = match self {
            Self::Abs(path) => (PathBuf::from(path), ""),
            Self::Home(sub) => (PathBuf::from(home?), sub),
            Self::Config(sub) => (xdg(XdgKind::Config)?, sub),
            Self::Data(sub) => (xdg(XdgKind::Data)?, sub),
            Self::Cache(sub) => (xdg(XdgKind::Cache)?, sub),
        };
        Some(join_slash(root, sub)).filter(|dir| is_absolute(dir))
    }
}

/// A directory a location chooses, before anything is walked: and, where the
/// environment chose it, the variable that did and its value as given.
#[derive(Debug, PartialEq, Eq)]
struct Chosen {
    dir: PathBuf,
    via: Option<(&'static str, PathBuf)>,
}

impl Chosen {
    /// What chose this directory, and where it resolved if walked, for a refusal.
    fn subject(&self, resolved: Option<&RealPath>) -> String {
        if let Some((var, value)) = &self.via {
            format!("{var} is {}", shown(value))
        } else {
            let written = shown(&self.dir);
            match resolved.map(ToString::to_string) {
                Some(real) if real != written => {
                    format!("default directory {written} resolves to {real}")
                }
                _ => format!("default directory {written}"),
            }
        }
    }
}

impl Location {
    /// The directories chosen: the first usable override alone, else every
    /// default.
    fn chosen(&self, env: &impl Fn(&str) -> Option<String>, home: Option<&str>) -> Vec<Chosen> {
        let Some((over, value)) = (self.overrides.iter()).find_map(|&o| Some((o, o.value(env)?)))
        else {
            return (self.defaults.iter())
                .filter_map(|b| b.dir(env, home))
                .map(|dir| Chosen { dir, via: None })
                .collect();
        };
        let dir = join_slash(&value, over.sub());
        vec![Chosen {
            dir,
            via: Some((over.var(), value)),
        }]
    }
}

/// The directories `locations` choose over an injected environment and
/// home, native as the OS takes them, before any is walked.
fn chosen<'a>(
    locations: impl IntoIterator<Item = &'a Location>,
    env: impl Fn(&str) -> Option<String>,
    home: Option<&str>,
) -> Vec<Chosen> {
    (locations.into_iter())
        .flat_map(|l| l.chosen(&env, home))
        .collect()
}

/// Each directory `locations` choose, held as [`host_absolute`] holds a path
/// and walked as `W` walks, beside the override that chose it; one that is not
/// seen is dropped, but by an exclusion.  `holder` names what would hold it,
/// for a refusal.
///
/// # Errors
/// A chosen directory [`host_absolute`] refuses, named with what chose it;
/// one whose walk fails.
fn walked<'a, W: Polar>(
    locations: impl IntoIterator<Item = &'a Location>,
    holder: &str,
    env: impl Fn(&str) -> Option<String>,
    home: Option<&str>,
) -> Result<Vec<(GrantPath<W>, Chosen)>, Error> {
    (chosen(locations, env, home).into_iter())
        .filter_map(|chosen| {
            host_absolute(&chosen.dir)
                .map_err(|why| malformed(&chosen, holder, why))
                .and_then(GrantPath::<W>::walked)
                .map(|w| {
                    let counts = W::HOLDS_UNSEEN || w.real.followed().kind().is_some();
                    counts.then_some((w, chosen))
                })
                .transpose()
        })
        .collect()
}

/// A `chosen` directory that `holder` cannot hold, [`host_absolute`] having
/// refused it for `why`: what chose it, and what to change.
fn malformed(chosen: &Chosen, holder: &str, why: Error) -> Error {
    let fix = match &chosen.via {
        Some((var, _)) => format!("Set {var} to a well-formed absolute path, or unset it."),
        None => "Check its HOME/XDG base.".to_owned(),
    };
    why.with_context(format!(
        "{}, which {holder} cannot hold",
        chosen.subject(None)
    ))
    .with_hint(fix)
}

/// The directories `toolchain` expands to over an injected environment and
/// home, each walked as polarity `W` walks: one that is malformed or names a
/// filesystem root, the home or an ancestor of it is refused, and one that is
/// no directory is dropped.  A toolchain that is absent expands to nothing in
/// an allowance.
///
/// # Errors
/// A selected directory that is malformed or names the world; one whose walk
/// fails, or that no grant can hold.
pub(crate) fn expand_in<W: Polar>(
    toolchain: Toolchain,
    env: impl Fn(&str) -> Option<String>,
    home: Option<&Home>,
) -> Result<Vec<GrantPath<W::Grant>>, Error> {
    let selector = Selector::Toolchain(toolchain);
    let holder = code(&format!("`dir `{}", selector.name()));
    let spelled = home.map(|h| h.spelled.as_str());
    walked::<W>(toolchain.locations(), &holder, env, spelled)?
        .into_iter()
        .filter(|(dir, _)| matches!(dir.real.followed().kind(), None | Some(Kind::Dir)))
        .map(|(dir, chosen)| {
            let advice = || match &chosen.via {
                Some((var, _)) => format!("Is {var} set correctly?"),
                None => "Check the default directory or symlink and its HOME/XDG base.".to_owned(),
            };
            refuse_the_world(
                selector,
                &dir.written,
                || chosen.subject(Some(dir.real.followed().real())),
                advice,
                dir.real.followed(),
                home,
            )?;
            W::grant(dir)
        })
        .collect()
}

/// [`expand_in`] over the host environment and filesystem, as the spellings
/// that survive.
///
/// # Errors
/// As [`expand_in`]; a home that cannot be walked.
#[cfg(any(test, feature = "test-util"))]
pub fn expand(toolchain: Toolchain, home: Option<&str>) -> Result<Vec<PathBuf>, Error> {
    let home = home.map(Home::of).transpose()?;
    let kept = expand_in::<Trace>(toolchain, crate::host::var, home.as_ref())?;
    Ok(kept
        .iter()
        .map(|dir| PathBuf::from(dir.written.as_str()))
        .collect())
}

/// System reads exclude roots, the home, its ancestors and its contents.
pub(crate) fn keeps_system_read(dir: &RealPath, held: Option<&RealPath>) -> bool {
    the_world(dir, held).is_none() && held.is_none_or(|h| !h.contains(dir))
}

/// The host's system reads over an injected environment and home: what
/// [`LISTED`] and the rows of [`SYSTEM_READS`] choose, a home at `/` taking
/// nothing from the first.
///
/// # Errors
/// As [`system_reads`].
pub(crate) fn system_reads_in(
    env: impl Fn(&str) -> Option<String>,
    home: Option<&Home>,
) -> Result<Vec<GrantPath<Trace>>, Error> {
    let rows = SYSTEM_READS.iter().flat_map(|t| t.locations());
    // All is inside a home at `/`: that names nothing of the person's.
    let spared = home.filter(|h| !h.real.as_ref().is_some_and(RealPath::is_universal));
    let listed = system_reads(LISTED, &env, spared)?;
    Ok([listed, system_reads(rows, &env, home)?].concat())
}

/// What `locations` choose that exists and [`keeps_system_read`]; the rest is
/// dropped, never granted.
///
/// # Errors
/// A chosen directory [`host_absolute`] refuses, named with what chose it;
/// one whose walk fails.
fn system_reads<'a>(
    locations: impl IntoIterator<Item = &'a Location>,
    env: impl Fn(&str) -> Option<String>,
    home: Option<&Home>,
) -> Result<Vec<GrantPath<Trace>>, Error> {
    let held = home.and_then(|h| h.real.as_ref());
    let holder = "ral's read floor (the system paths every program may read)";
    let found = walked::<Trace>(locations, holder, env, home.map(|h| h.spelled.as_str()))?;
    Ok((found.into_iter())
        .map(|(dir, _)| dir)
        .filter(|dir| keeps_system_read(dir.real.real(), held))
        .collect())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::{PathBase, grant_error};
    use crate::fact::{GrantFailure, WorldRelation};
    use crate::path::{Depth, Excluded, Subject};
    use crate::test_helper::Tree;
    use std::path::Path;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| (pairs.iter()).find_map(|&(var, v)| (var == k).then(|| v.to_owned()))
    }

    fn written<W>(dirs: &[GrantPath<W>]) -> Vec<&str> {
        dirs.iter().map(|d| d.written.as_str()).collect()
    }

    /// `names` laid in a tempdir, and `/h` in it as the home.
    fn laid(names: &[&str]) -> (tempfile::TempDir, Tree, Home) {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), names.iter().chain(&["/h/"]));
        let home = Home::of(&tree.at("/h")).unwrap();
        (tmp, tree, home)
    }

    fn link_dir(target: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, at).unwrap();
    }

    /// The refusal of the one directory `toolchain` chooses: `requested`,
    /// which is `relation` to the home, chosen by `subject`; one for an
    /// allowance and an exclusion.
    fn assert_refused(
        (toolchain, pairs, home): (Toolchain, &[(&str, &str)], &Home),
        (requested, relation): (&str, WorldRelation),
        subject: &str,
        hint: &str,
    ) {
        let failure = GrantFailure::WorldSelector {
            selector: Selector::Toolchain(toolchain),
            requested: crate::path::GrantSpelling::new(requested).shown(),
            relation,
        };
        for refused in [
            expand_in::<Trace>(toolchain, env(pairs), Some(home)).err(),
            expand_in::<Excluded>(toolchain, env(pairs), Some(home)).err(),
        ] {
            let refused = refused.expect("a world-sized directory is refused");
            assert_eq!(refused.reason, grant_error(failure.clone()).reason);
            assert_eq!(refused.context(), Some(subject));
            assert_eq!(refused.hints(), [Box::from(hint)]);
        }
    }

    /// The filesystem root, the home and what holds it, chosen by an override
    /// or reached through a default's link, though a safe default comes first.
    #[test]
    fn a_directory_naming_the_world_is_refused() {
        let (_tmp, tree, home) = laid(&[
            "/h/.config/",
            "/h/.local/share/fnm/",
            "/h/.cache/pypoetry/",
            "/xdg/pypoetry/",
        ]);
        let xdg = tree.at("/xdg");
        let bases = ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"].map(|var| (var, &*xdg));
        let root = tree.root().ancestors().last().unwrap().to_owned();
        for (name, target, relation) in [
            ("/", root, WorldRelation::Root),
            ("/h", tree.path("/h"), WorldRelation::Home),
            ("/h/../h", tree.path("/h"), WorldRelation::Home),
            ("/..", tree.root().to_owned(), WorldRelation::AncestorOfHome),
        ] {
            let value = match name {
                "/" | "/.." => target.clone(),
                _ => name
                    .split('/')
                    .fold(tree.root().to_owned(), |at, part| at.join(part)),
            };
            let value = crate::path::utf8(&value).unwrap();
            assert_refused(
                (Toolchain::Rustup, &[("RUSTUP_HOME", value)], &home),
                (value, relation),
                &format!("RUSTUP_HOME is {}", shown(value)),
                "Is RUSTUP_HOME set correctly?",
            );
            for (toolchain, default, pairs) in [
                (Toolchain::Rustup, "/h/.rustup", &[][..]),
                (Toolchain::Fnm, "/h/.fnm", &[]),
                (Toolchain::Nvm, "/h/.config/nvm", &[]),
                (Toolchain::Mise, "/h/.local/share/mise", &[]),
                (Toolchain::Poetry, "/h/.cache/pypoetry/virtualenvs", &[]),
                (Toolchain::Nvm, "/xdg/nvm", &bases),
                (Toolchain::Mise, "/xdg/mise", &bases),
                (Toolchain::Poetry, "/xdg/pypoetry/virtualenvs", &bases),
            ] {
                let link = tree.path(default);
                link_dir(&target, &link);
                let default = tree.at(default);
                let real = crate::test_helper::real(&target);
                assert_refused(
                    (toolchain, pairs, &home),
                    (&default, relation),
                    &format!("default directory {} resolves to {real}", shown(&default)),
                    "Check the default directory or symlink and its HOME/XDG base.",
                );
                #[cfg(unix)]
                std::fs::remove_file(&link).unwrap();
                #[cfg(windows)]
                std::fs::remove_dir(&link).unwrap();
            }
        }
    }

    #[test]
    fn a_safe_external_default_grants_only_its_position_and_keeps_exclusion_objects() {
        let (_tmp, tree, home) = laid(&["/tools/", "/neighbor/"]);
        let (target, default) = (tree.path("/tools"), tree.path("/h/.rustup"));
        link_dir(&target, &default);
        let allowed = expand_in::<Trace>(Toolchain::Rustup, env(&[]), Some(&home)).unwrap();
        let excluded = expand_in::<Excluded>(Toolchain::Rustup, env(&[]), Some(&home)).unwrap();
        let ([allowed], [excluded]) = (&allowed[..], &excluded[..]) else {
            panic!("one default: {allowed:?} {excluded:?}");
        };
        let real = crate::test_helper::real(&target);
        assert_eq!(allowed.real.real(), Some(&real));
        let holds: Vec<_> = (excluded.real.evidence())
            .map(crate::path::ExclusionEvidence::trace)
            .collect();
        let [named, linked] = &holds[..] else {
            panic!("the name and its link's target: {holds:?}");
        };
        assert_eq!(named.kind(), Some(Kind::Symlink));
        assert_eq!(linked.real(), &real);
        #[cfg(unix)]
        assert!(excluded.real.held_ids().iter().all(Option::is_some));
        for (path, covered) in [
            (target.join("bin/cargo"), true),
            (default.join("bin/cargo"), true),
            (tree.path("/neighbor/cargo"), false),
        ] {
            let access = crate::test_helper::trace(path);
            let at = Subject::Access(&access);
            assert_eq!(allowed.real.contains(at), covered);
            assert_eq!(excluded.real.matches(at, Depth::Within).is_some(), covered);
        }
    }

    /// What is absent or no directory expands to nothing, and an override
    /// that names it disowns the defaults though they are there.
    #[test]
    fn what_is_no_directory_expands_to_nothing() {
        let (_tmp, tree, home) = laid(&["/h/.rustup", "/h/.volta/", "/file"]);
        for (toolchain, value) in [
            (Toolchain::Rustup, None),
            (Toolchain::Elan, None),
            (Toolchain::Volta, Some("/absent")),
            (Toolchain::Volta, Some("/file")),
        ] {
            let value = value.map(|p| tree.at(p));
            let vars = |_: &str| value.clone();
            let kept = expand_in::<Trace>(toolchain, vars, Some(&home)).unwrap();
            assert_eq!(kept, [], "{toolchain:?}");
        }
    }

    #[test]
    fn an_exclusion_holds_a_folder_that_is_not_there_yet() {
        let (_tmp, tree, home) = laid(&["/h/.elan"]);
        let held = |toolchain| expand_in::<Excluded>(toolchain, env(&[]), Some(&home)).unwrap();
        assert_eq!(written(&held(Toolchain::Rustup)), [tree.at("/h/.rustup")]);
        assert_eq!(held(Toolchain::Elan), [], "a file is no folder");
    }

    #[test]
    fn names_are_closed_and_clear_of_the_place_tags() {
        for &t in Toolchain::VARIANTS {
            let name = <&str>::from(t);
            assert_eq!(name.parse(), Ok(t));
            assert_eq!(PathBase::of_tag(name), None, "{name} is a place tag");
            assert_ne!(name, "path");
        }
    }

    /// The first usable override alone, else every default; with no home,
    /// home defaults are absent and an absolute `XDG_*_HOME` still answers.
    #[cfg(unix)]
    #[test]
    fn a_location_chooses_its_first_usable_override_or_its_defaults() {
        use Toolchain::{Cargo, Fnm, Go, Homebrew, Nix, Nvm, Poetry, Rustup};
        let go = |bin| ["/usr/local/go", "/usr/lib/go", "/usr/lib/golang", bin];
        let brew = ["/opt/homebrew", "/home/linuxbrew/.linuxbrew"];
        let home = Some("/h");
        for (toolchain, home, pairs, want) in [
            (
                Go,
                home,
                &[("GOBIN", "/b"), ("GOPATH", "/p")][..],
                &go("/b")[..],
            ),
            (Go, home, &[("GOPATH", "/p:/q")], &go("/p/bin")),
            (Go, home, &[], &go("/h/go/bin")),
            (
                Cargo,
                home,
                &[("CARGO_INSTALL_ROOT", "/i"), ("CARGO_HOME", "/c")],
                &["/i/bin"],
            ),
            (
                Cargo,
                home,
                &[("CARGO_INSTALL_ROOT", ""), ("CARGO_HOME", "/c")],
                &["/c/bin"],
            ),
            (Cargo, home, &[("CARGO_HOME", "rel/c")], &["/h/.cargo/bin"]),
            (Homebrew, None, &[("HOMEBREW_PREFIX", "brew")], &brew),
            (Homebrew, None, &[("HOMEBREW_PREFIX", "/b")], &["/b"]),
            (Nix, None, &[], &["/nix/store"]),
            (Rustup, None, &[], &[]),
            (Rustup, Some("rel"), &[], &[]),
            (Fnm, None, &[("XDG_DATA_HOME", "/x")], &["/x/fnm"]),
            (
                Nvm,
                home,
                &[("XDG_CONFIG_HOME", "/x")],
                &["/h/.nvm", "/x/nvm"],
            ),
            (
                Poetry,
                None,
                &[("POETRY_HOME", "/p"), ("XDG_CACHE_HOME", "/x")],
                &["/p", "/x/pypoetry/virtualenvs"],
            ),
        ] {
            let chosen = chosen(toolchain.locations(), env(pairs), home);
            let dirs: Vec<_> = chosen.iter().map(|c| c.dir.to_str().unwrap()).collect();
            assert_eq!(dirs, want, "{toolchain:?} {pairs:?}");
        }
    }

    #[test]
    fn foreign_rooted_defaults_are_skipped() {
        let held = |t: Toolchain| !chosen(t.locations(), env(&[]), None).is_empty();
        assert_eq!(held(Toolchain::Macports), cfg!(unix));
        assert_eq!(held(Toolchain::Chocolatey), cfg!(windows));
    }

    /// One location, chosen by a variable alone.
    const PROBE: &[Location] = &[loc!([Override::Var("A", "")], [])];

    /// The home, what lies inside it and what it lies inside are the user's to
    /// grant or the world, and dropped; what lies beside it is kept, a file
    /// included (`/etc/passwd` is one).
    #[test]
    fn system_reads_keep_what_exists_outside_the_world_and_the_home() {
        let (_tmp, tree, home) = laid(&["/h/inside/", "/beside/", "/passwd"]);
        let kept = |locations, var, value: &str, home| {
            let dirs = system_reads(locations, env(&[(var, value)]), home).unwrap();
            written(&dirs) == [value]
        };
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        assert!(!kept(PROBE, "A", root, Some(&home)));
        assert!(!kept(PROBE, "A", root, None));
        assert!(!kept(WINDOWS_LISTED, "SystemRoot", root, None));
        for (name, keeps) in [
            ("/", false),
            ("/h", false),
            ("/h/inside", false),
            ("/absent", false),
            ("/beside", true),
            ("/passwd", true),
        ] {
            let at = tree.at(name);
            assert_eq!(kept(PROBE, "A", &at, Some(&home)), keeps, "{name}");
        }
        assert!(kept(PROBE, "A", &tree.at("/h"), None), "no home to spare");

        let beside = tree.at("/beside");
        let floor = system_reads_in(env(&[("HOMEBREW_PREFIX", &beside)]), None).unwrap();
        assert!(written(&floor).contains(&beside.as_str()), "{floor:?}");
    }

    /// Where the home is `/`, the platform's own reads stay and the packages'
    /// yield, as they do to any home; the files of that home are not read.  A
    /// home within the floor hides what holds it, itself included.
    #[cfg(unix)]
    #[test]
    fn a_home_at_the_root_keeps_the_platforms_reads_and_its_own_files() {
        use crate::authority::grant::value::{Grant, Side, listed};
        use crate::authority::policy::Baseline;
        use crate::test_helper::{layer, stack, trace};
        let nothing = stack([layer(Grant {
            allow: Side {
                read: listed([]),
                ..Side::default()
            },
            ..Grant::default()
        })]);
        let (_tmp, tree, _) = laid(&["/brew/bin/"]);
        let brew = tree.at("/brew");
        let read = |home: &str, path: &str| {
            let floor = Baseline::of_env(env(&[("HOMEBREW_PREFIX", &brew)]), Some(home));
            nothing.read(&floor.unwrap(), &trace(path)).is_ok()
        };
        let inside = |file: &str| tree.at(&format!("/brew{file}"));
        for (home, path, reads) in [
            ("/elsewhere", "/usr/share/x", true),
            ("/elsewhere", &*inside("/bin"), true),
            ("/", "/usr/share/x", true),
            ("/", &*inside("/bin"), false),
            ("/", "/.ssh/id", false),
            ("/", "/.config/x", false),
            ("/", "/.netrc", false),
            ("/", "/absent/a/.ssh/id", false),
            ("/usr/x", "/usr/x/.ssh/id", false),
            ("/usr/x", "/usr/x/.netrc", false),
            ("/usr/x", "/usr/share/x", false),
            ("/usr", "/usr/share/x", false),
        ] {
            assert_eq!(read(home, path), reads, "HOME={home}: {path}");
        }
    }

    /// A chosen directory that a grant cannot hold is refused naming what
    /// chose it, what would hold it and what to change.
    #[test]
    fn a_malformed_choice_is_refused_naming_it() {
        // Absolute to the OS, and no well-formed UNC head.
        let value = if cfg!(windows) {
            r"\\\x\bin"
        } else {
            "///x/bin"
        };
        let selected = expand_in::<Trace>(Toolchain::Rustup, env(&[("RUSTUP_HOME", value)]), None);
        let read = system_reads(PROBE, env(&[("A", value)]), None);
        let selected = selected.unwrap_err();
        let read = read.unwrap_err();
        for (refused, var, holder) in [
            (selected, "RUSTUP_HOME", "`dir `rustup"),
            (read, "A", "ral's read floor"),
        ] {
            let report = refused.plain();
            for part in [
                &format!("{var} is {}, which", shown(value)),
                holder,
                "no well-formed UNC",
                &format!("Set {var} to a well-formed absolute path, or unset it."),
            ] {
                assert!(report.contains(part), "{part}: {report}");
            }
        }
        #[cfg(unix)]
        {
            const MALFORMED: &[Location] = &[loc!([], [Base::Abs("///x/bin")])];
            let refused = walked::<Trace>(MALFORMED, "a fixture", env(&[]), None).unwrap_err();
            let report = refused.plain();
            assert!(report.contains("default directory ///x/bin, which a fixture cannot hold"));
            assert!(report.contains("Check its HOME/XDG base."), "{report}");
        }
    }

    /// A host that cannot walk its home or a system read has no baseline.
    #[cfg(unix)]
    #[test]
    fn a_system_read_or_home_whose_walk_fails_refuses_the_baseline() {
        use crate::authority::policy::Baseline;
        let (_tmp, tree, _) = laid(&[]);
        std::os::unix::fs::symlink("loop", tree.path("/loop")).unwrap();
        let looped = tree.at("/loop");
        let read = Baseline::of_env(env(&[("HOMEBREW_PREFIX", &looped)]), None);
        let home = Baseline::of_env(env(&[]), Some(&looped));
        for refused in [read, home] {
            let why = refused.unwrap_err().to_string();
            assert!(why.contains(&looped), "{why}");
        }
    }
}
