//! The six built-in capability profiles, embedded from the `.ral` scripts in
//! `exarch/data/` and loaded through
//! [`load_capabilities_from_str`](ral_core::shell::load::profile::load_capabilities_from_str),
//! the same surface the ral CLI's `--capabilities` flag consumes.
//!
//! Loosest to tightest: `dangerous` (the lattice top), `reasonable`,
//! `edit-only`, `read-only`, `minimal`, `confined`.  Every profile but
//! `dangerous` names `cwd` and `scratch` places, which the loader resolves at
//! session start — so the per-invocation working directory is baked into the
//! policy and exarch never injects it dynamically.  `confined`, `minimal`,
//! `read-only` and `edit-only` withhold the GPU.

use crate::failure::{ExarchFailure, PolicyFailure};
use ral_core::authority::grant::freeze::GrantResolver;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::Resolved;
use ral_core::data::FOValue;
use ral_core::error::Error;
use ral_core::fact::{InvalidCause, InvalidFailure, Reason};
use ral_core::io::terminal::TerminalState;
use ral_core::path::CwdPath;
use ral_core::source::SourceOrigin;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

const MINIMAL_RAL: &str = include_str!("../../data/minimal.exarch.ral");
const REASONABLE_RAL: &str = include_str!("../../data/reasonable.exarch.ral");
const READ_ONLY_RAL: &str = include_str!("../../data/read-only.exarch.ral");
const EDIT_ONLY_RAL: &str = include_str!("../../data/edit-only.exarch.ral");
const CONFINED_RAL: &str = include_str!("../../data/confined.exarch.ral");
const DANGEROUS_RAL: &str = include_str!("../../data/dangerous.exarch.ral");
// Gated with its only consumers, the Unix-shaped extension tests below.
#[cfg(all(test, unix))]
const GIT_EXTENSION_RAL: &str = include_str!("../../examples/git.exarch.ral");

/// A built-in capability profile, loosest to tightest.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Display,
    EnumString,
    IntoStaticStr,
    VariantArray,
    Serialize,
    Deserialize,
)]
#[strum(serialize_all = "kebab-case")]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    Dangerous,
    Reasonable,
    EditOnly,
    ReadOnly,
    Minimal,
    Confined,
}

impl Profile {
    fn source(self) -> &'static str {
        match self {
            Self::Dangerous => DANGEROUS_RAL,
            Self::Reasonable => REASONABLE_RAL,
            Self::EditOnly => EDIT_ONLY_RAL,
            Self::ReadOnly => READ_ONLY_RAL,
            Self::Minimal => MINIMAL_RAL,
            Self::Confined => CONFINED_RAL,
        }
    }

    /// Whether this profile forces every shared folder read-only.
    pub fn confines_writes(self) -> bool {
        matches!(self, Self::ReadOnly)
    }

    /// Whether a session under this profile has no network at all.
    pub fn offline(self) -> bool {
        matches!(self, Self::Confined)
    }

    /// Whether a spawn's `grant` may name this profile. Each spawnable profile admits
    /// the bundled coreutils (`ral_core::uutils`), which spawn by bare name: a
    /// profile stating its exec admissions as directory prefixes alone denies
    /// every one, and a child that cannot run `ls` cannot widen its own grant
    /// to get it back. `dangerous` narrows nothing and `minimal` names none of those tools.
    pub(crate) fn spawnable(self) -> bool {
        !matches!(self, Self::Dangerous | Self::Minimal)
    }
}

/// The names of the profiles a spawn's `grant` may name.
pub(crate) fn spawn_profiles() -> impl Iterator<Item = &'static str> + Clone {
    Profile::VARIANTS
        .iter()
        .filter(|profile| profile.spawnable())
        .map(|&profile| profile.into())
}

/// The profile `name` spells.
///
/// # Errors
/// [`PolicyFailure::UnknownProfile`], offering every profile.
pub fn parse_profile(name: &str) -> Result<Profile, Error> {
    name.parse().map_err(|_| {
        Error::new(Reason::host(&ExarchFailure::Policy(
            PolicyFailure::UnknownProfile {
                name: name.into(),
                offered: Profile::VARIANTS.iter().map(Profile::to_string).collect(),
            },
        )))
    })
}

/// Evaluate `profile.source()` to its unresolved ceiling.
///
/// A profile is closed: it names `cwd` only as a place the resolve resolves, so
/// it evaluates in a shell standing at the filesystem root, whatever the
/// process's own working directory.
///
/// # Errors
/// Fails if evaluating or validating the built-in policy fails.
///
/// # Panics
/// Never: a filesystem root is a working directory and every built-in profile compiles.
pub fn profile_grant(profile: Profile) -> Result<Grant, Error> {
    let what = format!("built-in profile '{profile}'");
    let root = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });
    let root = CwdPath::new(root).expect("a filesystem root is a working directory");
    let mut shell = ral_core::HostSurface::default()
        .shell(TerminalState::default(), root)
        .map_err(|e| e.with_context(format!("{what} cannot load")))?;
    let origin = SourceOrigin::named(format!("<built-in:{profile}>"));
    let val = super::load::load(&what, || {
        ral_core::shell::load::evaluate_closed(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut shell,
            profile.source(),
            &origin,
            Some(ral_core::typecheck::table::declared(
                ral_core::typecheck::Form::Grant,
            )),
        )
    })
    .map_err(|e| match e {
        ral_core::shell::load::LoadError::Run(ral_core::shell::runtime::Break::Error(err)) => err,
        other => unreachable!(
            "built-in profile '{profile}' must compile and settle:\n{}",
            other.plain()
        ),
    })?;
    let data = FOValue::try_from(&val).map_err(|e| {
        Error::new(Reason::Invalid(Box::new(InvalidFailure::new(
            what,
            InvalidCause::NonData(e),
        ))))
    })?;
    ral_core::shell::grant::read_profile(&data, &format!("capability file <built-in:{profile}>"))
}

/// Resolve `profile` to a [`Grant<Resolved>`], every spelling walked against `resolver`.
pub(super) fn resolve(
    profile: Profile,
    resolver: &GrantResolver,
) -> Result<Grant<Resolved>, Error> {
    profile_grant(profile)?.resolve(&format!("capability file <built-in:{profile}>"), resolver)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    #[cfg(unix)]
    use ral_core::authority::grant::freeze::PathBase;
    use ral_core::authority::grant::freeze::{GrantResolver, WrittenPath};
    use ral_core::authority::grant::value::{ExecTable, Target};
    #[cfg(unix)]
    use ral_core::authority::grant::value::{FsTable, Grant};
    use ral_core::authority::policy::Resolved;
    #[cfg(unix)]
    use ral_core::authority::policy::{Extension, Net};
    use ral_core::environ::EnvVars;
    #[cfg(unix)]
    use ral_core::path::XdgKind;
    use std::path::PathBuf;

    #[cfg(unix)]
    use std::path::Path;

    /// The place a grant writes for the resolved `path`.
    fn absolute(path: &str) -> WrittenPath {
        WrittenPath::from(&ral_core::path::GrantSpelling::from_surface(path))
    }

    /// The exec target a grant writes for the directory `path`.
    fn dir_key(path: &str) -> Target {
        Target::Dir(absolute(path))
    }

    /// The exec target a grant writes for the bare `name`.
    fn name_key(name: &str) -> Target {
        Target::Name(name.into())
    }

    /// The fs `layer` writes.
    #[cfg(unix)]
    fn fs_of(layer: &Grant<Resolved>) -> FsTable {
        layer.written().grant.fs.expect("the layer declares fs")
    }

    /// What `fs` reads: its reads and, since writing reads, its writes.
    #[cfg(unix)]
    fn reads(fs: &FsTable) -> Vec<&WrittenPath> {
        fs.read.iter().chain(&fs.write).collect()
    }

    /// The exec `layer` writes.
    fn exec_of(layer: &Grant<Resolved>) -> ExecTable {
        let written = layer.written();
        written
            .grant
            .exec
            .or_else(|| written.extension.and_then(|extension| extension.exec))
            .expect("the layer declares exec")
    }

    /// The scratch spelling every test anchor carries: no test makes anything
    /// in it.
    fn scratch() -> PathBuf {
        std::env::temp_dir().join("a-session-scratch")
    }

    /// Resolve paths at `cwd` with the given home and test scratch directory.
    fn resolver_at(home: &str, cwd: impl AsRef<std::path::Path>) -> GrantResolver {
        let cwd = ral_core::path::CwdPath::new(cwd.as_ref().to_path_buf())
            .expect("a fixture cwd is absolute");
        GrantResolver::at(EnvVars::from_pairs([("HOME", home)]).unwrap(), cwd)
            .with_scratch(Some(scratch().to_string_lossy()))
    }

    /// Parse *and* resolve a built-in: the loader resolves places, so a failure
    /// here is malformed source, a refused payload, or an xdg escape.
    fn load(name: &str, text: &str, resolver: &GrantResolver) -> Grant<Resolved> {
        let mut shell = ral_core::test_helper::core_shell();
        ral_core::shell::load::profile::load_capabilities_from_str(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut shell,
            text,
            &SourceOrigin::named(format!("<test-profile:{name}>")),
            resolver,
        )
        .unwrap_or_else(|e| panic!("profile '{name}' failed to load: {e:?}"))
    }

    /// [`load`] for an extension file.
    #[cfg(unix)]
    fn extension(name: &str, text: &str, resolver: &GrantResolver) -> Extension {
        let mut shell = ral_core::test_helper::core_shell();
        ral_core::shell::load::profile::load_extension_from_str(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut shell,
            text,
            &SourceOrigin::named(format!("<test-extension:{name}>")),
            resolver,
        )
        .unwrap_or_else(|e| panic!("extension '{name}' failed to load: {e:?}"))
    }

    /// Resolve an allowance's spelling with the grant resolver.
    #[cfg(unix)]
    fn resolved(place: &WrittenPath, resolver: &GrantResolver) -> ral_core::path::GrantSpelling {
        resolver
            .resolve_path(place)
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("{place:?} should resolve"))
    }

    #[cfg(unix)]
    fn xdg(kind: XdgKind, sub: &str) -> WrittenPath {
        PathBase::Xdg(kind).path(sub)
    }

    /// The real path of the file at the host-held `path`, as the in-process
    /// exec guard judges it.
    #[cfg(unix)]
    fn object(path: &Path) -> String {
        ral_core::test_helper::trace(path).real().to_string()
    }

    /// The real path of the `name` the host `PATH` finds, if any.
    #[cfg(unix)]
    fn host_real(name: &str) -> Option<String> {
        let path = std::env::var("PATH").ok()?;
        let hit = ral_core::path::locate(name, Some(&path), None)?;
        Some(object(&hit))
    }

    /// Whether `layer` admits running the file whose real path is `real`.
    #[cfg(unix)]
    fn admits(layer: Grant<Resolved>, real: &str) -> bool {
        let mut shell = ral_core::test_helper::core_shell();
        shell.with_layer(layer, |sh| ral_core::test_access::admits_file(sh, real))
    }

    /// Every built-in names `home`/`xdg-*` places, so a host with no `HOME` cannot
    /// load one at all — said here rather than by each test failing obscurely.
    fn host_home() -> String {
        ral_core::host::home()
            .expect("these profiles name `home`/`xdg-*` places, so the test host needs HOME")
    }

    /// A profile is walked once, by the loader that makes its layer:
    /// `resolve` takes no step the loader did not.  Each starts from a
    /// cold `PATH` memo, whose search walks too; no bare name repeats.
    #[cfg(unix)]
    #[test]
    fn a_profile_is_walked_once() {
        let resolver = resolver_at(&host_home(), "/");
        for profile in [Profile::Reasonable, Profile::Confined] {
            let steps = ral_core::test_access::walk_steps;
            ral_core::path::forget_located_commands();
            let before = steps();
            let loaded = load(profile.into(), profile.source(), &resolver);
            let loader = steps() - before;
            assert!(loader > 0, "{profile}: the loader walks its places");
            ral_core::path::forget_located_commands();
            let before = steps();
            let resolved = resolve(profile, &resolver).expect("a built-in resolves");
            assert_eq!(steps() - before, loader, "{profile}: walked again");
            assert_eq!(resolved, loaded, "{profile}");
        }
    }

    /// Bake-ins carry Unix-only literals such as `/usr/local/bin`.
    /// On Windows they are foreign-rooted and must drop as dead grants rather
    /// than trip the resolve pass's absoluteness check, or the whole profile
    /// would refuse to load and `dangerous` would be the only usable profile.
    /// Gated because that branch fires only under a real `cfg!(windows)`.
    #[cfg(windows)]
    #[test]
    fn bakeins_parse_on_windows() {
        let home = host_home();
        let resolver = resolver_at(&home, r"C:\work");
        for (name, text) in [
            ("minimal", MINIMAL_RAL),
            ("reasonable", REASONABLE_RAL),
            ("read-only", READ_ONLY_RAL),
            ("edit-only", EDIT_ONLY_RAL),
            ("confined", CONFINED_RAL),
            ("dangerous", DANGEROUS_RAL),
        ] {
            load(name, text, &resolver);
        }
    }

    /// The three load-bearing differences from `reasonable`, pinned so an edit
    /// cannot quietly widen the build jail.  `confined` names no `home`/`xdg-*`
    /// place, so a synthetic home suffices — and nothing may resolve under it.
    #[cfg(unix)]
    #[test]
    fn confined_is_offline_subpath_only_no_home_reads() {
        let resolver = resolver_at("/h", "/work/proj");
        let layer = load("confined", CONFINED_RAL, &resolver);
        assert_eq!(
            layer.written().grant.net,
            Some(Net::Offline),
            "confined must have net off"
        );
        let bundleable: Vec<Target> = ral_core::uutils::bundleable_tools().map(name_key).collect();
        let allows = exec_of(&layer).allow;
        let host_named: Vec<&Target> = (allows.iter())
            .filter(|key| matches!(key, Target::File(_) | Target::Name(_)))
            .filter(|key| !bundleable.contains(key))
            .collect();
        assert!(
            host_named.is_empty(),
            "confined names host binaries {host_named:?}; the build jail admits those by \
             directory prefix, and only tools ral bundles (which have no path) are listed"
        );
        for prefix in reads(&fs_of(&layer)) {
            assert!(
                !prefix.payload.starts_with("/h"),
                "confined fs prefix {prefix:?} reaches into home: build jail must not"
            );
        }
    }

    /// The one difference from `reasonable`: the working tree is readable but
    /// not writable.  Guards against `cwd` creeping back into `write`.
    #[cfg(unix)]
    #[test]
    fn read_only_does_not_write_cwd() {
        let home = host_home();
        let resolver = resolver_at(&home, "/work/proj");
        let fs = fs_of(&load("read-only", READ_ONLY_RAL, &resolver));
        assert!(
            !fs.write.contains(&absolute("/work/proj")),
            "read-only must not write the working tree"
        );
        assert!(
            fs.read.contains(&absolute("/work/proj")),
            "read-only must read the working tree"
        );
    }

    #[test]
    fn dangerous_is_root() {
        let resolver = resolver_at(&host_home(), std::env::temp_dir());
        assert_eq!(
            load("dangerous", DANGEROUS_RAL, &resolver),
            Grant::<Resolved>::root()
        );
    }

    /// `xdg-bin` resolves to `${XDG_BIN_HOME:-~/.local/bin}` and must land in
    /// the grant's `dirs`, where directory keys live.
    #[cfg(unix)]
    #[test]
    fn reasonable_carries_xdg_bin_subpath_in_exec() {
        let home = host_home();
        let resolver = resolver_at(&home, "/");
        let exec = exec_of(&load("reasonable", REASONABLE_RAL, &resolver));
        let xdg_bin = resolved(&xdg(XdgKind::Bin, "."), &resolver);
        assert!(
            exec.allow.contains(&dir_key(xdg_bin.as_str())),
            "reasonable should list the resolved xdg-bin ({}) in exec dirs",
            xdg_bin.as_str()
        );
    }

    /// The per-invocation working tree and scratch reach both halves
    /// of the policy: directory keys in `exec`, plain sigils in `fs`.
    #[cfg(unix)]
    #[test]
    fn minimal_and_reasonable_carry_cwd_and_scratch_sigils() {
        let home = host_home();
        let cwd = Path::new("/work/proj");
        let resolver = resolver_at(&home, cwd);
        let tokens = [cwd.to_path_buf(), scratch()].map(|p| p.to_string_lossy().into_owned());
        for (name, text) in [("minimal", MINIMAL_RAL), ("reasonable", REASONABLE_RAL)] {
            let layer = load(name, text, &resolver);
            let exec = exec_of(&layer);
            for token in &tokens {
                assert!(
                    exec.allow.contains(&dir_key(token)),
                    "{name} exec missing resolved {token}"
                );
            }
            let fs = fs_of(&layer);
            for token in &tokens {
                let place = absolute(token);
                assert!(reads(&fs).contains(&&place), "{name} fs reads miss {token}");
                assert!(fs.write.contains(&place), "{name} fs.write missing {token}");
            }
        }
    }

    /// A fixture outside the admitted scratch, on every host.
    #[cfg(unix)]
    fn outside_tmp() -> tempfile::TempDir {
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("a fixture dir beside the crate")
    }

    /// End-to-end: once resolve rewrites `cwd` into the working directory, a
    /// path-style exec beneath it is admitted.
    #[cfg(unix)]
    #[test]
    fn resolution_admits_relative_exec_under_cwd_sigil() {
        let work = outside_tmp();
        let tree = ral_core::test_helper::Tree::lay(work.path(), ["/configure"]);
        let resolver = resolver_at(&host_home(), tree.root());
        let layer = load("minimal", MINIMAL_RAL, &resolver);

        assert!(
            admits(layer, &tree.at("/configure")),
            "./configure under `cwd` must be admitted"
        );
    }

    /// The selector names `text`'s `exec` allow list targets as `` `dir `NAME ``,
    /// read from the evaluated profile before it is decoded and resolved.
    fn dir_selectors(text: &str) -> std::collections::BTreeSet<String> {
        use ral_core::{Value, View};
        let mut shell = ral_core::test_helper::core_shell();
        let profile = ral_core::shell::load::evaluate_closed(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut shell,
            text,
            &SourceOrigin::named("<test-profile:selectors>"),
            None,
        )
        .unwrap_or_else(|e| panic!("profile failed to evaluate: {e:?}"));
        fn field<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
            match v.view() {
                View::Map(m) => m.get(k),
                _ => None,
            }
        }
        let allow = field(&profile, "exec")
            .and_then(|exec| field(exec, "allow"))
            .expect("the profile has an exec allow list");
        let View::List(targets) = allow.view() else {
            panic!("exec allow is a list");
        };
        targets
            .iter()
            .filter_map(|t| match t.view() {
                View::Variant { label, payload } if &**label == "dir" => Some(payload),
                _ => None,
            })
            .filter_map(|inner| match inner.view() {
                View::Variant { label, payload } if payload.is_unit() => Some(label.to_string()),
                _ => None,
            })
            .collect()
    }

    /// Every selector, `path` included, is listed under `dir`: read off the
    /// profile's own value, since what a selector expands to depends on the
    /// host, and a manager absent here would pass vacuously.
    #[test]
    fn reasonable_lists_every_selector() {
        use ral_core::authority::grant::freeze::Selector;
        let want = Selector::names().map(String::from).collect();
        assert_eq!(dir_selectors(REASONABLE_RAL), want);
    }

    /// The narrow profiles withhold the GPU, the wide ones leave it.
    #[cfg(unix)]
    #[test]
    fn the_narrow_profiles_withhold_the_gpu() {
        let resolver = resolver_at(&host_home(), "/work/proj");
        for (name, text, withheld) in [
            ("confined", CONFINED_RAL, true),
            ("minimal", MINIMAL_RAL, true),
            ("read-only", READ_ONLY_RAL, true),
            ("edit-only", EDIT_ONLY_RAL, true),
            ("reasonable", REASONABLE_RAL, false),
            ("dangerous", DANGEROUS_RAL, false),
        ] {
            let gpu = load(name, text, &resolver).written().grant.gpu;
            assert_eq!(gpu.is_some(), withheld, "{name}");
        }
    }

    /// A session writes no cache the user's own tools read.
    #[cfg(unix)]
    #[test]
    fn reasonable_and_minimal_write_no_user_cache() {
        let resolver = resolver_at(&host_home(), "/");
        let cache = resolved(&xdg(XdgKind::Cache, "."), &resolver);
        for (name, text) in [("minimal", MINIMAL_RAL), ("reasonable", REASONABLE_RAL)] {
            let fs = fs_of(&load(name, text, &resolver));
            assert!(
                !fs.write.contains(&absolute(cache.as_str())),
                "{name} must not write {}",
                cache.as_str()
            );
        }
    }

    /// Both admit `git` and read `~/.gitconfig`, so a commit works without
    /// `--extend`.  Push and signed commits still don't: their credential
    /// and signing helpers need `~/.ssh` and `~/.gnupg`, which the fs grant
    /// leaves unreadable.
    #[cfg(unix)]
    #[test]
    fn reasonable_and_read_only_admit_git() {
        let home = host_home();
        let resolver = resolver_at(&home, "/");
        let gitconfig = resolved(&PathBase::Home.path(".gitconfig"), &resolver);
        for (name, text) in [("reasonable", REASONABLE_RAL), ("read-only", READ_ONLY_RAL)] {
            let layer = load(name, text, &resolver);
            if let Some(git) = host_real("git") {
                assert!(
                    exec_of(&layer).allow.contains(&name_key("git")),
                    "{name} should name git"
                );
                assert!(admits(layer.clone(), &git), "{name} should admit git");
            }
            assert!(
                reads(&fs_of(&layer)).contains(&&absolute(gitconfig.as_str())),
                "{name} should add resolved ~/.gitconfig ({}) to read prefixes",
                gitconfig.as_str()
            );
        }
    }

    /// `minimal` lists no Homebrew tree and `system` carries none, so brew
    /// tools stay opt-in, and the git extension is the opt-in — its bare
    /// `git` is whichever git the host `PATH` finds.  The cwd must not be `/`,
    /// or the ``dir `cwd .`` allow would admit everything.
    #[cfg(unix)]
    #[test]
    fn minimal_admits_system_git_not_homebrew() {
        let home = host_home();
        let elsewhere = outside_tmp();
        let tree = ral_core::test_helper::Tree::lay(elsewhere.path(), ["/opt/homebrew/bin/git"]);
        let resolver = resolver_at(&home, "/work");
        assert!(
            !admits(
                load("minimal", MINIMAL_RAL, &resolver),
                &tree.at("/opt/homebrew/bin/git")
            ),
            "minimal does not admit a Homebrew git: brew trees are opt-in"
        );
        // `system` names `/usr/bin` itself, so the system git is judged where it is.
        if ral_core::path::exists("/usr/bin/git") {
            assert!(
                admits(load("minimal", MINIMAL_RAL, &resolver), "/usr/bin/git"),
                "minimal admits the system git via the /usr/bin/ subpath"
            );
        } else {
            eprintln!("skipped: /usr/bin/git is absent on this host");
        }
        let extended = load("minimal", MINIMAL_RAL, &resolver).extend(extension(
            "git-ext",
            GIT_EXTENSION_RAL,
            &resolver,
        ));
        if let Some(git) = host_real("git") {
            assert!(
                exec_of(&extended).allow.contains(&name_key("git")),
                "the git extension names git"
            );
            assert!(
                admits(extended, &git),
                "the git extension's `name git` carries the host's git, wherever it lives"
            );
        }
    }

    /// The extension extends `minimal` — gitconfig readable, `git` admitted —
    /// while `reasonable`'s credential denies survive: extending an fs layer
    /// unions deny sets, so a veto sticks without the overlay re-stating it, which is
    /// what lets an overlay stay purely additive.  Both sides resolve against
    /// the same home, so their `xdg-config` places coincide.
    #[cfg(unix)]
    #[test]
    fn git_extension_extends_into_git_capable_profile() {
        let home = host_home();
        let resolver = resolver_at(&home, "/");
        let gitconfig = resolved(&PathBase::Home.path(".gitconfig"), &resolver);
        let xdg_config_git = resolved(&xdg(XdgKind::Config, "git"), &resolver);

        let extended_minimal = load("minimal", MINIMAL_RAL, &resolver).extend(extension(
            "git-extension",
            GIT_EXTENSION_RAL,
            &resolver,
        ));
        if host_real("git").is_some() {
            assert!(exec_of(&extended_minimal).allow.contains(&name_key("git")));
        }
        let fs = fs_of(&extended_minimal);
        assert!(
            reads(&fs).contains(&&absolute(gitconfig.as_str())),
            "extending minimal should add ~/.gitconfig"
        );
        assert!(
            reads(&fs).contains(&&absolute(xdg_config_git.as_str())),
            "extending minimal should add xdg-config git"
        );

        let extended_reasonable = load("reasonable", REASONABLE_RAL, &resolver).extend(extension(
            "git-extension",
            GIT_EXTENSION_RAL,
            &resolver,
        ));
        let fs = fs_of(&extended_reasonable);
        for denied in ["gh", "op", "gcloud"] {
            let resolved = resolved(&xdg(XdgKind::Config, denied), &resolver);
            assert!(
                fs.deny.contains(&absolute(resolved.as_str())),
                "extending reasonable should preserve xdg-config {denied} deny ({})",
                resolved.as_str()
            );
        }
    }

    /// A positive extension reaches a target the profile never listed, and an
    /// area it does not name stays as the profile left it.
    #[cfg(unix)]
    #[test]
    fn a_positive_extension_of_an_unlisted_target_is_admitted() {
        let home = host_home();
        let resolver = resolver_at(&home, "/work");
        let tool = object(&std::path::PathBuf::from(&home).join("unlisted-tool"));
        let minimal = load("minimal", MINIMAL_RAL, &resolver);
        assert!(!admits(minimal.clone(), &tool), "{tool} is not minimal's");
        let extended = minimal.extend(extension(
            "home-dir",
            "return [exec: [allow: [`dir `home .]]]",
            &resolver,
        ));
        assert!(
            admits(extended, &tool),
            "the extension names {tool}'s folder"
        );
    }

    /// An exclusion wins over every allowance: an exact file or a deeper
    /// directory in an extension does not reopen `minimal`'s `bash`.
    #[cfg(unix)]
    #[test]
    fn neither_an_exact_file_nor_a_deeper_directory_reopens_an_exclusion() {
        let resolver = resolver_at(&host_home(), "/work");
        for source in [
            "return [exec: [allow: [`absolute /usr/bin/bash]]]",
            "return [exec: [allow: [`dir `absolute /usr/bin]]]",
        ] {
            let extended = load("minimal", MINIMAL_RAL, &resolver)
                .extend(extension("reopen", source, &resolver));
            assert!(
                !admits(extended, "/usr/bin/bash"),
                "`{source}` must not reopen the `name bash` exclusion"
            );
        }
    }

    /// Verb lists join by union: a profile cannot withhold a verb against an
    /// extension.
    #[cfg(unix)]
    #[test]
    fn verbs_join_by_union() {
        use ral_core::authority::policy::{Flag, ShellVerb};
        use ral_core::test_helper::{layer, stack};
        let resolver = resolver_at(&host_home(), "/work");
        let profile = layer(Grant {
            shell: Some([ShellVerb::Chdir].into()),
            ..Grant::default()
        });
        let detach = Flag::Shell(ShellVerb::Detach);
        assert!(!stack([profile.clone()]).permits(detach));
        let extended = profile.extend(extension("verbs", "return [shell: [`detach]]", &resolver));
        assert!(stack([extended]).permits(detach));
    }

    /// A profile that omits exec but restricts fs, extended with a run allowance
    /// beside `every`: the ceiling keeps the allowance and reads what it
    /// names.  The program sits in a scratch dir, outside the system reads.
    #[cfg(unix)]
    #[test]
    fn a_run_allowance_beside_every_is_readable_under_an_fs_only_profile() {
        let resolver = resolver_at(&host_home(), "/work");
        let profile = ral_core::test_helper::layer(Grant {
            fs: Some(FsTable {
                read: vec![PathBase::Absolute.path("/work")],
                ..FsTable::default()
            }),
            ..Grant::default()
        });
        let dir = tempfile::tempdir().expect("scratch dir");
        let tool = dir.path().join("tool");
        std::fs::write(&tool, "#!/bin/sh\n").expect("write the tool");
        let tool = object(&tool);
        assert!(
            !admits(profile.clone(), &tool),
            "{tool} is outside the reads"
        );
        let extended = profile.extend(extension(
            "tool",
            &format!("return [exec: [allow: [`absolute {tool}]]]"),
            &resolver,
        ));
        assert!(admits(extended, &tool), "the allowance reads what it names");
    }

    /// `system` must expand to an allowance for every live tool root —
    /// merely finding the key would pass on a deny too, which is the whole
    /// point.  Ungated, since the expansion is the host's own and the
    /// assertion holds either way.
    #[test]
    fn every_exec_profile_admits_live_system_tool_roots() {
        let home = host_home();
        // Absolute on every platform, unlike the `/work` literal the
        // `cfg(unix)`-gated tests use — Windows reads that as rootless.
        let cwd = std::env::temp_dir();
        let resolver = resolver_at(&home, cwd);
        let roots = ral_core::authority::grant::toolchains::expand(
            ral_core::authority::grant::toolchains::Toolchain::System,
            Some(&home),
        )
        .expect("the system roots expand");
        for (name, text) in [
            ("reasonable", REASONABLE_RAL),
            ("edit-only", EDIT_ONLY_RAL),
            ("read-only", READ_ONLY_RAL),
            ("minimal", MINIMAL_RAL),
            ("confined", CONFINED_RAL),
        ] {
            let exec = exec_of(&load(name, text, &resolver));
            for root in &roots {
                let key = dir_key(ral_core::path::utf8(root).unwrap());
                assert!(
                    exec.allow.contains(&key),
                    "{name} should allow the live system tool root {key}"
                );
            }
        }
    }

    /// A bundled tool (`ral_core::uutils`) is spawned by bare name and never
    /// resolved on disk, so a directory prefix can never admit one: a profile
    /// that omits one leaves an agent unable to run it. Every profile a *spawn*
    /// may name must therefore settle each bundled tool by literal — `allow`
    /// or `deny`, but never silence, which denies it with no decision recorded.
    /// The profiles are the [`Profile::spawnable`] ones.
    #[test]
    fn every_grantable_profile_settles_the_bundled_tools() {
        let home = host_home();
        let cwd = std::env::temp_dir();
        let resolver = resolver_at(&home, cwd);
        for profile in Profile::VARIANTS
            .iter()
            .filter(|profile| profile.spawnable())
        {
            let (name, text) = (profile.to_string(), profile.source());
            let exec = exec_of(&load(&name, text, &resolver));
            let unsettled: Vec<&str> = ral_core::uutils::bundled_tools()
                .into_iter()
                .filter(|tool| {
                    let key = name_key(tool);
                    !exec.allow.contains(&key) && !exec.deny.contains(&key)
                })
                .collect();
            assert!(
                unsettled.is_empty(),
                "{name} leaves these bundled tools unnamed: a bare name matches no prefix, \
                 so silence makes them unrunnable: {unsettled:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn all_profiles_evaluate_and_resolve_against_linux_guest_resolver() {
        let cwd = CwdPath::new(PathBuf::from("/work")).expect("/work is absolute on Unix");
        // Empty overrides select the guest's XDG defaults, not the runner's paths.
        let env = EnvVars::from_pairs(
            std::iter::once(("HOME", "/tmp/home"))
                .chain(XdgKind::VARIANTS.iter().map(|kind| (kind.env_var(), ""))),
        )
        .unwrap();
        let resolver = GrantResolver::at(env, cwd).with_scratch(Some("/tmp"));
        for &profile in Profile::VARIANTS {
            let grant = profile_grant(profile)
                .unwrap_or_else(|e| panic!("profile_grant({profile}) failed: {e:?}"));
            let _layer = grant
                .resolve(&format!("capability file <built-in:{profile}>"), &resolver)
                .unwrap_or_else(|e| panic!("resolving {profile} failed: {e:?}"));
        }
    }

    /// A profile is spelled one way: on the wire, by `Display`, and by `parse_profile`.
    #[test]
    fn a_profile_serializes_in_the_spelling_parse_profile_reads() {
        for &profile in Profile::VARIANTS {
            let json = serde_json::to_string(&profile).unwrap();
            assert_eq!(json, format!("\"{profile}\""));
            assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), profile);
            assert_eq!(parse_profile(&profile.to_string()).unwrap(), profile);
        }
    }

    #[test]
    fn all_profiles_profile_value_decode_on_every_host() {
        let home = host_home();
        let cwd = std::env::temp_dir();
        let resolver = resolver_at(&home, cwd);
        for &profile in Profile::VARIANTS {
            let grant = profile_grant(profile)
                .unwrap_or_else(|e| panic!("profile_grant({profile}) failed: {e:?}"));
            let _layer = grant
                .resolve(&format!("capability file <built-in:{profile}>"), &resolver)
                .unwrap_or_else(|e| panic!("resolving {profile} failed: {e:?}"));
        }
    }
}
