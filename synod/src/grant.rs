//! Capability ceilings and host stacks for `synod`.

use desktop::Shared;
use exarch::app::Scratch;
use ral_core::authority::grant::freeze::{Anchor, FreezeCtx, Place, host_absolute};
use ral_core::authority::grant::value::{Axes, ExecTable, FsTable, GrantValue, Target};
use ral_core::authority::policy::{Gpu, GrantStack, Net, ShellVerb};
use ral_core::environ::EnvVars;
use ral_core::path::CwdPath;
use std::collections::BTreeSet;

/// Bare names keep the toolbox independent of additions to image directories.
const TOOLBOX: &[&str] = &[
    "soffice",
    "libreoffice",
    "pandoc",
    "pdftotext",
    "pdftoppm",
    "pdftocairo",
    "pdfimages",
    "pdfinfo",
    "pdfseparate",
    "pdfunite",
    "qpdf",
    "ocrmypdf",
    "tesseract",
    "magick",
    "convert",
    "identify",
    "mogrify",
    "in2csv",
    "csvclean",
    "csvcut",
    "csvformat",
    "csvgrep",
    "csvjoin",
    "csvjson",
    "csvlook",
    "csvsort",
    "csvstack",
    "csvstat",
    "python3",
    "pip3",
    "curl",
    "cat",
    "head",
    "tail",
    "wc",
    "sort",
    "uniq",
    "cut",
    "paste",
    "tr",
    "sed",
    "awk",
    "grep",
    "rg",
    "diff",
    "comm",
    "join",
    "split",
    "fold",
    "nl",
    "seq",
    "tee",
    "iconv",
    "file",
    "find",
    "basename",
    "dirname",
    "realpath",
    "ls",
    "cp",
    "mv",
    "rm",
    "mkdir",
    "rmdir",
    "touch",
    "du",
    "stat",
    "date",
    "zip",
    "unzip",
    "tar",
    "gzip",
    "gunzip",
];

/// Guest ceiling over `/work`, scratch, the office toolbox, no editor, and withheld GPU.
/// `shell` is omitted: the guest VM bounds every survivor a detach could create.
#[must_use]
pub fn vm_ceiling() -> GrantValue {
    let places = || {
        [guest_abi::layout::WORK, guest_abi::layout::SCRATCH]
            .map(|p| Anchor::Absolute.place(p.to_owned()))
            .to_vec()
    };
    Axes {
        exec: Some(ExecTable {
            allow: (TOOLBOX.iter())
                .map(|name| Target::Name((*name).to_owned()))
                .collect(),
            deny: Vec::new(),
        }),
        fs: Some(FsTable {
            read: places(),
            write: places(),
            deny: Vec::new(),
        }),
        gpu: Some(Gpu::Withheld),
        editor: Some(BTreeSet::new()),
        ..Axes::default()
    }
    .into()
}

/// Host workspace stack over the scratch directory and `shared` folders: offline networking,
/// withheld GPU, and withheld `ShellVerb::Detach` so withdrawals account for every child.
///
/// # Errors
/// Fails if resolving any host path or freezing/sealing the capability stack fails.
pub fn host_stack(shared: &Shared, scratch: &Scratch) -> Result<(GrantStack, CwdPath), String> {
    let cwd = CwdPath::new(scratch.path().to_path_buf())
        .map_err(|e| format!("synod scratch directory cannot be used as cwd: {e}"))?;
    let ctx = FreezeCtx::at(EnvVars::new(), cwd.clone()).with_scratch(Some(scratch.spelling()));

    let scratch_place = Place::from(&host_absolute(scratch.path()).map_err(|e| e.to_string())?);
    let mut read_places = vec![scratch_place.clone()];
    let mut write_places = vec![scratch_place];
    for share in shared.values() {
        let place = Place::from(&host_absolute(&share.folder).map_err(|e| e.to_string())?);
        read_places.push(place.clone());
        if !share.read_only {
            write_places.push(place);
        }
    }

    let axes = Axes {
        exec: Some(ExecTable {
            allow: TOOLBOX
                .iter()
                .copied()
                .chain(ral_core::uutils::bundled_tools())
                .map(|n| Target::Name(n.to_owned()))
                .collect(),
            deny: Vec::new(),
        }),
        fs: Some(FsTable {
            read: read_places,
            write: write_places,
            deny: Vec::new(),
        }),
        net: Some(Net::Offline),
        gpu: Some(Gpu::Withheld),
        editor: Some(BTreeSet::new()),
        shell: Some([ShellVerb::Chdir].into()),
    };

    let value: GrantValue = axes.into();
    let layer = ral_core::shell::grant::decode_grant(value.as_ref(), "synod", &ctx)
        .map_err(|e| e.to_string())?;
    let mut stack = GrantStack::default();
    stack.push(layer);
    let secured = exarch::policy::secure_host_stack(stack, &[], &ctx).map_err(|e| e.to_string())?;
    Ok((secured, cwd))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::authority::policy::{Flag, FsOp};
    use ral_core::data::FOValue;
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
        let ceiling = FOValue::from(vm_ceiling());
        let fs = (ceiling.field("fs")).expect("the office grant restricts the filesystem");
        let guest = [guest_abi::layout::WORK, guest_abi::layout::SCRATCH];
        for which in ["read", "write"] {
            assert_eq!(
                tagged(fs.field(which), "absolute"),
                guest,
                "the fs {which} set must name the guest's paths as the guest spells them"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_policy_admits_the_guest_namespace_and_denies_the_host_one() {
        let mut shell = ral_core::test_helper::core_shell();
        let layer = (shell.decode_grant(&FOValue::from(vm_ceiling()), "the ceiling"))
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
            assert!(!admits(FsOp::Read, &host), "{host:?} must not be readable");
            assert!(!admits(FsOp::Write, &host), "{host:?} must not be writable");
        });
    }

    #[cfg(unix)]
    #[test]
    fn the_office_toolbox_is_admitted_and_the_developer_one_is_not() {
        let ceiling = FOValue::from(vm_ceiling());
        let exec = (ceiling.field("exec")).expect("the office grant restricts exec");
        let allowed = tagged(exec.field("allow"), "name");
        assert!(exec.field("deny").is_none(), "{exec:?}");
        for tool in ["pandoc", "soffice", "python3", "qpdf", "csvcut"] {
            assert!(
                allowed.contains(&tool),
                "the office toolbox must admit {tool}"
            );
        }
        let cuts = ["cc", "gcc", "make", "cargo", "sh", "bash", "apt"];
        let tmp = tempfile::tempdir().unwrap();
        let bin =
            ral_core::test_helper::Tree::lay(tmp.path(), cuts.map(|cut| format!("/usr/bin/{cut}")));
        let mut shell = ral_core::test_helper::core_shell();
        let layer = (shell.decode_grant(&ceiling, "the ceiling")).expect("the ceiling resolves");
        shell.with_layer(layer, |sh| {
            for cut in cuts {
                let path = bin.at(&format!("/usr/bin/{cut}"));
                assert!(
                    !ral_core::test_access::admits_file(sh, &path),
                    "the office grant must not admit {cut}"
                );
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn the_ceilings_grant_section_reads_as_pinned() {
        use ral_core::authority::grant::freeze::FreezeCtx;
        use ral_core::authority::policy::GrantStack;
        use ral_core::protocol::probe::Grants;
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().expect("a stub bin");
        for name in TOOLBOX {
            let stub = bin.path().join(name);
            std::fs::write(&stub, "").expect("a stub");
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = ral_core::path::utf8(bin.path()).expect("a Unicode tempdir");
        let cwd = ral_core::path::CwdPath::new(std::path::PathBuf::from(guest_abi::layout::WORK))
            .unwrap();
        let env = EnvVars::from_pairs([("PATH", path)]).unwrap();
        let ctx = FreezeCtx::at(env, cwd).with_scratch(Some(guest_abi::layout::SCRATCH));
        let ceiling = FOValue::from(vm_ceiling());
        let layer = ral_core::shell::grant::decode_grant(&ceiling, "the ceiling", &ctx)
            .expect("the ceiling resolves");
        let mut stack = GrantStack::root();
        stack.push(layer);
        exarch::prompt::pin_grant_section(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/golden/ceiling-grant.md"
            )),
            &Grants {
                withholds_gpu: true,
                ..Grants::of(&stack)
            },
        );
    }

    #[test]
    fn host_stack_enforces_folders_offline_net_and_withholds_detach_and_own_credentials() {
        use guest_abi::mounts::FolderName;
        use vm_manager::Share;

        let dir = tempfile::tempdir().expect("workshop");
        let writable = dir.path().join("Letters");
        let readonly = dir.path().join("Archive");
        std::fs::create_dir(&writable).expect("writable");
        std::fs::create_dir(&readonly).expect("readonly");

        let scratch = Scratch::for_test(exarch::app::SYNOD, "synod-host-stack").expect("scratch");
        let mut shared = Shared::new();
        shared.insert(
            FolderName::new("Letters".into()).unwrap(),
            Share {
                folder: writable.clone(),
                read_only: false,
            },
        );
        shared.insert(
            FolderName::new("Archive".into()).unwrap(),
            Share {
                folder: readonly.clone(),
                read_only: true,
            },
        );

        let (stack, _cwd) = host_stack(&shared, &scratch).expect("host stack resolves");
        let probes = ral_core::protocol::probe::Grants::of(&stack);
        assert!(probes.withholds_gpu);
        assert_eq!(stack.net(), Some(Net::Offline));
        assert!(!stack.permits(Flag::Shell(ShellVerb::Detach)));
        assert!(stack.permits(Flag::Shell(ShellVerb::Chdir)));
        assert!(!stack.fs_is_top());
        assert!(!stack.exec_is_top());

        let runtime = ral_core::test_helper::core_runtime();
        let admits = |op, path: &Path| {
            stack.admits_fs(runtime.baseline(), op, &ral_core::test_helper::trace(path))
        };
        assert!(admits(FsOp::Read, &writable.join("note.txt")));
        assert!(admits(FsOp::Write, &writable.join("note.txt")));
        assert!(admits(FsOp::Read, &readonly.join("old.txt")));
        assert!(!admits(FsOp::Write, &readonly.join("old.txt")));
    }
}
