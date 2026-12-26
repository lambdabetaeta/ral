//! A shared folder is `exarch::vm`'s admission; an office program refuses more on top.

use exarch::vm::Folder;
use ral_core::path::{LeafMode, RealPath, settings_trees, shown, spelled, walk_lenient};
use std::path::Path;

/// Admit a folder of documents for the program `name`: no home, nor what holds one, nor settings.
///
/// # Errors
/// [`Folder::admit`]'s, and why a folder is too much to share.
pub fn admit_documents(path: &Path, name: &str) -> Result<Folder, String> {
    let folder = Folder::admit(path)?;
    refuse_too_much(folder.root(), &Territory::of_this_host(name)?)?;
    Ok(folder)
}

/// Refuse home, its ancestors and settings trees, but for a strict descendant of a temp
/// folder that such a tree holds.
fn refuse_too_much(root: &RealPath, territory: &Territory) -> Result<(), String> {
    let home = &territory.home;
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

    let tmp = &territory.scratch;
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
    let trees = || territory.settings.iter().filter(|tree| !spared(tree));
    let hidden = (root.relative_to(home).unwrap_or_default().first())
        .is_some_and(|first| first.as_os_str().as_encoded_bytes().starts_with(b"."));
    if trees().any(|tree| tree.contains_folded(root)) || hidden && !spared(home) {
        return Err(settings_refusal());
    }
    if let Some(tree) = trees().find(|tree| root.contains_folded(tree)) {
        return Err(format!(
            "{root} holds {tree}, where the programs on this computer keep their own settings, \
             and some of what is kept there runs by itself the next time you sign in. \
             Choose the one folder inside it that holds the documents for this job."
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct Territory {
    home: RealPath,
    settings: Vec<RealPath>,
    scratch: RealPath,
}

impl Territory {
    fn of_this_host(product_name: &str) -> Result<Self, String> {
        Self::of(
            ral_core::host::layout_home().as_deref(),
            ral_core::host::var_os,
            &ral_core::host::temp_dir(),
            product_name,
        )
    }

    fn of(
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
            settings: settings_trees(home, env)
                .iter()
                .map(|p| position(p, product_name))
                .collect::<Result<_, _>>()?,
            scratch: position(temp, product_name)?,
        })
    }
}

/// Walk leniently to protect absent settings trees; lookup failure refuses the grant.
fn position(path: &Path, product_name: &str) -> Result<RealPath, String> {
    walk_lenient(
        &spelled(path).map_err(|error| error.to_string())?,
        LeafMode::Follow,
    )
    .map(|trace| trace.real().clone())
    .map_err(|e| format!("{product_name} could not look up {}: {e}.", shown(path)))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::{OFFICE, WORKSPACE, workshop};
    use std::path::PathBuf;

    struct Fake {
        _dir: tempfile::TempDir,
        home: PathBuf,
    }

    impl Fake {
        fn new() -> Self {
            let dir = workshop("grant-territory");
            let home = dir.path().join("ada");
            Self { _dir: dir, home }
        }

        fn territory(&self) -> Territory {
            let app_data = self.home.join("AppData");
            let at = |path: PathBuf| position(&path, "Synod").expect("a fixture resolves");
            Territory {
                settings: vec![at(app_data.join("Roaming")), at(app_data.join("Local"))],
                scratch: at(app_data.join("Local").join("Temp")),
                home: at(self.home.clone()),
            }
        }

        fn judged(&self, root: &Path) -> Result<(), String> {
            let root = position(root, "Synod").expect("a fixture resolves");
            refuse_too_much(&root, &self.territory())
        }
    }

    #[test]
    fn a_folder_inside_an_absent_settings_tree_is_refused() {
        let dir = workshop("grant-absent-settings");
        let home = dir.path().join("ada");
        std::fs::create_dir(&home).expect("home fixture");
        let territory = Territory::of(Some(&home), |_| None, &dir.path().join("tmp"), "Synod")
            .expect("the territory resolves");
        let tree = home.join(".config");
        assert!(!tree.exists(), "the settings tree must be absent: {tree:?}");
        let root = position(&tree.join("autostart"), "Synod").expect("an absent folder resolves");
        let message = refuse_too_much(&root, &territory)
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
            let territory = Territory::of(Some(&home), env, &dir.path().join("tmp"), "Synod")
                .expect("the territory resolves");
            let root = position(&moved.join("ral"), "Synod").expect("a fixture resolves");
            let why = refuse_too_much(&root, &territory).expect_err("a moved settings folder");
            assert!(why.contains("keep their own settings"), "{why}");
        }
    }

    #[test]
    fn no_refusal_advises_a_folder_inside_one_that_is_refused() {
        let dir = workshop("grant-nested-settings");
        let home = dir.path().join("ada");
        let moved = home.join(".dots").join("config");
        let env = |name: &str| (name == "XDG_CONFIG_HOME").then(|| moved.clone().into());
        let territory = Territory::of(Some(&home), env, &dir.path().join("tmp"), "Synod")
            .expect("the territory resolves");
        for outer in [".local", ".dots"] {
            let root = position(&home.join(outer), "Synod").expect("a fixture resolves");
            let why = refuse_too_much(&root, &territory).expect_err("a settings folder");
            assert!(!why.contains("inside it"), "{outer}: {why}");
        }
    }

    #[test]
    fn without_a_home_nothing_can_be_judged() {
        Territory::of(None, |_| None, Path::new("/tmp"), "Synod").expect_err("no home");
    }

    #[cfg(windows)]
    #[test]
    fn this_hosts_startup_folder_is_refused() {
        let territory = Territory::of_this_host("Synod").expect("the host's territory resolves");
        let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) else {
            return;
        };
        let startup = position(
            &roaming.join(r"Microsoft\Windows\Start Menu\Programs\Startup"),
            "Synod",
        )
        .expect("the Startup folder resolves");
        refuse_too_much(&startup, &territory).expect_err("the real Startup folder");
        let dir = workshop("grant-real-temp");
        refuse_too_much(
            &position(dir.path(), "Synod").expect("the workshop resolves"),
            &territory,
        )
        .expect("a folder inside temp");
    }

    #[test]
    fn both_products_admit_an_ordinary_folder_and_refuse_a_file() {
        let dir = workshop("grant-ordinary");
        let repo = dir.path().join("my-repo");
        std::fs::create_dir_all(repo.join(".git")).expect("repo fixture");
        std::fs::write(repo.join("notes.txt"), b"notes").expect("file fixture");
        for product in [&OFFICE, &WORKSPACE] {
            let admit = product.house.admit;
            let folder = admit(&repo).expect("an ordinary folder is admitted");
            assert_eq!(folder.root().as_path(), repo);
            let why = admit(&repo.join("notes.txt")).expect_err("a file");
            assert!(why.contains("is a single file, not a folder"), "{why}");
        }
    }
}
