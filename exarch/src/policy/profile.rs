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
use ral_core::authority::grant::value::{Grant, listed};
use ral_core::error::Error;
use ral_core::fact::Reason;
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

    /// Whether a folder the user marks read-only is held so: by the machine's mount,
    /// else by the profile's grant, which `dangerous` does not make.
    pub fn holds_read_only(self, machine: bool) -> bool {
        machine || self != Self::Dangerous
    }

    /// Whether a shared folder is held read-only, where the user `asked` for that or not.
    #[cfg(feature = "vm")]
    pub(crate) fn holds(self, asked: bool, machine: bool) -> bool {
        asked && self.holds_read_only(machine) || self.confines_writes()
    }

    /// Whether this profile forces every shared folder read-only.
    pub fn confines_writes(self) -> bool {
        matches!(self, Self::ReadOnly)
    }

    /// Whether a session under this profile has no network at all.
    pub fn offline(self) -> bool {
        matches!(self, Self::Confined)
    }

    /// Whether a guest's `apt install` works under this profile: online, and
    /// free to run `apt-get`.
    pub(crate) fn installs(self) -> bool {
        !self.offline() && !matches!(self, Self::ReadOnly)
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

/// The grant that an exarchate starts from: `profile.source()` evaluated, giving no
/// variable but under `dangerous`, the lattice's top.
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
    let mut shell = ral_core::Builtins::default()
        .shell(TerminalState::default(), root)
        .map_err(|e| e.with_context(format!("{what} cannot load")))?;
    let origin = SourceOrigin::named(format!("<built-in:{profile}>"));
    let loaded = super::load::load(&what, || {
        ral_core::shell::load::profile::load_capabilities_from_str(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut shell,
            profile.source(),
            &origin,
        )
    });
    let mut grant = loaded.map_err(|e| match e {
        ral_core::shell::load::LoadError::Run(ral_core::shell::runtime::Break::Error(err)) => err,
        other => unreachable!(
            "built-in profile '{profile}' must compile and settle:\n{}",
            other.plain()
        ),
    })?;
    if profile != Profile::Dangerous {
        grant.allow.env = listed([]);
    }
    Ok(grant)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::authority::grant::freeze::{GrantResolver, WrittenPath};
    use ral_core::authority::grant::value::{Item, Target};
    use ral_core::environ::EnvVars;
    use ral_core::path::GrantSpelling;

    /// The place a grant writes for the resolved `path`.
    fn absolute(path: &str) -> WrittenPath {
        WrittenPath::from(&GrantSpelling::new(path))
    }

    /// The run target a grant writes for the directory `path`.
    fn dir_key(path: &str) -> Target {
        Target::Dir(absolute(path))
    }

    /// The programs `layer` writes under one side.
    fn programs(side: Option<Vec<Item<Target>>>) -> Vec<Target> {
        let one = |item| match item {
            Item::One(target) => Some(target),
            Item::Any => None,
        };
        side.into_iter().flatten().filter_map(one).collect()
    }

    /// The programs `layer` allows.
    fn exec_of(layer: &ral_core::authority::policy::Layer) -> Vec<Target> {
        let run = layer.written().allow.run;
        assert!(run.is_some(), "the layer names programs");
        programs(run)
    }

    /// The scratch every resolver here names; nothing is made in it.
    fn scratch() -> PathBuf {
        std::env::temp_dir().join("a-session-scratch")
    }

    fn resolver_at(cwd: impl Into<PathBuf>) -> GrantResolver {
        let env = EnvVars::from_pairs([("HOME", host_home())]).unwrap();
        let cwd = CwdPath::new(cwd.into()).unwrap();
        GrantResolver::at(env, cwd).with_scratch(Some(scratch().to_string_lossy()))
    }

    fn host_home() -> String {
        ral_core::host::home().expect("the profiles name places under HOME")
    }

    fn layer(profile: Profile, resolver: &GrantResolver) -> ral_core::authority::policy::Layer {
        profile_grant(profile)
            .and_then(|grant| grant.resolve(&format!("{profile}"), resolver))
            .unwrap_or_else(|e| panic!("{profile}: {e:?}"))
    }

    fn exec_profiles() -> impl Iterator<Item = Profile> {
        let all = Profile::VARIANTS.iter().copied();
        all.filter(|profile| *profile != Profile::Dangerous)
    }

    /// On Windows a Unix literal such as `/usr/local/bin` is a dead grant.
    #[test]
    fn every_profile_resolves_on_every_host_and_dangerous_is_root() {
        let resolver = resolver_at(std::env::temp_dir());
        for &profile in Profile::VARIANTS {
            let top = layer(profile, &resolver) == ral_core::authority::policy::Layer::root();
            assert_eq!(top, profile == Profile::Dangerous, "{profile}");
        }
    }

    /// Read before it is resolved: a manager absent from this host expands to
    /// nothing.
    #[test]
    fn reasonable_lists_every_selector() {
        use ral_core::authority::grant::freeze::Selector;
        let exec = programs(profile_grant(Profile::Reasonable).unwrap().allow.run);
        for name in Selector::names() {
            let selector = Target::Select(name.parse().unwrap());
            assert!(exec.contains(&selector), "{name}");
        }
    }

    #[test]
    fn every_exec_profile_admits_live_system_tool_roots() {
        use ral_core::authority::grant::freeze::Selector;
        use ral_core::authority::grant::toolchains::{Toolchain, expand};
        let resolver = resolver_at(std::env::temp_dir());
        let roots = expand(Toolchain::System, Some(&host_home())).unwrap();
        for profile in exec_profiles() {
            let exec = exec_of(&layer(profile, &resolver));
            for root in &roots {
                let key = match ral_core::path::utf8(root).unwrap() {
                    // Written as the selector that allows them.
                    "/usr/lib" | "/usr/lib64" | "/usr/share" => {
                        Target::Select(Selector::Toolchain(Toolchain::System))
                    }
                    root => dir_key(root),
                };
                assert!(exec.contains(&key), "{profile}: {root:?}");
            }
        }
    }

    /// A profile names a hundred programs, a `PATH` of Windows has near a hundred folders, and a
    /// name there has a dozen spellings.
    #[test]
    fn a_program_that_is_nowhere_costs_no_walk() {
        use ral_core::authority::grant::value::Side;
        let folders = tempfile::tempdir().unwrap();
        let path = folders.path().to_str().unwrap();
        let env = EnvVars::from_pairs([("HOME", &*host_home()), ("PATH", path)]).unwrap();
        let resolver = GrantResolver::at(env, CwdPath::new(folders.path().into()).unwrap());
        let walked = |names: u32| {
            let side = || Side {
                run: listed((0..names).map(|n| Target::Name(format!("ral-nowhere-{n}")))),
                ..Side::default()
            };
            let (allow, deny) = (side(), side());
            let before = ral_core::test_access::walk_steps();
            (Grant { allow, deny }).resolve("test", &resolver).unwrap();
            ral_core::test_access::walk_steps() - before
        };
        assert!(walked(1) > walked(0), "control: the folder is walked");
        assert_eq!(walked(100), walked(1));
    }

    /// A bundled tool has no path, so no directory admits it: a profile that
    /// names it nowhere makes it unrunnable without having decided to.
    #[test]
    fn every_spawnable_profile_settles_the_bundled_tools() {
        let resolver = resolver_at(std::env::temp_dir());
        for profile in exec_profiles().filter(|profile| profile.spawnable()) {
            let layer = layer(profile, &resolver);
            let (allow, deny) = (exec_of(&layer), programs(layer.written().deny.run));
            let settled = |tool: &&str| {
                let key = Target::Name((*tool).into());
                allow.contains(&key) || deny.contains(&key)
            };
            let unsettled = ral_core::uutils::bundled_tools().filter(|tool| !settled(tool));
            assert_eq!(unsettled.collect::<Vec<_>>(), [""; 0], "{profile}");
        }
    }

    #[test]
    fn a_profile_serializes_in_the_spelling_parse_profile_reads() {
        for &profile in Profile::VARIANTS {
            let json = serde_json::to_string(&profile).unwrap();
            assert_eq!(json, format!("\"{profile}\""));
            assert_eq!(parse_profile(&profile.to_string()).unwrap(), profile);
        }
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use ral_core::authority::grant::freeze::PathBase;
        use ral_core::authority::grant::value::{Side, listed};
        use ral_core::authority::policy::{Flag, ShellVerb};
        use ral_core::path::XdgKind;
        use ral_core::test_helper::{Tree, core_shell, stack, trace};
        use std::path::Path;

        /// Collect explicit paths from the list.
        fn places(list: Option<Vec<Item<WrittenPath>>>) -> Vec<WrittenPath> {
            let one = |item| match item {
                Item::One(place) => Some(place),
                Item::Any => None,
            };
            list.into_iter().flatten().filter_map(one).collect()
        }

        /// Collect readable paths, including writable paths.
        fn reads(grant: &Grant) -> Vec<WrittenPath> {
            let allow = &grant.allow;
            places(allow.read.clone())
                .into_iter()
                .chain(places(allow.write.clone()))
                .collect()
        }

        fn extend(
            profile: ral_core::authority::policy::Layer,
            source: &str,
        ) -> ral_core::authority::policy::Layer {
            let extension = ral_core::shell::load::profile::load_capabilities_from_str(
                &ral_core::shell::runtime::Mooring::adrift(),
                &mut core_shell(),
                source,
                &SourceOrigin::named("<test-extension>"),
            );
            let extension = extension.unwrap_or_else(|e| panic!("{source}: {e:?}"));
            let resolver = resolver_at("/work");
            profile.extend(extension.resolve_extension("test", &resolver).unwrap())
        }

        /// Resolve `place` and express it as an absolute grant path.
        fn resolved(place: &WrittenPath) -> WrittenPath {
            let spelling = resolver_at("/work").resolve_path(place).unwrap();
            absolute(spelling.unwrap().as_str())
        }

        fn xdg(kind: XdgKind, sub: &str) -> WrittenPath {
            resolved(&PathBase::Xdg(kind).path(sub))
        }

        /// The real path of the file at `path`, as the exec guard judges it.
        fn object(path: &Path) -> String {
            trace(path).real().to_string()
        }

        /// Whether `layer` admits running the file whose real path is `real`.
        fn admits(layer: &ral_core::authority::policy::Layer, real: &str) -> bool {
            core_shell().with_layer(layer.clone(), |shell| {
                ral_core::test_access::admits_file(shell, real)
            })
        }

        /// The real path of the host's git, if it has one.
        fn host_git() -> Option<String> {
            let path = std::env::var("PATH").ok()?;
            Some(object(&ral_core::path::locate("git", Some(&path), None)?))
        }

        #[test]
        fn a_profile_is_walked_once() {
            let resolver = resolver_at("/");
            let walked = |resolve: &dyn Fn()| {
                let before = ral_core::test_access::walk_steps();
                resolve();
                ral_core::test_access::walk_steps() - before
            };
            let grant = profile_grant(Profile::Reasonable).unwrap();
            let evaluated = walked(&|| drop(profile_grant(Profile::Reasonable).unwrap()));
            let resolved = walked(&|| drop(grant.clone().resolve("<once>", &resolver).unwrap()));
            assert!(resolved > evaluated);
            let whole = walked(&|| drop(layer(Profile::Reasonable, &resolver)));
            assert_eq!(whole, evaluated + resolved);
        }

        /// Under the environment that each kind of far engine is sent, and none of this host's.
        #[cfg(feature = "vm")]
        #[test]
        fn every_profile_resolves_on_another_machine() {
            let shared_scratch =
                ral_core::path::RemotePath::from_static("/far/.cache/exarch/places/run");
            for (home, sent) in [
                (guest_abi::layout::HOME, crate::vm::root_env()),
                ("/far", crate::app::Scratch::remote_env(&shared_scratch)),
            ] {
                let unset = XdgKind::VARIANTS.iter().map(|kind| (kind.env_var(), ""));
                let sent = sent.iter().map(|(name, value)| (&*name.0, &**value));
                let env = std::iter::once(("HOME", home)).chain(unset).chain(sent);
                let env = EnvVars::from_pairs(env).unwrap();
                let scratch = env.get(crate::app::SCRATCH_VAR).map(str::to_owned);
                let cwd = CwdPath::new(PathBuf::from("/work")).unwrap();
                let resolver = GrantResolver::at(env, cwd).with_scratch(scratch);
                for &profile in Profile::VARIANTS {
                    layer(profile, &resolver);
                }
            }
        }

        #[test]
        fn a_profile_installs_exactly_where_it_is_online_and_runs_apt_get() {
            let apt_get = Target::Name("apt-get".into());
            for &profile in Profile::VARIANTS {
                let grant = profile_grant(profile).unwrap();
                let runs = !programs(grant.deny.run).contains(&apt_get);
                assert_eq!(
                    profile.installs(),
                    runs && grant.deny.net.is_none(),
                    "{profile}"
                );
            }
        }

        /// The build jail admits host programs by directory alone; the names it
        /// lists are of tools ral bundles, which have no path.
        #[test]
        fn confined_is_offline_reads_no_home_and_names_no_host_program() {
            let confined = layer(Profile::Confined, &resolver_at("/work/proj"));
            assert!(confined.written().deny.net.is_some());
            let bundled: Vec<_> = ral_core::uutils::bundleable_tools().collect();
            for target in exec_of(&confined) {
                match target {
                    Target::Name(name) => assert!(bundled.contains(&&*name), "{name}"),
                    Target::File(file) => panic!("{file:?} is a host program"),
                    _ => {}
                }
            }
            let home = host_home();
            for place in reads(&confined.written()) {
                assert!(!Path::new(&*place.payload).starts_with(&home), "{place:?}");
            }
        }

        #[test]
        fn each_profile_opens_the_working_tree_and_scratch_as_it_says() {
            let resolver = resolver_at("/work/proj");
            let scratch = scratch().to_string_lossy().into_owned();
            for (profile, writes_cwd, withholds_gpu) in [
                (Profile::Reasonable, true, false),
                (Profile::EditOnly, true, true),
                (Profile::ReadOnly, false, true),
                (Profile::Minimal, true, true),
                (Profile::Confined, true, true),
            ] {
                let layer = layer(profile, &resolver);
                let written = layer.written();
                let write = places(written.allow.write.clone());
                let cwd = absolute("/work/proj");
                assert!(reads(&written).contains(&cwd), "{profile}");
                assert_eq!(write.contains(&cwd), writes_cwd, "{profile}");
                assert!(write.contains(&absolute(&scratch)), "{profile}");
                let gpu = written.deny.gpu;
                assert_eq!(gpu.is_some(), withholds_gpu, "{profile}");
                // The user's own tools read their caches.
                assert!(!write.contains(&xdg(XdgKind::Cache, ".")), "{profile}");
                if matches!(profile, Profile::Reasonable | Profile::Minimal) {
                    let allow = exec_of(&layer);
                    for place in ["/work/proj", &scratch] {
                        assert!(allow.contains(&dir_key(place)), "{profile}: {place}");
                    }
                }
            }
        }

        #[test]
        fn a_program_in_the_working_tree_runs_and_the_users_own_do_in_reasonable() {
            // Outside the admitted scratch, on every host.
            let work = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
            let tree = Tree::lay(work.path(), ["/configure"]);
            let minimal = layer(Profile::Minimal, &resolver_at(tree.root()));
            assert!(admits(&minimal, &tree.at("/configure")));
            let reasonable = exec_of(&layer(Profile::Reasonable, &resolver_at("/")));
            let bin = Target::Dir(xdg(XdgKind::Bin, "."));
            assert!(reasonable.contains(&bin));
        }

        /// A commit works without `--extend`; a push or a signature needs
        /// `~/.ssh` or `~/.gnupg`, which no profile reads.
        #[test]
        fn git_runs_where_a_profile_or_the_git_extension_names_it() {
            const GIT_EXTENSION: &str = include_str!("../../examples/git.exarch.ral");
            let [reasonable, read_only, minimal] =
                [Profile::Reasonable, Profile::ReadOnly, Profile::Minimal]
                    .map(|profile| layer(profile, &resolver_at("/work")));
            let elsewhere = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
            let tree = Tree::lay(elsewhere.path(), ["/opt/homebrew/bin/git"]);
            assert!(!admits(&minimal, &tree.at("/opt/homebrew/bin/git")));

            let extended = extend(minimal, GIT_EXTENSION);
            let config = resolved(&PathBase::Home.path(".gitconfig"));
            for layer in [&reasonable, &read_only, &extended] {
                assert!(reads(&layer.written()).contains(&config));
                if let Some(git) = host_git() {
                    assert!(exec_of(layer).contains(&Target::Name("git".into())));
                    assert!(admits(layer, &git));
                }
            }
            // An extension only adds: `reasonable` still withholds credentials.
            let denied_places = places(extend(reasonable, GIT_EXTENSION).written().deny.read);
            for denied in ["gh", "op", "gcloud"] {
                assert!(
                    denied_places.contains(&xdg(XdgKind::Config, denied)),
                    "{denied}"
                );
            }
        }

        #[test]
        fn an_extension_admits_what_is_unlisted_but_reopens_no_exclusion() {
            let minimal = layer(Profile::Minimal, &resolver_at("/work"));
            let tool = object(&Path::new(&host_home()).join("unlisted-tool"));
            assert!(!admits(&minimal, &tool));
            let home = "return [allow: [run: [`dir `home .]]]";
            assert!(admits(&extend(minimal.clone(), home), &tool));
            for source in [
                "return [allow: [run: [`absolute /usr/bin/bash]]]",
                "return [allow: [run: [`dir `absolute /usr/bin]]]",
            ] {
                let extended = extend(minimal.clone(), source);
                assert!(!admits(&extended, "/usr/bin/bash"), "{source}");
            }
        }

        #[test]
        fn verbs_join_by_union() {
            let profile = ral_core::test_helper::layer(Grant {
                allow: Side {
                    shell: listed([ShellVerb::Chdir]),
                    ..Side::default()
                },
                ..Grant::default()
            });
            let detach = || Flag::Shell(ShellVerb::Detach);
            assert!(!stack([profile.clone()]).permits(detach()));
            let extended = extend(profile, "return [allow: [shell: [`detach]]]");
            assert!(stack([extended]).permits(detach()));
        }

        /// The profile restricts fs alone, so every program runs that it reads.
        #[test]
        fn an_extensions_program_is_readable_under_an_fs_only_profile() {
            let profile = ral_core::test_helper::layer(Grant {
                allow: Side {
                    read: listed([PathBase::Absolute.path("/work")]),
                    ..Side::default()
                },
                ..Grant::default()
            });
            let dir = tempfile::tempdir().unwrap();
            let tool = dir.path().join("tool");
            std::fs::write(&tool, "#!/bin/sh\n").unwrap();
            let tool = object(&tool);
            assert!(!admits(&profile, &tool));
            let source = format!("return [allow: [run: [`absolute {tool}]]]");
            assert!(admits(&extend(profile, &source), &tool));
        }
    }
}
