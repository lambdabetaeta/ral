//! A shared folder is `exarch::vm`'s admission; an office product refuses more on top.

use crate::product::{Product, TerritoryPolicy};
use crate::site::{Silent, site};
use exarch::vm::Folder;
use ral_core::path::{LeafMode, RealPath, shown, spelled, walk_lenient};
use std::path::{Path, PathBuf};

/// Admit `path` for `product`; the machine checks again at mount, since the folder may go.
pub(crate) fn admit(path: &Path, product: &Product) -> Result<Folder, String> {
    let folder = Folder::admit(path)?;
    if product.territory == TerritoryPolicy::StrictOffice {
        refuse_too_much(folder.root(), &Territory::of_this_host(product.name)?)?;
    }
    Ok(folder)
}

/// Refuse home, its ancestors and settings trees; only strict temp descendants are exempt.
fn refuse_too_much(root: &RealPath, territory: &Territory) -> Result<(), String> {
    let Some(home) = territory.home.as_ref() else {
        return Ok(());
    };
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

    let in_scratch = territory
        .scratch
        .as_ref()
        .is_some_and(|tmp| tmp.contains(root) && root != tmp);
    if in_scratch {
        return Ok(());
    }
    let settings_refusal = || {
        format!(
            "{} is where the programs on this computer keep their own settings, \
             and some of what is kept there runs by itself the next time you sign in. \
             Choose a folder of documents instead, such as one inside {}.",
            root,
            shown(home.as_path().join("Documents"))
        )
    };
    for tree in &territory.settings {
        if tree.contains_folded(root) {
            return Err(settings_refusal());
        }
        if root.contains_folded(tree) {
            return Err(format!(
                "{root} holds {tree}, where the programs on this computer keep their own settings, \
                 and some of what is kept there runs by itself the next time you sign in. \
                 Choose the one folder inside it that holds the documents for this job."
            ));
        }
    }
    let hidden = (root.relative_to(home).unwrap_or_default().first())
        .is_some_and(|first| first.as_os_str().as_encoded_bytes().starts_with(b"."));
    if hidden {
        return Err(settings_refusal());
    }
    Ok(())
}

#[derive(Debug, Default)]
struct Territory {
    home: Option<RealPath>,
    settings: Vec<RealPath>,
    /// Strict descendants are allowed even when temp lies in a settings tree.
    scratch: Option<RealPath>,
}

impl Territory {
    fn of_this_host(product_name: &str) -> Result<Self, String> {
        let home = site!(Silent::HostTerritory, ral_core::host::home()).map(PathBuf::from);
        Self::of(
            home.as_deref(),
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
        Ok(Self {
            home: home.map(|h| position(h, product_name)).transpose()?,
            settings: settings_trees(home, env)
                .iter()
                .map(|p| position(p, product_name))
                .collect::<Result<_, _>>()?,
            scratch: Some(position(temp, product_name)?),
        })
    }
}

/// Walk leniently to protect absent settings trees; lookup failure refuses the grant.
fn position(path: &Path, product_name: &str) -> Result<RealPath, String> {
    walk_lenient(
        &spelled(path).map_err(|error| error.describe())?,
        LeafMode::Follow,
    )
    .map(|trace| trace.real().clone())
    .map_err(|e| format!("{product_name} could not look up {}: {e}.", shown(path)))
}

fn settings_trees(
    home: Option<&Path>,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<PathBuf> {
    let mut trees = Vec::new();
    if cfg!(windows) {
        trees.extend(
            ["APPDATA", "LOCALAPPDATA"]
                .into_iter()
                .filter_map(|name| env(name).map(PathBuf::from))
                .filter(|p| ral_core::path::is_absolute(p)),
        );
        trees.extend(home.map(|h| h.join("AppData")));
    } else if cfg!(target_os = "macos") {
        trees.extend(home.map(|h| h.join("Library")));
    } else if let Some(h) = home {
        trees.extend([h.join(".config"), h.join(".local")]);
    }
    trees
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_fixture::{OFFICE, WORKSPACE, workshop};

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
                scratch: Some(at(app_data.join("Local").join("Temp"))),
                home: Some(at(self.home.clone())),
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
        let tree = settings_trees(Some(&home), |_| None).remove(0);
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
    fn a_folder_inside_the_settings_trees_is_refused() {
        let fake = Fake::new();
        let roaming = fake.home.join("AppData").join("Roaming");
        let startup = roaming
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup");
        for root in [&startup, &roaming] {
            let message = fake
                .judged(root)
                .expect_err("a settings folder must be refused");
            assert!(
                message.contains("keep their own settings")
                    && message.contains("runs by itself the next time you sign in")
                    && message.contains("Documents"),
                "the refusal should say why and what to pick instead: {message}"
            );
        }
    }

    #[test]
    fn a_folder_holding_a_settings_tree_is_refused() {
        let fake = Fake::new();
        let message = fake
            .judged(&fake.home.join("AppData"))
            .expect_err("a folder over AppData must be refused");
        assert!(
            message.contains("holds") && message.contains("Roaming"),
            "the refusal should name the settings folder it holds: {message}"
        );
    }

    #[test]
    fn a_hidden_folder_under_home_is_refused() {
        let fake = Fake::new();
        let home = fake.home.clone();
        for root in [
            home.join(".config").join("autostart"),
            home.join(".ssh"),
            home.join(".local").join("share"),
        ] {
            let message = fake
                .judged(&root)
                .expect_err("a hidden home folder must be refused");
            assert!(
                message.contains("keep their own settings"),
                "{} should be refused as settings: {message}",
                shown(&root)
            );
        }
        fake.judged(&home.join("Documents").join(".drafts"))
            .expect("a hidden folder inside an ordinary one is an ordinary grant");
        fake.judged(&home.join("Documents").join("Admissions"))
            .expect("an ordinary folder inside home is an ordinary grant");
    }

    #[test]
    fn the_home_folder_and_whatever_contains_it_are_refused_for_different_reasons() {
        let fake = Fake::new();
        let parent = fake.home.parent().expect("the fixture home has a parent");
        let home = fake.judged(&fake.home).expect_err("home is refused");
        let above = fake.judged(parent).expect_err("what holds home is refused");
        assert_ne!(home, above);
    }

    #[test]
    fn a_folder_inside_the_temp_folder_is_allowed() {
        let fake = Fake::new();
        let temp = fake.home.join("AppData").join("Local").join("Temp");
        fake.judged(&temp.join("Admissions"))
            .expect("a folder inside temp must open");
        fake.judged(&temp)
            .expect_err("the whole temp folder is still a settings tree's");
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
            let folder = admit(&repo, product).expect("an ordinary folder is admitted");
            assert_eq!(folder.root().as_path(), repo);
            let why = admit(&repo.join("notes.txt"), product).expect_err("a file");
            assert!(why.contains("is a single file, not a folder"), "{why}");
        }
    }
}
