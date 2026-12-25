//! Capability ceilings and host stacks for `synod`.

use desktop::Shared;
use exarch::app::Scratch;
use ral_core::authority::grant::freeze::{GrantResolver, PathBase, WrittenPath, host_absolute};
use ral_core::authority::grant::value::{ExecTable, FsTable, Grant, Target};
use ral_core::authority::policy::{Gpu, GrantStack, Net, ShellVerb};
use ral_core::environ::EnvVars;
use ral_core::path::CwdPath;
use std::collections::BTreeSet;

/// What the host stack admits, by bare name so that additions to image directories change nothing.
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

/// Guest ceiling over `/work` and scratch, with no editor and withheld GPU.
///
/// `exec` is omitted: the guest's uid and jail bound what any program does.
/// `shell` is omitted: the guest VM bounds every survivor a detach could create.
#[must_use]
pub fn vm_ceiling() -> Grant {
    let places = || {
        [guest_abi::layout::WORK, guest_abi::layout::SCRATCH]
            .map(|p| PathBase::Absolute.path(p.to_owned()))
            .to_vec()
    };
    Grant {
        fs: Some(FsTable {
            read: places(),
            write: places(),
            deny: Vec::new(),
        }),
        gpu: Some(Gpu::Withheld),
        editor: Some(BTreeSet::new()),
        ..Grant::default()
    }
}

/// Host workspace stack over the scratch directory and `shared` folders: offline networking,
/// withheld GPU, and withheld `ShellVerb::Detach` so withdrawals account for every child.
///
/// # Errors
/// Fails if resolving any host path or resolving/sealing the capability stack fails.
pub fn host_stack(shared: &Shared, scratch: &Scratch) -> Result<(GrantStack, CwdPath), String> {
    let cwd = CwdPath::new(scratch.path().to_path_buf())
        .map_err(|e| format!("synod scratch directory cannot be used as cwd: {e}"))?;
    let resolver =
        GrantResolver::at(EnvVars::new(), cwd.clone()).with_scratch(Some(scratch.spelling()));

    let scratch_place =
        WrittenPath::from(&host_absolute(scratch.path()).map_err(|e| e.to_string())?);
    let mut read_places = vec![scratch_place.clone()];
    let mut write_places = vec![scratch_place];
    for share in shared.values() {
        let place = WrittenPath::from(&host_absolute(&share.folder).map_err(|e| e.to_string())?);
        read_places.push(place.clone());
        if !share.read_only {
            write_places.push(place);
        }
    }

    let grant = Grant {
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

    let layer = grant
        .resolve("synod", &resolver)
        .map_err(|e| e.to_string())?;
    let mut stack = GrantStack::default();
    stack.push(layer);
    let secured =
        exarch::policy::secure_host_stack(stack, &[], &resolver).map_err(|e| e.to_string())?;
    Ok((secured, cwd))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::authority::policy::{Flag, FsOp};
    use ral_core::data::FOValue;
    use ral_core::data::datum::Datum as _;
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
        assert!(ceiling.field("exec").is_none(), "{ceiling:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_ceilings_grant_section_reads_as_pinned() {
        use ral_core::authority::grant::freeze::GrantResolver;
        use ral_core::authority::policy::GrantStack;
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
                ..Grants::of(&stack)
            },
        );
    }

    #[test]
    fn host_stack_enforces_folders_offline_net_and_withholds_detach_and_own_credentials() {
        use guest_abi::mounts::FolderName;
        use vm_manager::Share;

        let dir = tempfile::tempdir().unwrap();
        let folders = [("Letters", false), ("Archive", true)];
        let shared: Shared = (folders.into_iter())
            .map(|(name, read_only)| {
                let folder = dir.path().join(name);
                std::fs::create_dir(&folder).unwrap();
                let name = FolderName::new(name.into()).unwrap();
                (name, Share { folder, read_only })
            })
            .collect();
        let scratch = Scratch::for_test(exarch::app::SYNOD, "synod-host-stack").unwrap();
        let (stack, _cwd) = host_stack(&shared, &scratch).unwrap();
        assert_eq!(stack.gpu(), Some(Gpu::Withheld));
        assert_eq!(stack.net(), Some(Net::Offline));
        assert!(!stack.permits(Flag::Shell(ShellVerb::Detach)));
        assert!(stack.permits(Flag::Shell(ShellVerb::Chdir)));
        assert!(!stack.fs_is_top());
        assert!(!stack.exec_is_top());

        let runtime = ral_core::test_helper::core_runtime();
        let admits = |op, path: &Path| {
            stack.admits_fs(runtime.baseline(), op, &ral_core::test_helper::trace(path))
        };
        for share in shared.values() {
            let file = share.folder.join("note.txt");
            assert!(admits(FsOp::Read, &file));
            assert_eq!(admits(FsOp::Write, &file), !share.read_only);
        }
    }

    #[test]
    fn with_no_folder_the_host_stack_writes_scratch_and_nothing_beside_it() {
        let scratch = Scratch::for_test(exarch::app::SYNOD, "synod-no-folder").unwrap();
        let beside = scratch.test_sibling("beside").unwrap();
        let (stack, cwd) = host_stack(&Shared::new(), &scratch).unwrap();
        assert_eq!(cwd.as_path(), scratch.path());

        let runtime = ral_core::test_helper::core_runtime();
        let home = ral_core::test_helper::process_cwd();
        let admits = |op, path: &Path| {
            stack.admits_fs(runtime.baseline(), op, &ral_core::test_helper::trace(path))
        };
        assert!(admits(FsOp::Write, &scratch.path().join("note.txt")));
        for elsewhere in [beside.path(), home.as_path()] {
            assert!(!admits(FsOp::Write, &elsewhere.join("note.txt")));
        }
        assert!(!admits(FsOp::Read, &beside.path().join("note.txt")));
    }
}
