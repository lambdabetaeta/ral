//! An office program refuses more than exarch does.

use exarch::folders::Folder;
use ral_core::path::{RealPath, settings_trees, shown, whereabouts};
use std::path::Path;

/// Admit a folder of documents for the program `name`: no home, nor what holds one, nor settings.
///
/// # Errors
/// [`Folder::admit`]'s, and why a folder is too much to share.
pub fn admit_documents(path: &Path, name: &str) -> Result<Folder, String> {
    let folder = Folder::admit(path)?;
    refuse_too_much(folder.root(), &ProtectedPaths::of_this_host(name)?)?;
    Ok(folder)
}

/// Refuse home, its ancestors and settings trees, but for a tree's folder of documents, and
/// a strict descendant of a temp folder that such a tree holds.
fn refuse_too_much(root: &RealPath, protected_paths: &ProtectedPaths) -> Result<(), String> {
    let home = &protected_paths.home;
    if root.contains_folded(home) {
        return Err(if home.contains_folded(root) {
            format!(
                "{} is your whole home folder: your entire computer's worth of files. \
                 Choose the one folder that holds the documents for this job, \
                 such as {}.",
                root,
                shown(home.as_path().join("Documents").join("Admissions"))
            )
        } else {
            format!(
                "{root} contains your home folder, and so nearly everything you own. \
                 Choose the one folder that holds the documents for this job."
            )
        });
    }

    let tmp = &protected_paths.scratch;
    let in_scratch = tmp.contains(root) && root != tmp;
    let spared = |tree: &RealPath| in_scratch && tree.contains_folded(tmp);
    let settings_refusal = || {
        format!(
            "{} is where the programs on this computer keep their own settings, \
             and some of what is kept there runs by itself the next time you sign in. \
             Choose a folder of documents instead, such as one inside {}.",
            root,
            shown(home.as_path().join("Documents"))
        )
    };
    // Refuse a root that lies in a tree before advising a folder inside one that holds a tree.
    let trees = || {
        protected_paths
            .settings
            .iter()
            .filter(|(tree, _)| !spared(tree))
    };
    // `~/.name` is a settings tree: only a temp folder it holds spares what lies in it.
    let dot = |path: &RealPath| {
        (path.relative_to(home)?.into_iter().next())
            .filter(|name| name.as_os_str().as_encoded_bytes().starts_with(b"."))
    };
    let hidden = dot(root).is_some_and(|name| !(in_scratch && dot(tmp) == Some(name)));
    let in_settings = |(tree, documents): &(RealPath, Option<RealPath>)| {
        tree.contains_folded(root) && !documents.as_ref().is_some_and(|d| d.contains(root))
    };
    if trees().any(in_settings) || hidden {
        return Err(settings_refusal());
    }
    if let Some((tree, _)) = trees().find(|(tree, _)| root.contains_folded(tree)) {
        return Err(format!(
            "{root} holds {tree}, where the programs on this computer keep their own settings, \
             and some of what is kept there runs by itself the next time you sign in. \
             Choose the one folder inside it that holds the documents for this job."
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct ProtectedPaths {
    home: RealPath,
    settings: Vec<(RealPath, Option<RealPath>)>,
    scratch: RealPath,
}

impl ProtectedPaths {
    fn of_this_host(product_name: &str) -> Result<Self, String> {
        Self::of(
            std::env::consts::OS,
            ral_core::host::layout_home().as_deref(),
            ral_core::host::var_os,
            &ral_core::host::temp_dir(),
            product_name,
        )
    }

    fn of(
        os: &str,
        home: Option<&Path>,
        env: impl Fn(&str) -> Option<std::ffi::OsString>,
        temp: &Path,
        product_name: &str,
    ) -> Result<Self, String> {
        let home = home.ok_or_else(|| {
            format!(
                "{product_name} could not find your home folder, so it cannot tell which folders \
                 are safe to share, and shared nothing. Set HOME to the full path of your home \
                 folder and start {product_name} again."
            )
        })?;
        Ok(Self {
            home: position(home, product_name)?,
            settings: settings_trees(os, home, env)
                .into_iter()
                .map(|(tree, documents)| {
                    // One that cannot be looked up spares nothing.
                    let documents = documents.and_then(|d| position(&d, product_name).ok());
                    Ok::<_, String>((position(&tree, product_name)?, documents))
                })
                .collect::<Result<_, _>>()?,
            scratch: position(temp, product_name)?,
        })
    }
}

/// Absent settings trees are protected too; lookup failure refuses the grant.
fn position(path: &Path, product_name: &str) -> Result<RealPath, String> {
    whereabouts(path)
        .map(|trace| trace.real().clone())
        .map_err(|e| format!("{product_name} could not look up {}: {e}.", shown(path)))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Not in the temporary folder, whose rules are its own.
    fn workshop(tag: &str) -> tempfile::TempDir {
        // CARGO_TARGET_TMPDIR is only set for integration tests.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/synod-test");
        std::fs::create_dir_all(&root).expect("test workshop root");
        let root = std::fs::canonicalize(root).expect("canonical test workshop root");
        tempfile::Builder::new()
            .prefix(&format!("synod-{tag}-"))
            .tempdir_in(root)
            .expect("temp workshop")
    }

    struct Fake {
        _dir: tempfile::TempDir,
        home: PathBuf,
    }

    impl Fake {
        fn new() -> Self {
            let dir = workshop("grant-protected-paths");
            let home = dir.path().join("ada");
            Self { _dir: dir, home }
        }

        fn protected_paths(&self) -> ProtectedPaths {
            let app_data = self.home.join("AppData");
            let at = |path: PathBuf| position(&path, "Synod").expect("a fixture resolves");
            ProtectedPaths {
                settings: ["Roaming", "Local"]
                    .map(|tree| (at(app_data.join(tree)), None))
                    .into(),
                scratch: at(app_data.join("Local").join("Temp")),
                home: at(self.home.clone()),
            }
        }

        fn judged(&self, root: &Path) -> Result<(), String> {
            let root = position(root, "Synod").expect("a fixture resolves");
            refuse_too_much(&root, &self.protected_paths())
        }
    }

    #[test]
    fn a_folder_inside_an_absent_settings_tree_is_refused() {
        let dir = workshop("grant-absent-settings");
        let home = dir.path().join("ada");
        std::fs::create_dir(&home).expect("home fixture");
        let protected_paths = ProtectedPaths::of(
            "linux",
            Some(&home),
            |_| None,
            &dir.path().join("tmp"),
            "Synod",
        )
        .expect("the protected paths resolve");
        let tree = home.join(".config");
        assert!(!tree.exists(), "the settings tree must be absent: {tree:?}");
        let root = position(&tree.join("autostart"), "Synod").expect("an absent folder resolves");
        let message = refuse_too_much(&root, &protected_paths)
            .expect_err("a folder inside an absent settings tree must be refused");
        assert!(
            message.contains("keep their own settings"),
            "the refusal should say why: {message}"
        );
    }

    #[test]
    fn a_folder_of_settings_or_the_home_itself_is_refused_saying_why() {
        let fake = Fake::new();
        let settings = "keep their own settings";
        let startup = "AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup";
        for (folder, says) in [
            (
                startup,
                &[
                    settings,
                    "runs by itself the next time you sign in",
                    "Documents",
                ][..],
            ),
            ("AppData/Roaming", &[settings]),
            ("AppData", &["holds", "Roaming"]),
            ("AppData/Local/Temp", &[settings]),
            (".config/autostart", &[settings]),
            (".ssh", &[settings]),
        ] {
            let refused = fake.judged(&fake.home.join(folder)).unwrap_err();
            for part in says {
                assert!(refused.contains(part), "{folder}: {refused}");
            }
        }
        let home = fake.judged(&fake.home).unwrap_err();
        let above = fake.judged(fake.home.parent().unwrap()).unwrap_err();
        assert_ne!(home, above);
        for folder in [
            "Documents/Admissions",
            "Documents/.drafts",
            "AppData/Local/Temp/Admissions",
        ] {
            fake.judged(&fake.home.join(folder)).unwrap();
        }
    }

    #[test]
    fn a_moved_settings_folder_is_refused() {
        let dir = workshop("grant-moved-settings");
        let home = dir.path().join("ada");
        for moved in ["ada/cfg", "cfg", "tmp/cfg"].map(|at| dir.path().join(at)) {
            let env = |name: &str| (name == "XDG_CONFIG_HOME").then(|| moved.clone().into());
            let protected_paths =
                ProtectedPaths::of("linux", Some(&home), env, &dir.path().join("tmp"), "Synod")
                    .expect("the protected paths resolve");
            let root = position(&moved.join("ral"), "Synod").expect("a fixture resolves");
            let why =
                refuse_too_much(&root, &protected_paths).expect_err("a moved settings folder");
            assert!(why.contains("keep their own settings"), "{why}");
        }
    }

    #[test]
    fn a_temp_folder_that_is_the_home_spares_nothing_in_it() {
        let dir = workshop("grant-home-temp");
        let home = dir.path().join("ada");
        let protected_paths = ProtectedPaths::of("linux", Some(&home), |_| None, &home, "Synod")
            .expect("it resolves");
        for folder in [".ssh", ".gnupg/private", ".config/autostart"] {
            let root = position(&home.join(folder), "Synod").expect("a fixture resolves");
            refuse_too_much(&root, &protected_paths).expect_err(folder);
        }
    }

    #[test]
    fn no_refusal_advises_a_folder_inside_one_that_is_refused() {
        let dir = workshop("grant-nested-settings");
        let home = dir.path().join("ada");
        let moved = home.join(".dots").join("config");
        let env = |name: &str| (name == "XDG_CONFIG_HOME").then(|| moved.clone().into());
        let protected_paths =
            ProtectedPaths::of("linux", Some(&home), env, &dir.path().join("tmp"), "Synod")
                .expect("the protected paths resolve");
        for outer in [".local", ".dots"] {
            let root = position(&home.join(outer), "Synod").expect("a fixture resolves");
            let why = refuse_too_much(&root, &protected_paths).expect_err("a settings folder");
            assert!(!why.contains("inside it"), "{outer}: {why}");
        }
    }

    #[test]
    fn of_a_macs_library_only_icloud_drive_may_be_shared() {
        let dir = workshop("grant-icloud");
        let home = dir.path().join("ada");
        let mobile = home.join("Library/Mobile Documents");
        let drive = mobile.join("com~apple~CloudDocs");
        std::fs::create_dir_all(drive.join("Documents")).expect("iCloud Drive fixture");
        std::fs::create_dir_all(home.join("Library/Preferences")).expect("Library fixture");
        let moved = drive.join("dots");
        let judged = |root: &Path, config: Option<&Path>| {
            let env = |name: &str| config.filter(|_| name == "XDG_CONFIG_HOME").map(Into::into);
            let temp = dir.path().join("tmp");
            let protected_paths = ProtectedPaths::of("macos", Some(&home), env, &temp, "Synod")
                .expect("the protected paths resolve");
            let root = position(root, "Synod").expect("a fixture resolves");
            refuse_too_much(&root, &protected_paths)
        };
        for folder in [&drive, &drive.join("Documents"), &drive.join("job")] {
            judged(folder, None).unwrap();
        }
        for folder in [
            "Library",
            "Library/Preferences",
            "Library/Mobile Documents",
            "Library/Mobile Documents/com~apple~Pages/Documents",
            "Library/Mobile Documents/com~apple~CloudDocs-not",
        ] {
            judged(&home.join(folder), None).expect_err(folder);
        }
        judged(&moved, Some(&moved)).expect_err("settings moved into iCloud Drive");
        judged(&drive, Some(&moved)).expect_err("iCloud Drive holding moved settings");
        #[cfg(unix)]
        {
            let documents = home.join("Documents");
            std::os::unix::fs::symlink(drive.join("Documents"), &documents).expect("a link in");
            judged(&documents, None).unwrap();
            let out = drive.join("out");
            std::os::unix::fs::symlink(home.join("Library/Preferences"), &out).expect("a link out");
            judged(&out, None).expect_err("a link out of iCloud Drive");
        }
    }

    #[test]
    fn without_a_home_nothing_can_be_judged() {
        ProtectedPaths::of("linux", None, |_| None, Path::new("/tmp"), "Synod")
            .expect_err("no home");
    }

    #[cfg(windows)]
    #[test]
    fn this_hosts_startup_folder_is_refused() {
        let protected_paths =
            ProtectedPaths::of_this_host("Synod").expect("the host's protected paths resolve");
        let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) else {
            return;
        };
        let startup = position(
            &roaming.join(r"Microsoft\Windows\Start Menu\Programs\Startup"),
            "Synod",
        )
        .expect("the Startup folder resolves");
        refuse_too_much(&startup, &protected_paths).expect_err("the real Startup folder");
        let dir = workshop("grant-real-temp");
        refuse_too_much(
            &position(dir.path(), "Synod").expect("the workshop resolves"),
            &protected_paths,
        )
        .expect("a folder inside temp");
    }

    #[test]
    fn an_ordinary_folder_is_admitted_and_a_file_is_not() {
        let dir = workshop("grant-ordinary");
        let repo = dir.path().join("my-repo");
        std::fs::create_dir_all(repo.join(".git")).expect("repo fixture");
        std::fs::write(repo.join("notes.txt"), b"notes").expect("file fixture");
        let admit = crate::DESKTOP_APP.product.admit;
        let folder = admit(&repo).expect("an ordinary folder is admitted");
        assert_eq!(folder.root().as_path(), repo);
        let why = admit(&repo.join("notes.txt")).expect_err("a file");
        assert!(why.contains("is a single file, not a folder"), "{why}");
    }
}
