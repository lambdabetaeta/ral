//! Exarch's desktop product: coding workspaces on the host or in a VM, under a capability profile.

use desktop::{House, Product, RuntimeMode, Runtimes};
use exarch::app::EXARCH;
use exarch::policy::Profile;
use exarch::prompt::EditScheme;
use exarch::provider::identity::Login;
use exarch::vm::Folder;
use ral_core::io::terminal::TerminalState;
use std::path::{Path, PathBuf};
use vm_manager::RootfsFlavor;

pub const PRODUCT: Product = Product {
    name: "Exarch",
    tagline: "Coding workspace agent over local or isolated VM folders.",
    app: EXARCH,
    config_file: "config.ral",
    config_label: "configuration",
    house: House {
        admit: Folder::admit,
        host_workspace: |profile, shared, scratch| {
            let folders: Vec<(PathBuf, bool)> = shared
                .values()
                .map(|s| (s.folder.clone(), s.read_only))
                .collect();
            exarch::policy::for_workspace(chosen(profile)?, &folders, scratch)
                .map_err(|e| e.to_string())
        },
        host_prompt: |_, shared, grants, cwd| {
            let floor = ral_core::Runtime::bare(TerminalState::default()).map_err(|e| {
                e.with_context("the workspace's system prompt cannot be assembled")
                    .plain()
            })?;
            let folders: Vec<(&Path, bool)> = shared
                .values()
                .map(|s| (s.folder.as_path(), s.read_only))
                .collect();
            exarch::prompt::assemble_workspace(
                &[],
                grants,
                floor.baseline(),
                cwd,
                &folders,
                true,
                EditScheme::Hash,
            )
            .map(naming_files)
        },
    },
    rootfs: RootfsFlavor::Dev,
    live_pages: false,
    mid_session_model_switch: true,
    runtimes: Runtimes::Offered {
        default: RuntimeMode::Host,
    },
    profiles: &[
        Profile::Reasonable,
        Profile::EditOnly,
        Profile::ReadOnly,
        Profile::Minimal,
        Profile::Confined,
        Profile::Dangerous,
    ],
    logins: &Login::ALL,
    vm_ceiling: |opts| {
        exarch::policy::profile_grant(chosen(opts.profile)?).map_err(|e| e.to_string())
    },
    net_policy: |opts| exarch::net_policy::for_profile(chosen(opts.profile)?),
    vm_prompt: |opts, shared| {
        let host_paths: Vec<PathBuf> = shared.values().map(|s| s.folder.clone()).collect();
        exarch::prompt::assemble_guest(
            &[],
            &host_paths,
            true,
            EditScheme::Hash,
            chosen(opts.profile)?,
        )
        .map(naming_files)
    },
};

const NAME_FILES: &str = "When you finish a job, name the files you created, changed or deleted.";

fn naming_files(prompt: String) -> String {
    prompt + "\n\n" + NAME_FILES + "\n"
}

#[must_use]
pub fn product() -> &'static Product {
    &PRODUCT
}

/// The profile a conversation runs under: options reach a product normalized, so it is chosen.
fn chosen(profile: Option<Profile>) -> Result<Profile, String> {
    profile.ok_or_else(|| {
        "exarch-gui was handed start options without a capability profile; \
         desktop must normalize them before a session starts"
            .into()
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use desktop::StartOptions;
    use exarch::app::Scratch;
    use ral_core::authority::policy::{Flag, FsOp, Net, ShellVerb};
    use std::collections::BTreeMap;
    use vm_manager::{FolderName, Share};

    #[test]
    fn every_profile_builds_its_ceiling_policy_stack_and_prompt() {
        let p = product();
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

        for &id in p.profiles {
            for runtime in [RuntimeMode::Host, RuntimeMode::Vm] {
                let opts = p
                    .normalize_options(StartOptions {
                        runtime,
                        profile: Some(id),
                    })
                    .expect("an offered profile");

                assert!((p.vm_ceiling)(&opts).is_ok(), "vm_ceiling failed for {id}");

                let net = (p.net_policy)(&opts).expect("net_policy succeeds");
                if id == Profile::Confined {
                    assert!(net.hosts.is_empty());
                    assert!(!net.search);
                }

                let (grants, cwd) = (p.house.host_workspace)(opts.profile, &shared, &scratch)
                    .expect("host_workspace succeeds");
                if id != Profile::Dangerous {
                    assert!(
                        !grants.permits(Flag::Shell(ShellVerb::Detach)),
                        "{id} must withhold Detach in host workspace"
                    );
                    assert!(
                        !grants.fs_is_top() && !grants.exec_is_top(),
                        "{id} must keep credential isolation"
                    );
                }
                if id == Profile::Confined {
                    assert_eq!(grants.net(), Some(Net::Offline));
                }
                let trace = ral_core::test_helper::trace(repo.join("file.rs"));
                assert!(grants.admits_fs(runtime_floor.baseline(), FsOp::Read, &trace));
                assert_eq!(
                    grants.admits_fs(runtime_floor.baseline(), FsOp::Write, &trace),
                    id != Profile::ReadOnly,
                    "{id} write expectation mismatch"
                );

                let prompt = match runtime {
                    RuntimeMode::Host => {
                        (p.house.host_prompt)(opts.profile, &shared, &grants, &cwd)
                    }
                    RuntimeMode::Vm => (p.vm_prompt)(&opts, &shared),
                }
                .unwrap_or_else(|e| panic!("prompt failed for {id} {runtime:?}: {e}"));
                assert!(prompt.contains(NAME_FILES));
                if runtime == RuntimeMode::Host {
                    assert!(prompt.contains("# The folders"));
                    assert!(prompt.contains(&ral_core::path::shown(cwd.as_path())));
                }
            }
        }
    }
}
