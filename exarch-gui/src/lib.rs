//! Exarch desktop product descriptor connecting `desktop` to `exarch`.

use desktop::{Product, ProfileDescriptor, ProfileId, RuntimeMode, StartOptions, TerritoryPolicy};
use exarch::app::EXARCH;
use exarch::policy::Base;
use exarch::prompt::EditScheme;
use exarch::provider::identity::Login;
use ral_core::egress::NetPolicy;
use ral_core::io::terminal::TerminalState;
use ral_core::path::XdgKind;
use std::collections::HashSet;
use std::path::PathBuf;
use vm_manager::RootfsFlavor;

pub static PROFILES: &[ProfileDescriptor] = &[
    ProfileDescriptor {
        id: ProfileId::Reasonable,
        label: "Reasonable",
        summary: "Standard workspace capabilities with git, toolchains, and package caches confined to the workspace and scratch.",
    },
    ProfileDescriptor {
        id: ProfileId::EditOnly,
        label: "Edit Only",
        summary: "Workspace edits permitted without spawning external tools outside bundled utilities.",
    },
    ProfileDescriptor {
        id: ProfileId::ReadOnly,
        label: "Read Only",
        summary: "Inspection only; all workspace folders remain read-only.",
    },
    ProfileDescriptor {
        id: ProfileId::Minimal,
        label: "Minimal",
        summary: "Tightly restricted workspace read/write and bare execution surface.",
    },
    ProfileDescriptor {
        id: ProfileId::Confined,
        label: "Confined",
        summary: "Workspace-only access with outbound networking disabled.",
    },
    ProfileDescriptor {
        id: ProfileId::Dangerous,
        label: "Dangerous",
        summary: "Ambient host authority without capability confinement.",
    },
];

fn profile_base(opts: StartOptions) -> Base {
    opts.profile.unwrap_or(ProfileId::Reasonable).base()
}

pub static PRODUCT: Product = Product {
    slug: "exarch",
    name: "Exarch",
    tagline: "Coding workspace agent over local or isolated VM folders.",
    app: EXARCH,
    config_file: "config.ral",
    config_label: "configuration",
    territory: TerritoryPolicy::Workspace,
    rootfs: RootfsFlavor::Dev,
    live_pages: false,
    diff_review: true,
    mid_session_model_switch: true,
    default_runtime: RuntimeMode::Host,
    default_profile: Some(ProfileId::Reasonable),
    profiles: PROFILES,
    logins: &Login::ALL,
    think_tool: false,
    allow_schedule: false,
    vm_ceiling: |opts| exarch::policy::base_value(profile_base(*opts)).map_err(|e| e.to_string()),
    net_policy: |opts| {
        if matches!(profile_base(*opts), Base::Confined) {
            Ok(NetPolicy {
                hosts: HashSet::new(),
                search: false,
            })
        } else {
            exarch::net_policy::load()
        }
    },
    host_workspace: |opts, shared, scratch| {
        let base = profile_base(*opts);
        let folders: Vec<(PathBuf, bool)> = shared
            .values()
            .map(|s| (s.folder.clone(), s.read_only))
            .collect();
        exarch::policy::for_workspace(base, &folders, scratch).map_err(|e| e.to_string())
    },
    vm_prompt: |opts, shared| {
        let base = profile_base(*opts);
        let host_paths: Vec<PathBuf> = shared.values().map(|s| s.folder.clone()).collect();
        let cfg = EXARCH.xdg_dir(XdgKind::Config);
        exarch::prompt::assemble_guest(
            &[],
            &host_paths,
            cfg.as_deref(),
            true,
            EditScheme::Hash,
            matches!(base, Base::Confined),
        )
    },
    host_prompt: |_, shared, grants, cwd| {
        let boot_floor = ral_core::Runtime::bare(TerminalState::default())
            .map_err(|e| e.with_context("exarch-gui cannot start").plain())?;
        let cfg = EXARCH.xdg_dir(XdgKind::Config);
        let folders: Vec<(&std::path::Path, bool)> = shared
            .values()
            .map(|s| (s.folder.as_path(), s.read_only))
            .collect();
        exarch::prompt::assemble_workspace(
            &[],
            &exarch::policy::Invocation {
                stack: grants.clone(),
                restricts: Vec::new(),
            },
            boot_floor.baseline(),
            EXARCH,
            cwd,
            &folders,
            cfg.as_deref(),
            true,
            EditScheme::Hash,
        )
    },
};

#[must_use]
pub fn product() -> &'static Product {
    &PRODUCT
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use exarch::app::Scratch;
    use ral_core::authority::policy::{Flag, FsOp, Net, ShellVerb};
    use std::collections::BTreeMap;
    use vm_manager::{FolderName, Share};

    #[test]
    fn all_profiles_normalize_and_build_vm_ceilings_and_host_stacks() {
        let p = product();
        assert_eq!(p.slug, "exarch");
        let tmp = tempfile::tempdir().expect("workshop");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("repo");
        let scratch = Scratch::for_test(EXARCH, "exarch-gui-profiles").expect("scratch");
        let runtime_floor = ral_core::test_helper::core_runtime();
        let mut shared = BTreeMap::new();
        shared.insert(
            FolderName::new("repo".into()).unwrap(),
            Share {
                folder: repo.clone(),
                read_only: false,
            },
        );

        for id in [
            ProfileId::Reasonable,
            ProfileId::EditOnly,
            ProfileId::ReadOnly,
            ProfileId::Minimal,
            ProfileId::Confined,
            ProfileId::Dangerous,
        ] {
            for runtime in [RuntimeMode::Host, RuntimeMode::Vm] {
                let opts = StartOptions {
                    runtime,
                    profile: Some(id),
                };
                let norm = p.normalize_options(opts).expect("valid option");
                assert_eq!(norm.profile, Some(id));
                assert_eq!(p.forces_read_only(&opts), id == ProfileId::ReadOnly);

                let ceiling = (p.vm_ceiling)(&opts);
                assert!(ceiling.is_ok(), "vm_ceiling failed for {id:?}");

                let net = (p.net_policy)(&opts).expect("net_policy succeeds");
                if id == ProfileId::Confined {
                    assert!(net.hosts.is_empty());
                    assert!(!net.search);
                }

                let (grants, cwd) =
                    (p.host_workspace)(&opts, &shared, &scratch).expect("host_workspace succeeds");
                if id != ProfileId::Dangerous {
                    assert!(
                        !grants.permits(Flag::Shell(ShellVerb::Detach)),
                        "{id:?} must withhold Detach in host workspace"
                    );
                    assert!(
                        !grants.fs_is_top() && !grants.exec_is_top(),
                        "{id:?} must keep credential isolation"
                    );
                }
                if id == ProfileId::Confined {
                    assert_eq!(grants.net(), Some(Net::Offline));
                }
                let trace = ral_core::test_helper::trace(repo.join("file.rs"));
                assert!(grants.admits_fs(runtime_floor.baseline(), FsOp::Read, &trace));
                assert_eq!(
                    grants.admits_fs(runtime_floor.baseline(), FsOp::Write, &trace),
                    id != ProfileId::ReadOnly,
                    "{id:?} write expectation mismatch"
                );

                let prompt = if runtime == RuntimeMode::Host {
                    (p.host_prompt)(&opts, &shared, &grants, &cwd)
                } else {
                    (p.vm_prompt)(&opts, &shared)
                };
                assert!(prompt.is_ok(), "prompt failed for {id:?} {runtime:?}");
                if runtime == RuntimeMode::Host {
                    let prompt = prompt.unwrap();
                    assert!(prompt.contains("# The folders"));
                    assert!(prompt.contains(&ral_core::path::shown(cwd.as_path())));
                }
            }
        }
    }
}
