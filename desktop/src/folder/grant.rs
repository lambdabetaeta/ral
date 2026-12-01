//! Each shared folder is one resolved host root; capabilities name guest paths only.

use crate::site::{Silent, site};
use guest_abi::mounts::FolderName;
use ral_core::authority::policy::Ungoverned;
use ral_core::path::{LeafMode, RealPath, shown, spelled, walk_dir, walk_lenient};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(crate) struct Grant {
    /// Absolute, symlink-resolved and readable when opened.
    root: RealPath,
}

impl Grant {
    /// Resolve at selection; the machine checks again at boot because the folder may disappear.
    pub(crate) fn open(
        folder: &Path,
        policy: crate::product::TerritoryPolicy,
        product_name: &str,
    ) -> Result<Self, String> {
        let shown = shown(folder);
        let dir = walk_dir(&spelled(folder).map_err(|error| error.describe())?).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!(
                "There is nothing at {shown}. Check the name, \
                 or choose the folder again from the picker."
            ),
            std::io::ErrorKind::PermissionDenied => format!(
                "This computer will not let {product_name} open {shown}. \
                 Ask whoever administers this computer for access to it, or choose a folder you can open yourself."
            ),
            std::io::ErrorKind::NotADirectory => format!(
                "{shown} is a single file, not a folder. \
                 Choose the folder that holds it, and {product_name} will work on everything inside."
            ),
            _ => format!("{product_name} could not open {shown}: {e}. Please choose another folder."),
        })?;
        let root = dir.real().clone();

        if root.is_root() {
            return Err(format!(
                "{root} is the whole disk: every file on this computer. \
                 Choose the one folder that holds the documents for this job."
            ));
        }

        // Before a grant exists, test the user's own permission to list the folder.
        site!(Silent::GrantReadability, Ungoverned::read(dir))
            .read_dir()
            .map_err(|e| {
                format!(
                    "{product_name} cannot see what is inside {root} ({e}). \
                     Ask whoever administers this computer whether you have permission to open this folder.",
                )
            })?;

        if policy == crate::product::TerritoryPolicy::StrictOffice {
            Self::refuse_too_much(&root, &Territory::of_this_host(product_name)?)?;
        }

        Ok(Self { root })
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

    pub(crate) fn root(&self) -> &Path {
        self.root.as_path()
    }

    /// The folder as the user knows it.
    pub(crate) fn label(&self) -> String {
        self.root.to_string()
    }

    /// Refuse a root that equals, contains or lies inside a shared one, under every spelling.
    /// Load-bearing for authority: no component of this root's path is then writable by the
    /// guest when the hypervisor opens it by path.
    pub(crate) fn clear_of<'a>(
        &self,
        shared: impl IntoIterator<Item = (&'a FolderName, &'a Self)>,
    ) -> Result<(), String> {
        let new = &self.root;
        shared.into_iter().try_for_each(|(name, other)| {
            let old = &other.root;
            let (inside, around) = (old.contains_folded(new), new.contains_folded(old));
            let name = name.as_str();
            match (inside, around) {
                (false, false) => Ok(()),
                (true, true) => Err(format!(
                    "`{new}` is already shared, as \u{201c}{name}\u{201d}. A folder is shared \
                     once."
                )),
                (true, false) => Err(format!(
                    "`{new}` lies inside `{old}`, which is already shared as \
                     \u{201c}{name}\u{201d}, so the assistant can already reach it there. To \
                     share it on its own, stop sharing \u{201c}{name}\u{201d} first."
                )),
                (false, true) => Err(format!(
                    "`{new}` holds `{old}`, which is already shared as \u{201c}{name}\u{201d}; \
                     shared folders may not hold one another. Stop sharing \
                     \u{201c}{name}\u{201d} first, or choose a folder beside it."
                )),
            }
        })
    }

    /// Whether either root equals or lies inside the other, under every spelling.
    pub(crate) fn meets(&self, other: &Self) -> bool {
        self.root.contains_folded(&other.root) || other.root.contains_folded(&self.root)
    }

    /// This root's leaf, at most `NAME_BASE` bytes, then ` 2`, ` 3`, … until it is not `taken`.
    pub(crate) fn mint(&self, taken: &[&FolderName]) -> FolderName {
        let leaf = ral_core::path::file_name(self.root.as_path())
            .map(|leaf| {
                ral_core::path::shown(leaf).replace(|c: char| c.is_control() || c == '/', " ")
            })
            .filter(|leaf| !matches!(leaf.trim(), "" | "." | ".."))
            .unwrap_or_else(|| "folder".to_owned());
        let base = &leaf[..leaf.floor_char_boundary(NAME_BASE)];
        (1..=taken.len() + 1)
            .map(|n| match n {
                1 => base.to_owned(),
                n => format!("{base} {n}"),
            })
            .map(|text| {
                FolderName::new(text).expect(
                    "a non-empty leaf without controls or `/`, under 256 bytes, is one component",
                )
            })
            .find(|name| !taken.contains(&name))
            .expect("of these distinct names, the taken ones leave one")
    }
}

/// Room for a ` n` suffix within a folder name's 255 bytes.
const NAME_BASE: usize = 200;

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
#[allow(
    clippy::disallowed_macros,
    reason = "[test] libtest captures print macros"
)]
mod tests {
    use super::*;
    use crate::product::TerritoryPolicy;
    use crate::test_fixture::workshop;

    fn refusal(folder: &Path) -> String {
        Grant::open(folder, TerritoryPolicy::StrictOffice, "Synod")
            .expect_err("this folder must be refused")
    }

    #[test]
    fn a_file_is_not_a_folder() {
        let dir = workshop("grant-file");
        let letter = dir.path().join("letter.docx");
        std::fs::write(&letter, b"not a folder").expect("write fixture");
        let message = refusal(&letter);
        assert!(
            message.contains("is a single file, not a folder"),
            "a file should be refused in the user's vocabulary: {message}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_whole_disk_is_refused() {
        let message = refusal(Path::new("/"));
        assert!(
            message.contains("the whole disk"),
            "granting / should be refused as a slip: {message}"
        );
    }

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
            Grant::refuse_too_much(&root, &self.territory())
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
        let message = Grant::refuse_too_much(&root, &territory)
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
                ral_core::path::shown(&root)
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
        Grant::refuse_too_much(&startup, &territory).expect_err("the real Startup folder");
        let (_dir, grant) = granted("grant-real-temp");
        Grant::refuse_too_much(
            &position(grant.root(), "Synod").expect("the grant resolves"),
            &territory,
        )
        .expect("a folder inside temp");
    }

    #[cfg(unix)]
    #[test]
    fn an_unlistable_folder_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp workshop");
        let locked = dir.path().join("Admissions");
        std::fs::create_dir(&locked).expect("fixture folder");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o311))
            .expect("lock the fixture");
        let binds = std::fs::read_dir(&locked).is_err();
        let opened = Grant::open(&locked, TerritoryPolicy::StrictOffice, "Synod");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
            .expect("unlock the fixture");
        if !binds {
            eprintln!("permissions do not bind here (running as root); skipping");
            return;
        }
        assert!(opened.is_err());
    }

    #[test]
    fn an_ordinary_folder_opens_resolved() {
        let dir = workshop("grant-ordinary");
        let admissions = dir.path().join("Admissions");
        std::fs::create_dir(&admissions).expect("fixture folder");
        let grant = Grant::open(
            &dir.path()
                .join("Admissions")
                .join(".")
                .join("..")
                .join("Admissions"),
            TerritoryPolicy::StrictOffice,
            "Synod",
        )
        .expect("an ordinary folder must open");
        assert_eq!(grant.root(), admissions);
        assert_eq!(grant.mint(&[]).as_str(), "Admissions");
    }

    #[test]
    fn a_name_is_minted_from_the_leaf_past_the_names_taken() {
        let (_dir, grant) = granted("grant-mint");
        let taken =
            ["Admissions", "Admissions 2"].map(|name| FolderName::new(name.into()).unwrap());
        assert_eq!(grant.mint(&taken.each_ref()).as_str(), "Admissions 3");
        let dir = workshop("grant-mint-long");
        let long = dir.path().join("é".repeat(120));
        std::fs::create_dir(&long).expect("a long folder");
        let name = Grant::open(&long, TerritoryPolicy::StrictOffice, "Synod")
            .expect("it opens")
            .mint(&[]);
        assert_eq!(name.as_str(), "é".repeat(100));
    }

    #[test]
    fn a_root_equal_to_inside_or_around_a_shared_one_is_refused() {
        let dir = workshop("grant-overlap");
        let at = |rel: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(&path).expect("fixture folder");
            Grant::open(&path, TerritoryPolicy::StrictOffice, "Synod")
                .expect("fixture folder must open")
        };
        let (shared, beside) = (at("Admissions"), at("Finance"));
        let name = FolderName::new("Admissions".into()).expect("a name");
        let live = [(&name, &shared)];
        beside.clear_of(live).expect("a folder beside a shared one");
        for (other, says) in [
            (at("Admissions"), "already shared"),
            (at("Admissions/2026"), "lies inside"),
        ] {
            let why = other.clear_of(live).expect_err("an overlap");
            assert!(why.contains(says) && why.contains("Admissions"), "{why}");
        }
        let around = Grant::open(dir.path(), TerritoryPolicy::StrictOffice, "Synod")
            .expect("the workshop opens");
        let why = around.clear_of(live).expect_err("an overlap");
        assert!(why.contains("holds"), "{why}");
    }

    #[test]
    fn workspace_policy_permits_repo_or_dotfile_folder_under_home_while_refusing_root() {
        let dir = workshop("grant-workspace");
        let repo = dir.path().join("my-repo");
        std::fs::create_dir_all(repo.join(".git")).expect("repo fixture");
        let grant = Grant::open(&repo, TerritoryPolicy::Workspace, "Synod")
            .expect("workspace policy permits repo under home/workshop");
        assert_eq!(grant.root(), repo);

        #[cfg(unix)]
        {
            let err = Grant::open(Path::new("/"), TerritoryPolicy::Workspace, "Synod")
                .expect_err("root must be refused even under workspace policy");
            assert!(err.contains("whole disk"));
        }
    }

    fn granted(tag: &str) -> (tempfile::TempDir, Grant) {
        let dir = workshop(tag);
        let root = dir.path().join("Admissions");
        std::fs::create_dir(&root).expect("granted folder");
        let grant = Grant::open(&root, TerritoryPolicy::StrictOffice, "Synod")
            .expect("fixture folder must open");
        (dir, grant)
    }
}
