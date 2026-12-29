//! The capability ceiling of `synod`'s machine.

use ral_core::authority::grant::freeze::PathBase;
use ral_core::authority::grant::value::{AnyWord, Grant, Side, listed};

/// Guest ceiling over `/work` and scratch, with no editor and withheld GPU.
///
/// `run` is not named: the guest's uid and jail bound what any program does.
/// `shell` is not named: the guest VM bounds every survivor a detach could create.
#[must_use]
pub fn vm_ceiling() -> Grant {
    let places = || {
        [guest_abi::layout::WORK, guest_abi::layout::SCRATCH]
            .map(|p| PathBase::Absolute.path(p.to_owned()))
            .to_vec()
    };
    Grant {
        allow: Side {
            read: listed(places()),
            write: listed(places()),
            editor: listed([]),
            env: listed([]),
            ..Side::default()
        },
        deny: Side {
            gpu: Some(vec![AnyWord::Any]),
            ..Side::default()
        },
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    #[cfg(unix)]
    use ral_core::authority::policy::FsOp;
    use ral_core::data::FOValue;
    use ral_core::data::datum::Datum as _;
    #[cfg(unix)]
    use std::path::Path;

    fn tagged<'a>(list: Option<&'a FOValue>, label: &str) -> Vec<&'a str> {
        let Some(FOValue::List { items }) = list else {
            panic!("a list of `{label}: {list:?}");
        };
        (items.iter())
            .map(|item| match ral_core::data::datum::untag(item) {
                Some((tag, Some(FOValue::String { value }))) if tag == label => value.as_str(),
                other => panic!("a `{label}: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_guest_prefixes_are_spelled_the_guests_way_on_every_host() {
        let ceiling = vm_ceiling().encode();
        let allow = (ceiling.field("allow")).expect("the office grant restricts the filesystem");
        let guest = [guest_abi::layout::WORK, guest_abi::layout::SCRATCH];
        for which in ["read", "write"] {
            assert_eq!(
                tagged(allow.field(which), "absolute"),
                guest,
                "the {which} list must name the guest's paths as the guest spells them"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_policy_admits_the_guest_namespace_and_denies_the_host_one() {
        let mut shell = ral_core::test_helper::core_shell();
        let layer = shell
            .resolve_grant(&vm_ceiling(), "the ceiling")
            .expect("the ceiling resolves");
        shell.with_layer(layer, |sh| {
            let admits = |op, path: &Path| sh.admits_fs(op, &ral_core::test_helper::trace(path));
            for root in [guest_abi::layout::WORK, guest_abi::layout::SCRATCH] {
                let path = Path::new(root).join("letter.docx");
                assert!(admits(FsOp::Read, &path), "{path:?} must be readable");
                assert!(admits(FsOp::Write, &path), "{path:?} must be writable");
            }
            // A host folder a user could share: outside the guest's own prefixes.
            let host = Path::new(env!("CARGO_MANIFEST_DIR")).join("letter.docx");
            assert!(!admits(FsOp::Read, &host) && !admits(FsOp::Write, &host));
        });
    }

    #[test]
    fn the_ceiling_restricts_no_program() {
        let ceiling = vm_ceiling().encode();
        let allow = ceiling
            .field("allow")
            .expect("the office grant allows files");
        assert!(allow.field("run").is_none(), "{ceiling:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_ceilings_grant_section_reads_as_pinned() {
        use ral_core::authority::grant::freeze::GrantResolver;
        use ral_core::authority::policy::GrantStack;
        use ral_core::environ::EnvVars;
        use ral_core::protocol::probe::Grants;
        let cwd = ral_core::path::CwdPath::new(std::path::PathBuf::from(guest_abi::layout::WORK))
            .unwrap();
        let resolver =
            GrantResolver::at(EnvVars::new(), cwd).with_scratch(Some(guest_abi::layout::SCRATCH));
        let layer = vm_ceiling()
            .resolve("the ceiling", &resolver)
            .expect("the ceiling resolves");
        let mut stack = GrantStack::root();
        stack.push(layer);
        exarch::prompt::pin_grant_section(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/golden/ceiling-grant.md"
            )),
            &Grants {
                gpu_unheld: false,
                exec_spawn_only: false,
                not_given: Vec::new(),
                ..Grants::of(&stack, &EnvVars::new())
            },
        );
    }
}
