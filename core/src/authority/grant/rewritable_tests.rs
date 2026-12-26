//! A grant read again after its own programs have been at what they may write.

use super::freeze::{GrantResolver, PathBase, WrittenPath};
use super::value::{ExecTable, ExtendedGrant, FsTable, Grant, Target};
use crate::authority::policy::{Baseline, FsOp, GrantStack, Program, Resolved};
use crate::environ::EnvVars;
use crate::error::Error;
use crate::path::CwdPath;
use crate::test_helper::{Tree, absolute, located, stack, trace};

/// `work` is the project; all else lies beside it.
struct World {
    _tmp: tempfile::TempDir,
    tree: Tree,
}

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tool = |dir: &str| format!("{dir}/jq{}", std::env::consts::EXE_SUFFIX);
        let files = [
            "work/notes",
            "work/sub/kept",
            "home/",
            "out/x/f",
            "out/y/f",
            "secret/key",
        ];
        let tools = ["out/sys", "out/x", "out/y", "work/sub"].map(tool);
        let tree = Tree::lay(
            tmp.path(),
            files.into_iter().chain(tools.iter().map(String::as_str)),
        );
        let world = Self { _tmp: tmp, tree };
        for tool in tools {
            world.executable(&tool);
        }
        world.executable("secret/key");
        world
    }

    fn executable(&self, name: &str) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(self.tree.path(name), mode).unwrap();
        }
        #[cfg(windows)]
        let _ = (self, name);
    }

    /// Point the link `at` to `to`, as a program that writes its folder may.
    fn link(&self, at: &str, to: &str) {
        let (at, to) = (self.tree.path(at), self.tree.path(to));
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&at);
            std::os::unix::fs::symlink(to, at).unwrap();
        }
        #[cfg(windows)]
        {
            let _ = std::fs::remove_dir(&at).or_else(|_| std::fs::remove_file(&at));
            if to.is_file() {
                std::os::windows::fs::symlink_file(to, at).unwrap();
            } else {
                std::os::windows::fs::symlink_dir(to, at).unwrap();
            }
        }
    }

    fn resolver(&self, path: &[&str]) -> GrantResolver {
        let path = std::env::join_paths(path.iter().map(|dir| self.tree.path(dir))).unwrap();
        let env = EnvVars::from_pairs([
            ("HOME", self.tree.at("home")),
            ("PATH", path.into_string().unwrap()),
            ("CARGO_HOME", self.tree.at("work/.cargo")),
        ])
        .unwrap();
        let cwd = CwdPath::new(self.tree.path("work")).unwrap();
        GrantResolver::at(env, cwd)
    }

    fn resolve(&self, grant: &Grant) -> Result<Grant<Resolved>, Error> {
        grant.resolve("test", &self.resolver(&["work/.venv/bin", "out/sys"]))
    }

    fn reads(&self, stack: &GrantStack, file: &str) -> bool {
        let trace = trace(self.tree.path(file));
        stack.admits_fs(&Baseline::default(), FsOp::Read, &trace)
    }

    fn writes(&self, stack: &GrantStack, file: &str) -> bool {
        let trace = trace(self.tree.path(file));
        stack.admits_fs(&Baseline::default(), FsOp::Write, &trace)
    }

    fn runs(&self, stack: &GrantStack, file: &str) -> bool {
        let program = Program::File {
            arg0: self.tree.path(file),
            located: Box::new(located(self.tree.path(file))),
        };
        stack.admit(&Baseline::default(), program).is_ok()
    }

    /// `grant` is refused for a link, which the refusal names with where it
    /// leads.
    fn refused(&self, grant: &Grant, resolver: &GrantResolver, link: &str, target: &str) {
        let error = grant
            .resolve("test", resolver)
            .expect_err("a led entry is refused")
            .describe();
        for name in [link, target] {
            let name = crate::path::shown(self.tree.path(name));
            assert!(error.contains(&name), "{name} not in: {error}");
        }
    }
}

fn cwd(sub: &str) -> WrittenPath {
    PathBase::Cwd.path(sub)
}

fn project() -> Vec<WrittenPath> {
    vec![cwd(".")]
}

fn fs(read: Vec<WrittenPath>, write: Vec<WrittenPath>, deny: Vec<WrittenPath>) -> FsTable {
    FsTable { read, write, deny }
}

fn allow(allow: Vec<Target>) -> ExecTable {
    ExecTable {
        allow,
        deny: vec![],
    }
}

/// A grant that writes the project and runs `targets`.
fn building(targets: Vec<Target>) -> Grant {
    Grant {
        fs: Some(fs(vec![], project(), vec![])),
        exec: Some(allow(targets)),
        ..Grant::default()
    }
}

fn select(name: &str) -> Target {
    Target::Select(name.parse().unwrap())
}

fn jq() -> Target {
    Target::Name("jq".into())
}

#[test]
fn a_linked_folder_on_path_is_refused() {
    let world = World::new();
    world.link("work/.venv/bin", "secret");
    let resolver = world.resolver(&["work/.venv/bin"]);
    let grant = building(vec![select("path")]);
    world.refused(&grant, &resolver, "work/.venv/bin", "secret");
}

#[test]
fn a_linked_place_is_refused_whoever_reads_it() {
    let world = World::new();
    world.link("work/data", "secret");
    for (read, write) in [
        (vec![cwd("data")], project()),
        (vec![], vec![cwd("."), cwd("data")]),
    ] {
        let grant = Grant {
            fs: Some(fs(read, write, vec![])),
            ..Grant::default()
        };
        let resolver = world.resolver(&[]);
        for _ in 0..2 {
            world.refused(&grant, &resolver, "work/data", "secret");
        }
    }
}

#[test]
fn a_linked_folder_of_a_toolchain_is_refused() {
    let world = World::new();
    world.link("work/.cargo/bin", "secret");
    let grant = building(vec![select("cargo")]);
    let resolver = world.resolver(&[]);
    world.refused(&grant, &resolver, "work/.cargo/bin", "secret");
}

#[test]
fn a_name_is_not_looked_for_where_the_grant_writes() {
    let world = World::new();
    let tool = format!("jq{}", std::env::consts::EXE_SUFFIX);
    let planted = format!("work/.venv/bin/{tool}");
    let system = format!("out/sys/{tool}");
    // A file of its own, then a link to another program.
    std::fs::create_dir_all(world.tree.path("work/.venv/bin")).unwrap();
    std::fs::copy(world.tree.path(&system), world.tree.path(&planted)).unwrap();
    let held = stack([world.resolve(&building(vec![jq()])).unwrap()]);
    assert!(!world.runs(&held, &planted));
    assert!(world.runs(&held, &system));

    std::fs::remove_file(world.tree.path(&planted)).unwrap();
    world.link(&planted, "secret/key");
    let held = stack([world.resolve(&building(vec![jq()])).unwrap()]);
    assert!(!world.runs(&held, "secret/key"));
    assert!(world.runs(&held, &system));
}

#[test]
fn a_name_reached_by_a_link_that_the_grant_writes_allows_no_file() {
    let world = World::new();
    let tool = format!("jq{}", std::env::consts::EXE_SUFFIX);
    world.link("work/bin", "out/x");
    let resolver = world.resolver(&["work/bin"]);
    let layer = building(vec![jq()]).resolve("test", &resolver).unwrap();
    assert!(!world.runs(&stack([layer]), &format!("out/x/{tool}")));
}

/// Two programs of the same name: what `PATH` finds first stays denied, though
/// it lies in the project, and so is what it would find without the project.
#[test]
fn a_denied_name_denies_what_is_first_on_path_and_what_is_first_outside_the_writing() {
    let world = World::new();
    let tool = |dir: &str| format!("{dir}/jq{}", std::env::consts::EXE_SUFFIX);
    let other = |dir: &str| format!("{dir}/other{}", std::env::consts::EXE_SUFFIX);
    for dir in ["work/sub", "out/sys"] {
        std::fs::hard_link(world.tree.path(&tool(dir)), world.tree.path(&other(dir))).unwrap();
    }
    let mut grant = building(vec![
        Target::Dir(cwd(".")),
        Target::Dir(absolute(world.tree.path("out"))),
    ]);
    grant.exec.as_mut().unwrap().deny = vec![jq()];
    let resolver = world.resolver(&["work/sub", "out/sys", "out/x"]);
    let held = stack([grant.resolve("test", &resolver).unwrap()]);
    for dir in ["work/sub", "out/sys"] {
        assert!(!world.runs(&held, &tool(dir)), "{dir}");
        #[cfg(unix)]
        assert!(!world.runs(&held, &other(dir)), "{dir}");
    }
}

/// A denied name that a link in the project leads to a program denied nowhere else.
#[test]
fn a_denied_name_that_a_link_leads_is_refused() {
    let world = World::new();
    let tool = format!("jq{}", std::env::consts::EXE_SUFFIX);
    world.link(&format!("work/bin/{tool}"), "secret/key");
    let mut grant = building(vec![]);
    grant.exec.as_mut().unwrap().deny = vec![jq()];
    let resolver = world.resolver(&["work/bin", "out/sys"]);
    world.refused(&grant, &resolver, &format!("work/bin/{tool}"), "secret/key");
    // What is denied as another file, or by its very name, is denied already.
    for other in ["out/sys", "out/x"] {
        world.link(&format!("work/bin/{tool}"), &format!("{other}/{tool}"));
        assert!(grant.resolve("test", &resolver).is_ok(), "{other}");
    }
}

#[test]
fn a_denial_that_a_link_leads_is_refused() {
    let world = World::new();
    world.link("work/secrets", "out/x/f");
    let grant = Grant {
        fs: Some(fs(
            vec![absolute(world.tree.path("out"))],
            project(),
            vec![cwd("secrets")],
        )),
        ..Grant::default()
    };
    let resolver = world.resolver(&[]);
    world.refused(&grant, &resolver, "work/secrets", "out/x/f");
}

#[test]
fn a_led_entry_stands_where_an_entry_that_is_not_led_says_as_much() {
    let world = World::new();
    world.link("work/inside", "work/sub");
    world.link("work/outside", "out/x");
    world.link("work/file", "out/x/f");
    let beside = |name: &str| absolute(world.tree.path(name));
    for grant in [
        // Lets write.
        Grant {
            fs: Some(fs(vec![cwd("inside")], project(), vec![])),
            exec: Some(allow(vec![Target::Dir(cwd("inside"))])),
            ..Grant::default()
        },
        // Allows the same.
        Grant {
            fs: Some(fs(vec![cwd("outside"), beside("out/x")], project(), vec![])),
            exec: Some(allow(vec![
                Target::Dir(cwd("outside")),
                Target::Dir(beside("out")),
            ])),
            ..Grant::default()
        },
        // Denies the same.
        Grant {
            fs: Some(fs(vec![], project(), vec![cwd("file"), beside("out/x")])),
            ..Grant::default()
        },
    ] {
        world
            .resolve(&grant)
            .unwrap_or_else(|e| panic!("{grant:?}: {}", e.describe()));
    }
}

#[test]
fn an_extension_is_resolved_with_what_it_extends() {
    let world = World::new();
    world.link("work/data", "secret");
    let base = Grant {
        fs: Some(fs(vec![cwd("data")], vec![], vec![])),
        ..Grant::default()
    };
    let writing = Grant {
        fs: Some(fs(vec![], project(), vec![])),
        ..Grant::default()
    };
    let naming = |extension: Grant| ExtendedGrant {
        grant: base.clone(),
        extension: Some(extension),
    };
    let resolver = world.resolver(&[]);
    assert!(
        naming(writing.clone())
            .resolve(["test"; 2], &resolver)
            .is_err()
    );
    let mut saying = writing;
    saying.fs.as_mut().unwrap().read = vec![absolute(world.tree.path("secret"))];
    let layer = naming(saying).resolve(["test"; 2], &resolver).unwrap();
    assert!(world.reads(&stack([layer]), "secret/key"));
}

#[test]
fn two_led_entries_do_not_excuse_each_other() {
    let world = World::new();
    world.link("work/one", "secret");
    world.link("work/two", "secret");
    let grant = Grant {
        fs: Some(fs(vec![cwd("one"), cwd("two")], project(), vec![])),
        ..Grant::default()
    };
    let resolver = world.resolver(&[]);
    world.refused(&grant, &resolver, "work/one", "secret");
}

#[test]
fn a_link_that_climbs_out_or_leaves_by_a_written_folder_is_led() {
    let world = World::new();
    let resolver = world.resolver(&[]);
    let reading = |place: WrittenPath| Grant {
        fs: Some(fs(vec![place], project(), vec![])),
        ..Grant::default()
    };
    world.link("work/up", "");
    world.refused(&reading(cwd("up")), &resolver, "work/up", "");

    // A link outside the project that passes through a folder in it.
    #[cfg(unix)]
    {
        let through = world.tree.path("work/sub/../../secret");
        std::os::unix::fs::symlink(through, world.tree.path("out/climb")).unwrap();
        let climb = absolute(world.tree.path("out/climb"));
        world.refused(&reading(climb), &resolver, "work/sub", "secret");
    }
}

/// Nor by a link to the root that lies outside what is written.
#[test]
fn a_grant_that_leaves_writing_unrestricted_is_led_by_nothing() {
    let world = World::new();
    world.link("work/.venv/bin", "out/x");
    let tool = format!("out/x/jq{}", std::env::consts::EXE_SUFFIX);
    let everywhere = Some(fs(
        vec![cwd(".venv/bin")],
        vec![cwd("."), PathBase::Absolute.path("/")],
        vec![],
    ));
    #[cfg(unix)]
    std::os::unix::fs::symlink("/", world.tree.path("out/all")).unwrap();
    let linked = cfg!(unix).then(|| {
        let all = absolute(world.tree.path("out/all"));
        Some(fs(vec![], vec![cwd("."), all], vec![]))
    });
    for fs in [None, everywhere].into_iter().chain(linked) {
        let grant = Grant {
            fs,
            exec: Some(allow(vec![jq()])),
            ..Grant::default()
        };
        let resolver = world.resolver(&["work/.venv/bin"]);
        let held = stack([grant.resolve("test", &resolver).unwrap()]);
        assert!(world.runs(&held, &tool));
    }
}

/// Repointing a link that a grant's programs may rewrite changes nothing that
/// an admitted grant says outside what they may write.
#[test]
fn what_a_grant_says_outside_its_writing_does_not_follow_its_links() {
    const TARGETS: [&str; 5] = ["work/sub", "out/x", "out/y", "secret", "."];
    let world = World::new();
    let tool = format!("jq{}", std::env::consts::EXE_SUFFIX);
    let outside = [
        "out/x/f".to_owned(),
        "out/y/f".to_owned(),
        "secret/key".to_owned(),
        format!("out/x/{tool}"),
        format!("out/y/{tool}"),
        format!("out/sys/{tool}"),
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % n as u64).unwrap()
    };
    let places = [
        cwd("."),
        cwd("sub"),
        cwd("l"),
        cwd("m"),
        absolute(world.tree.path("out/x")),
        absolute(world.tree.path("secret")),
    ];
    for _ in 0..300 {
        let pick = |below: &mut dyn FnMut(usize) -> usize, from: &[WrittenPath]| {
            (from.iter().filter(|_| below(4) == 0).cloned()).collect::<Vec<_>>()
        };
        let read = pick(&mut below, &places);
        let mut write = pick(&mut below, &places);
        write.push(cwd("."));
        let deny = pick(&mut below, &places[1..]);
        let dirs = pick(&mut below, &places).into_iter().map(Target::Dir);
        let mut exec = allow(dirs.collect());
        exec.allow.extend((below(2) == 0).then(jq));
        exec.allow.extend((below(4) == 0).then(|| select("path")));
        let denied = pick(&mut below, &places[1..]);
        exec.deny = denied.into_iter().map(Target::Dir).collect();
        let grant = Grant {
            fs: Some(fs(read, write, deny)),
            exec: Some(exec),
            ..Grant::default()
        };
        // What it may write by name is inside its writing, so not asked about.
        let written: Vec<_> = (grant.fs.iter())
            .flat_map(|fs: &FsTable| &fs.write)
            .collect();
        let beyond: Vec<_> = (outside.iter())
            .filter(|file| {
                let file = world.tree.path(file);
                !written
                    .iter()
                    .any(|place| file.starts_with(&place.payload) && place.payload != ".")
            })
            .collect();
        let mut said = None;
        for _ in 0..6 {
            let (l, m) = (TARGETS[below(5)], TARGETS[below(5)]);
            world.link("work/l", l);
            world.link("work/m", m);
            let resolver = world.resolver(&["work/l", "work/m", "out/sys"]);
            let Ok(layer) = grant.resolve("test", &resolver) else {
                continue;
            };
            let held = stack([layer]);
            let now: Vec<_> = (beyond.iter())
                .map(|file| {
                    let file = file.as_str();
                    (
                        world.reads(&held, file),
                        world.writes(&held, file),
                        world.runs(&held, file),
                    )
                })
                .collect();
            let before = said.get_or_insert_with(|| now.clone());
            assert_eq!(*before, now, "l -> {l}, m -> {m}, {grant:?}");
        }
    }
}

/// Every program runs, but a folder said to run is read too.
#[test]
fn that_every_program_runs_excuses_no_folder() {
    let world = World::new();
    world.link("work/bin", "secret");
    let grant = ExtendedGrant {
        grant: Grant {
            exec: None,
            ..building(vec![])
        },
        extension: Some(Grant {
            exec: Some(allow(vec![Target::Dir(cwd("bin"))])),
            ..Grant::default()
        }),
    };
    assert!(grant.resolve(["test"; 2], &world.resolver(&[])).is_err());
}

/// A link outside the project to a file in it, which a program may remove.
#[test]
fn a_name_that_leads_into_the_project_is_passed_over() {
    let world = World::new();
    let tool = |dir: &str| format!("{dir}/jq{}", std::env::consts::EXE_SUFFIX);
    world.link(&tool("home/bin"), &tool("work/sub"));
    let resolver = world.resolver(&["home/bin", "out/sys"]);
    let held = stack([building(vec![jq()]).resolve("test", &resolver).unwrap()]);
    assert!(world.runs(&held, &tool("out/sys")) && !world.runs(&held, &tool("work/sub")));
}

/// A denial holds a link and its target, so both must be denied elsewhere.
#[test]
fn a_denied_link_that_a_link_leads_to_is_judged_too() {
    let world = World::new();
    world.link("out/x/slink", "secret/key");
    world.link("work/to", "out/x");
    let grant = |deny| Grant {
        fs: Some(fs(vec![], project(), deny)),
        ..Grant::default()
    };
    let (led, key) = (cwd("to/slink"), absolute(world.tree.path("secret/key")));
    let resolver = world.resolver(&[]);
    let refused = grant(vec![led.clone(), key]);
    world.refused(&refused, &resolver, "work/to", "out/x/slink");
    let whole = grant(vec![led, absolute(world.tree.path("out/x/slink"))]);
    assert!(whole.resolve("test", &resolver).is_ok());
}

/// A `.git` file that the project's programs may take away chooses what is
/// denied; what it leads to claims the project, so it may be allowed.
#[test]
fn a_git_directory_that_a_pointer_names_is_allowed_and_not_denied() {
    let world = World::new();
    let spelled = |name: &str| crate::path::shown(world.tree.path(name));
    std::fs::create_dir_all(world.tree.path("out/store")).unwrap();
    std::fs::write(
        world.tree.path("work/.git"),
        format!("gitdir: {}\n", spelled("out/store")),
    )
    .unwrap();
    std::fs::write(
        world.tree.path("out/store/gitdir"),
        format!("{}\n", spelled("work/.git")),
    )
    .unwrap();
    let git = |sub: &str| PathBase::Gitdir.path(sub);
    let grant = |deny| Grant {
        fs: Some(fs(vec![git(".")], project(), deny)),
        ..Grant::default()
    };
    let resolver = world.resolver(&[]);
    let held = stack([grant(vec![]).resolve("test", &resolver).unwrap()]);
    assert!(world.reads(&held, "out/store/gitdir"));
    world.refused(
        &grant(vec![git("gitdir")]),
        &resolver,
        "work/.git",
        "out/store/gitdir",
    );
    let whole = grant(vec![
        git("gitdir"),
        absolute(world.tree.path("out/store/gitdir")),
    ]);
    assert!(whole.resolve("test", &resolver).is_ok());
}

/// So too one above the project, while the project has none of its own; the
/// project's own git directory is reached by nothing.
#[test]
fn a_git_directory_above_what_is_written_is_not_denied_by_name() {
    let world = World::new();
    std::fs::create_dir_all(world.tree.path("work/.git")).unwrap();
    std::fs::create_dir_all(world.tree.path("work/sub/deep")).unwrap();
    let grant = Grant {
        fs: Some(fs(vec![], project(), vec![PathBase::Gitdir.path("config")])),
        ..Grant::default()
    };
    assert!(grant.resolve("test", &world.resolver(&[])).is_ok());
    let inner = CwdPath::new(world.tree.path("work/sub")).unwrap();
    let resolver = GrantResolver::at(EnvVars::new(), inner);
    world.refused(&grant, &resolver, "work/sub/.git", "work/.git/config");
}

/// An allowance follows the repository that is found, so one that holds
/// another is kept safe by its path.
#[test]
fn an_outer_repository_denied_by_its_path_stays_denied_when_the_inner_one_goes() {
    let world = World::new();
    for dir in ["work/.git", "work/sub/.git"] {
        std::fs::create_dir_all(world.tree.path(dir)).unwrap();
        std::fs::write(world.tree.path(dir).join("config"), "").unwrap();
    }
    let grant = |deny| Grant {
        fs: Some(fs(vec![], vec![cwd("."), PathBase::Gitdir.path(".")], deny)),
        ..Grant::default()
    };
    let outer = || vec![absolute(world.tree.path("work/.git"))];
    let inner = CwdPath::new(world.tree.path("work/sub")).unwrap();
    let resolver = GrantResolver::at(EnvVars::new(), inner);
    let writes = |deny| {
        let held = stack([grant(deny).resolve("test", &resolver).unwrap()]);
        world.writes(&held, "work/.git/config")
    };
    assert!(!writes(vec![]) && !writes(outer()));
    std::fs::remove_dir_all(world.tree.path("work/sub/.git")).unwrap();
    assert!(writes(vec![]), "the repository found is the outer one");
    assert!(!writes(outer()));
}

/// A program allowed or denied that is not there says nothing of what is beneath it.
#[test]
fn an_absent_program_excuses_nothing_beneath_it() {
    let world = World::new();
    world.link("work/tool", "out/none/tool");
    let resolver = world.resolver(&[]);
    let none = |name: &str| Target::File(absolute(world.tree.path(name)));
    for (other, stands) in [("out/none", false), ("out/none/tool", true)] {
        let targets = vec![Target::File(cwd("tool")), none(other)];
        let allowing = building(targets.clone());
        let mut denying = building(vec![]);
        denying.exec.as_mut().unwrap().deny = targets;
        for grant in [allowing, denying] {
            assert_eq!(
                grant.resolve("test", &resolver).is_ok(),
                stands,
                "{grant:?}"
            );
        }
    }
}

/// Out of the project by `..`, a denied `gitdir` is where the project's own `.git` puts it, so
/// making or removing that one may not move it.
#[test]
fn a_denial_that_leaves_the_git_directory_does_not_follow_it() {
    let world = World::new();
    let reading = |deny| Grant {
        fs: Some(fs(vec![absolute(world.tree.path("out"))], project(), deny)),
        ..Grant::default()
    };
    let resolver = world.resolver(&[]);
    let inside = reading(vec![PathBase::Gitdir.path("config")]);
    let beside = reading(vec![PathBase::Gitdir.path("../out/x")]);
    assert!(inside.resolve("test", &resolver).is_ok());
    world.refused(&beside, &resolver, "work/.git", "out/x");
    std::fs::create_dir(world.tree.path("work/.git")).unwrap();
    assert!(inside.resolve("test", &resolver).is_ok());
    assert!(beside.resolve("test", &resolver).is_ok());
}

/// A `.git` link outside what is written, that goes through a link there.
#[cfg(unix)]
#[test]
fn a_denied_git_directory_keeps_the_route_of_its_link() {
    let world = World::new();
    let config = format!("[core]\n\tworktree = {}\n", world.tree.at("home"));
    std::fs::create_dir(world.tree.path("out/store")).unwrap();
    std::fs::write(world.tree.path("out/store/config"), config).unwrap();
    world.link("work/way", "out/store");
    world.link("home/.git", "work/way");
    let home = CwdPath::new(world.tree.path("home")).unwrap();
    let grant = Grant {
        fs: Some(fs(
            vec![],
            vec![absolute(world.tree.path("work"))],
            vec![PathBase::Gitdir.path("config")],
        )),
        ..Grant::default()
    };
    let resolver = GrantResolver::at(EnvVars::new(), home);
    world.refused(&grant, &resolver, "work/way", "out/store/config");
}

/// A program of a denied name that the project links to within itself, as
/// `node_modules/.bin` does, may be copied there anyway.
#[test]
fn a_denied_name_that_the_project_links_within_itself_refuses_nothing() {
    let world = World::new();
    let tool = format!("work/bin/jq{}", std::env::consts::EXE_SUFFIX);
    std::fs::rename(world.tree.path("work/notes"), world.tree.path("work/js")).unwrap();
    world.executable("work/js");
    world.executable("work/sub/kept");
    world.link(&tool, "work/js");
    let mut grant = building(vec![Target::Dir(cwd("."))]);
    grant.exec.as_mut().unwrap().deny = vec![jq()];
    let resolver = world.resolver(&["work/bin", "out/sys"]);
    let held = stack([grant.resolve("test", &resolver).unwrap()]);
    assert!(!world.runs(&held, &tool) && world.runs(&held, "work/sub/kept"));
}

/// A grant that says nothing of writing writes what those above it let it.
#[test]
fn a_layer_is_led_by_what_the_layers_above_it_let_be_written() {
    let world = World::new();
    world.link("work/bin", "out/x");
    let above = stack([world.resolve(&building(vec![])).unwrap()]);
    let resolver = world.resolver(&[]);
    let grant = Grant {
        exec: Some(allow(vec![Target::Dir(cwd("bin"))])),
        ..Grant::default()
    };
    assert!(grant.resolve("test", &resolver).is_ok());
    world.refused(&grant, &resolver.under(&above), "work/bin", "out/x");
}

/// So is one of several that hold together, in either order, unless it says itself what is
/// written.
#[test]
fn a_peer_is_led_by_what_its_peers_let_be_written() {
    let world = World::new();
    world.link("work/bin", "out/x");
    let writes = building(vec![]);
    let runs = |dir| Grant {
        exec: Some(allow(vec![Target::Dir(dir)])),
        ..Grant::default()
    };
    let resolver = world.resolver(&[]);
    for flip in [false, true] {
        let stand = |other| {
            let mut peers = vec![("a".into(), writes.clone()), ("b".into(), other)];
            if flip {
                peers.reverse();
            }
            resolver.peers(peers).is_ok()
        };
        assert!(!stand(runs(cwd("bin"))) && stand(runs(absolute(world.tree.path("out/x")))));
        assert!(stand(Grant {
            fs: Some(fs(vec![cwd("bin")], vec![], vec![])),
            ..Grant::default()
        }));
    }
}
