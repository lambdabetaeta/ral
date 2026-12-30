//! The assembled prompt's shape: section order and presence, the file chain
//! behind `Workspace`, and the grant section.

use super::*;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink as link;
#[cfg(windows)]
use std::os::windows::fs::symlink_file as link;

const HEADINGS: [&str; 9] = [
    "Ral",
    "Editing",
    "Builtins",
    "Tasks",
    "Context management",
    "Host",
    "Workspace",
    "Skills",
    "Surfacing",
];

/// A scratch tree under its canonical root, held for as long as the test runs.
fn tree() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    (tmp, root)
}

fn assembled(
    files: &[PathBuf],
    cwd: &Path,
    interactive: bool,
    edit: EditScheme,
) -> Result<String, String> {
    assemble(
        files,
        &GrantStack::root(),
        &Baseline::default(),
        &CwdPath::new(cwd.to_path_buf()).unwrap(),
        &[cwd],
        interactive,
        edit,
    )
}

/// The section headings `prompt` carries, in order.
fn headings(prompt: &str) -> Vec<&str> {
    prompt
        .lines()
        .filter_map(|line| line.strip_prefix("# "))
        .filter(|heading| HEADINGS.contains(heading))
        .collect()
}

fn plain(cwd: &Path, interactive: bool, edit: EditScheme) -> String {
    assembled(&[], cwd, interactive, edit).unwrap()
}

#[test]
fn sections_come_in_the_order_they_are_built() {
    let (_tmp, root) = tree();
    fs::write(root.join("AGENTS.md"), "workspace text").unwrap();
    let prompt = plain(&root, true, EditScheme::Replace);
    assert_eq!(headings(&prompt), HEADINGS);
    assert!(prompt.contains("workspace text"));
    assert!(prompt.contains(crate::skill::BUILTIN[0].0));
}

#[test]
fn workspace_appears_only_where_an_agents_file_is_found() {
    let spine = |workspace: &str| {
        assemble_spine(
            String::new(),
            EditScheme::Replace,
            Vec::new(),
            workspace.into(),
            &[],
            false,
        )
    };
    assert!(!headings(&spine("")).contains(&"Workspace"));
    assert!(headings(&spine("found")).contains(&"Workspace"));
}

/// `--system` replaces the persona and nothing after it.
#[test]
fn system_files_replace_only_the_persona() {
    let (_tmp, root) = tree();
    let (first, second) = (root.join("one.md"), root.join("two.md"));
    fs::write(&first, "first persona").unwrap();
    fs::write(&second, "second persona").unwrap();
    let default = plain(&root, true, EditScheme::Replace);
    let custom = assembled(&[first, second], &root, true, EditScheme::Replace).unwrap();
    assert!(custom.starts_with("first persona\n\nsecond persona\n\n# Ral"));
    assert!(default.starts_with(include_str!("../../data/system.md").trim_end()));
    assert_eq!(headings(&custom), headings(&default));
    assert!(custom.contains(RAL_REFERENCE.trim_end()));
}

/// As for a machine, `read` by a reader whom no grant holds back.
fn boot<T>(read: impl FnOnce(&Boot<'_>) -> T) -> T {
    let (stack, baseline, env) = (GrantStack::root(), Baseline::default(), EnvVars::new());
    let cwd = CwdPath::new(std::env::temp_dir()).unwrap();
    read(&Boot::new(&stack, &baseline, &env, &cwd))
}

fn lay(root: &Path, files: &[(&str, &str)]) {
    for (at, text) in files.iter().map(|(at, text)| (root.join(at), text)) {
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }
}

/// The operator's file, a link to anywhere, then the repo root down to `cwd`; a directory with
/// none is skipped.  Where his link leads through a shared folder, an agent may have laid the rest.
#[test]
fn agents_files_read_the_config_dir_first_then_the_repo_chain_outermost_first() {
    let (_tmp, root) = tree();
    lay(&root, &[("dots/rules", "own"), ("config/x", "outside")]);
    lay(&root, &[("repo/.git", ""), ("repo/AGENTS.md", "repo")]);
    lay(&root, &[("repo/middle/sub/AGENTS.md", "sub")]);
    let (config, sub) = (root.join("config"), root.join("repo/middle/sub"));
    let step = root.join("dots/rules");
    link(&step, config.join("AGENTS.md")).unwrap();
    let dots = ral_core::test_helper::real(root.join("dots"));
    let read = |shared: &dyn Fn(&RealPath) -> bool| {
        boot(|reader| {
            let links = |at: &_, own| from_shared(at, own, shared);
            read_agents(&[&sub], Some(&config), reader, &links)
        })
    };
    assert_eq!(read(&|_| false), "own\n\nrepo\n\nsub");
    assert_eq!(read(&|at| dots.contains(at)), "own\n\nrepo\n\nsub");
    fs::remove_file(&step).unwrap();
    link(config.join("x"), &step).unwrap();
    assert_eq!(read(&|at| dots.contains(at)), "repo\n\nsub");
}

/// It is told, for `NotFound` alone is silent, and the others are read.
#[test]
fn an_agents_file_that_cannot_be_read_is_skipped() {
    type Make = fn(&Path) -> std::io::Result<()>;
    let bad: &[(&str, Make)] = &[
        ("a folder", |at| fs::create_dir(at)),
        ("a loop", |at| link(at, at)),
        ("no UTF-8", |at| fs::write(at, [0xff, 0xfe])),
        ("too large", |at| {
            fs::File::create(at)?.set_len(ral_core::io::TEXT_LIMIT as u64 + 1)
        }),
        #[cfg(unix)]
        ("a pipe", |at| {
            let made = std::process::Command::new("mkfifo").arg(at).status();
            made.map(|made| assert!(made.success()))
        }),
    ];
    for (what, make) in bad {
        let (_tmp, root) = tree();
        lay(&root, &[(".git", ""), ("sub/AGENTS.md", "sub")]);
        let (sub, above) = (root.join("sub"), root.join("AGENTS.md"));
        make(&above).unwrap();
        let read = boot(|reader| read_agents(&[&sub], None, reader, &|_, _| true));
        assert_eq!(read, "sub", "{what}");
        let failure = boot(|reader| reader.read_guidance(&above, |_| true)).unwrap_err();
        let silent = matches!(failure, LocateError::Io(e) if e.kind() == ErrorKind::NotFound);
        assert!(!silent, "{what}");
    }
}

/// A machine shares `part` alone; of a file that a link leads to outside it, the prompt has nothing.
#[test]
fn a_link_gives_a_machine_no_file_from_outside_the_shared_folders() {
    let (_tmp, root) = tree();
    let (repo, outside) = (root.join("repo"), root.join("outside/AGENTS.md"));
    let (part, own) = (repo.join("part"), repo.join("part/AGENTS.md"));
    let laid = [
        ("outside/AGENTS.md", "text-out"),
        ("repo/.git", ""),
        ("repo/AGENTS.md", "text-above"),
        ("repo/part/AGENTS.md", "text-part"),
        ("repo/part/notes", "text-notes"),
    ];
    lay(&root, &laid);
    let folder = ral_core::test_helper::real(&part);
    let told = || {
        let profile = crate::policy::Profile::Reasonable;
        let prompt =
            assemble_guest(&[], &[&folder], false, EditScheme::Replace, profile, false).unwrap();
        let texts = prompt.lines().filter(|line| line.starts_with("text-"));
        texts.collect::<Vec<_>>().join(" ")
    };
    let relink = |to: &Path, at: &Path| {
        fs::rename(at, root.join("was")).unwrap();
        link(to, at).unwrap();
        told()
    };
    assert_eq!(told(), "text-above text-part");
    let inside = relink(&part.join("notes"), &own);
    assert_eq!(inside, "text-above text-notes");
    assert_eq!(relink(&outside, &own), "text-above");
    assert_eq!(relink(&outside, &repo.join("AGENTS.md")), "");
    fs::remove_file(root.join("was")).unwrap();
    assert_eq!(relink(&root.join("outside"), &part), "");
}

/// Without a layer there is nothing to describe or to be denied: no legend,
/// no grant, where any layer brings both.
#[test]
fn a_stack_without_layers_is_ambient_and_describes_none() {
    let grants = |layers| Grants {
        layers,
        gpu_unheld: false,
        exec_spawn_only: false,
        not_given: Vec::new(),
    };
    let ambient = grant_section(&grants(Vec::new()));
    let empty = Grant::default();
    let described = grant_section(&grants(vec![empty]));
    assert!(described.contains("\ngrant []\n") && !ambient.contains("grant ["));
    let legend = GRANT_LEGEND.trim_end();
    assert!(described.contains(legend) && !ambient.contains(legend));
}

/// So a resume finds the prompt it recorded.
#[test]
fn a_prompt_tells_neither_its_day_nor_the_order_its_skills_were_made_in() {
    let (_tmp, root) = tree();
    let names = ["a-skill", "b-skill", "c-skill"];
    let boot = |made: [usize; 3]| {
        for index in made {
            super::tests::lay_skill(&root, names[index]);
        }
        let prompt = plain(&root, true, EditScheme::Replace);
        fs::remove_dir_all(root.join(".agents")).unwrap();
        prompt
    };
    let first = boot([0, 1, 2]);
    assert_eq!(boot([2, 0, 1]), first);
    let now = host::now().unwrap();
    let (day, _) = now.split_once(' ').unwrap();
    assert!(!first.contains(day), "{day}: {first}");
    let listed = names.map(|name| first.find(&format!("- {name}:")).unwrap());
    assert!(listed.is_sorted(), "{first}");
}
