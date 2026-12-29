//! Exarch's desktop product: coding workspaces on the host or in a VM, under a capability profile.

use desktop::DesktopApp;
use exarch::policy::Profile;
use exarch::product::{EXARCH_PRODUCT, Product, Shells};
use exarch::provider::identity::Login;

pub const DESKTOP_APP: DesktopApp = DesktopApp {
    product: Product {
        shells: Shells::Folders(|profile, folders, scratch, config| {
            exarch::policy::for_workspace(profile, folders, scratch, config)
                .map_err(|e| e.to_string())
        }),
        prompt: |own| own().map(naming_files),
        ..EXARCH_PRODUCT
    },
    tagline: "Coding workspace agent over local or isolated VM folders.",
    live_pages: false,
    mid_session_model_switch: true,
    profiles: &[
        Profile::Reasonable,
        Profile::EditOnly,
        Profile::ReadOnly,
        Profile::Minimal,
        Profile::Confined,
        Profile::Dangerous,
    ],
    logins: &Login::ALL,
};

const NAME_FILES: &str = "When you finish a job, name the files you created, changed or deleted.";

fn naming_files(prompt: String) -> String {
    prompt + "\n\n" + NAME_FILES + "\n"
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use exarch::app::{EXARCH, Scratch};
    use ral_core::authority::policy::{Flag, FsOp, ShellVerb};

    #[test]
    fn every_profile_builds_its_ceiling_policy_and_stack() {
        let product = &DESKTOP_APP.product;
        let tmp = tempfile::tempdir().expect("workshop");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).expect("repo");
        let scratch = Scratch::for_test(EXARCH, "exarch-gui-profiles").expect("scratch");
        let runtime_floor = ral_core::test_helper::core_runtime();

        for &id in DESKTOP_APP.profiles {
            assert!(
                (product.vm_ceiling)(id).is_ok(),
                "vm_ceiling failed for {id}"
            );
            let net = (product.net_policy)(id).expect("net_policy succeeds");
            if id == Profile::Confined {
                assert!(net.hosts.is_empty());
                assert!(!net.search);
            }

            let Shells::Folders(workspace) = product.shells else {
                panic!("it runs shells here");
            };
            let (grants, cwd) =
                workspace(id, &[(repo.clone(), false)], &scratch, &[]).expect("workspace succeeds");
            assert_eq!(cwd.as_path(), repo);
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
                assert!(grants.offline());
            }
            let trace = ral_core::test_helper::trace(repo.join("file.rs"));
            assert!(grants.admits_fs(runtime_floor.baseline(), FsOp::Read, &trace));
            assert_eq!(
                grants.admits_fs(runtime_floor.baseline(), FsOp::Write, &trace),
                id != Profile::ReadOnly,
                "{id} write expectation mismatch"
            );
        }
        let prompt = (product.prompt)(&|| Ok("exarch's own".into())).unwrap();
        assert!(prompt.starts_with("exarch's own") && prompt.contains(NAME_FILES));
    }
}
