use super::*;

/// Discovers as an agent at `cwd` would, under `grants`.
fn discover<T>(
    grants: &GrantStack,
    cwd: &Path,
    find: impl FnOnce(&mut Boot<'_>) -> Vec<T>,
) -> Vec<T> {
    let (baseline, env) = (Baseline::default(), EnvVars::new());
    let cwd = CwdPath::new(cwd.to_path_buf()).unwrap();
    find(&mut Boot::new(grants, &baseline, &env, &cwd))
}

/// The skills under `cwd`'s own roots, whatever they hold.
fn found(cwd: &Path) -> Vec<SkillLocation> {
    let roots = roots_in(cwd, None, None);
    discover(&GrantStack::root(), cwd, |boot| discover_all(&roots, boot))
}

/// The names of the skills listed from `cwd`'s own roots.
fn listed(cwd: &Path) -> Vec<String> {
    let roots = roots_in(cwd, None, None);
    let listed = discover(&GrantStack::root(), cwd, |boot| {
        discover_metadata(&roots, boot)
    });
    listed.into_iter().map(|skill| skill.name).collect()
}

/// A skill directory `name` under `root`, its `SKILL.md` holding `md`.
fn write_skill(root: &Path, name: &str, md: impl AsRef<[u8]>) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), md).unwrap();
}

fn skill_md(name: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: d\n---\n{body}\n")
}

fn builtin_names() -> impl Iterator<Item = &'static str> {
    BUILTIN.iter().map(|(name, _)| *name)
}

/// The directory a found skill was read from; `None` for a built-in.
fn dir_of(found: &SkillLocation) -> Option<&Path> {
    match &found.source {
        SkillSource::Disk { dir, .. } => Some(dir),
        SkillSource::Builtin(_) => None,
    }
}

#[test]
fn a_name_is_short_lowercase_words_joined_by_single_hyphens() {
    for name in ["a", "pdf-processing", "3d-printing", &"a".repeat(64)] {
        assert!(valid_skill_name(name), "{name}");
    }
    for name in [
        "",
        "-pdf",
        "pdf-",
        "pdf--x",
        "PDF",
        "pdf_x",
        &"a".repeat(65),
    ] {
        assert!(!valid_skill_name(name), "{name}");
    }
}

/// Each way a frontmatter can fail, against the one good spelling.
#[test]
fn a_frontmatter_must_declare_a_matching_valid_name_and_a_description() {
    let parse = |raw| skill_from_frontmatter(raw, "my-skill", &SkillPlace::Builtin);
    assert!(parse("---\nname: my-skill\ndescription: x\n---\n").is_ok());
    for bad in [
        "# no frontmatter at all\n",
        "---\nname: [unclosed\ndescription: x\n---\n",
        "---\nname: 7\ndescription: x\n---\n",
        "---\nname: My-Skill\ndescription: x\n---\n",
        "---\nname: other\ndescription: x\n---\n",
        "---\nname: my-skill\n---\n",
        "---\ndescription: x\n---\n",
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn shared_roots_follow_project_then_personal_precedence() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    let cwd = repo.join("src");
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(repo.join(".git"), "gitdir: elsewhere\n").unwrap();
    let expected = [
        cwd.join(".exarch/skills"),
        cwd.join(".agents/skills"),
        repo.join(".agents/skills"),
        config.join("skills"),
        home.join(".agents/skills"),
    ];
    let roots = roots_in(&cwd, Some(&config), Some(&home));
    assert_eq!(roots, expected);
    for (index, root) in expected.iter().enumerate() {
        let body = format!("body {index}");
        for name in ["dup".to_owned(), format!("skill-{index}")] {
            write_skill(root, &name, skill_md(&name, &body));
        }
    }
    let all = discover(&GrantStack::root(), &cwd, |boot| discover_all(&roots, boot));
    assert_eq!(all.len(), 6 + BUILTIN.len());
    let dup: Vec<_> = all.iter().filter(|found| found.name == "dup").collect();
    let [dup] = dup[..] else {
        panic!("the first root's shadows the others")
    };
    assert_eq!(dir_of(dup), Some(expected[0].join("dup").as_path()));
    assert_eq!(read_skill_body(dup).unwrap(), "body 0");
}

/// Discovery is judged by the stack the agent runs under: a skill directory
/// it refuses, and a root it does not read, are not found.
#[test]
fn discovery_under_a_restricted_stack_finds_only_what_it_may_read() {
    use ral_core::authority::grant::value::{Grant, Side, listed as items};
    use ral_core::test_helper::absolute;
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let (work, config) = (root.join("work"), root.join("config"));
    for dir in [
        work.join(".exarch/skills/alpha"),
        work.join(".exarch/skills/beta"),
        work.join(".agents/skills/shared"),
        work.join(".agents/skills/hidden"),
        config.join("skills/gamma"),
        config.join(".agents/skills/personal"),
    ] {
        write_skill(&dir, "", "---\ndescription: d\n---\n");
    }
    let grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        allow: Side {
            read: items([absolute(&work)]),
            ..Side::default()
        },
        deny: Side {
            read: items([
                absolute(work.join(".exarch/skills/beta")),
                absolute(work.join(".agents/skills/hidden")),
            ]),
            ..Side::default()
        },
    })]);
    let roots = roots_in(&work, Some(&config), Some(&config));
    let all = discover(&grants, &work, |boot| discover_all(&roots, boot));
    let names: Vec<_> = all.iter().map(|found| found.name.as_str()).collect();
    let expected: Vec<_> = ["alpha", "shared"]
        .into_iter()
        .chain(builtin_names())
        .collect();
    assert_eq!(names, expected);
}

/// Every built-in parses as the skill it is listed as, with a body to load.
#[test]
fn builtins_parse_under_their_names() {
    for (name, text) in BUILTIN {
        let skill = skill_from_frontmatter(text, name, &SkillPlace::Builtin).unwrap();
        assert_ne!(skill.description, "");
        let found = builtin(name).unwrap();
        assert_ne!(read_skill_body(&found).unwrap().trim(), "");
    }
}

/// Built-ins come after a project's skills, and a project's of that name
/// shadows one.
#[test]
fn a_project_skill_shadows_a_builtin() {
    let cwd = tempfile::tempdir().unwrap();
    assert!(listed(cwd.path()).iter().eq(builtin_names()));
    let (name, _) = BUILTIN[0];
    let root = cwd.path().join(".exarch/skills");
    write_skill(&root, name, skill_md(name, "local body"));
    let all = found(cwd.path());
    assert_eq!(all.len(), BUILTIN.len());
    assert_eq!(dir_of(&all[0]), Some(root.join(name).as_path()));
    assert_eq!(read_skill_body(&all[0]).unwrap(), "local body");
}

/// A skill whose frontmatter fails is found but not listed.
#[test]
fn only_a_visible_directory_holding_a_skill_md_is_a_skill() {
    let cwd = tempfile::tempdir().unwrap();
    let root = cwd.path().join(".exarch/skills");
    for name in ["fine", ".hidden"] {
        write_skill(&root, name, skill_md(name, ""));
    }
    write_skill(&root, "broken", "no frontmatter\n");
    write_skill(&root, "renamed", skill_md("other", ""));
    std::fs::create_dir_all(root.join("empty")).unwrap();
    std::fs::write(root.join("loose.md"), skill_md("loose", "")).unwrap();
    let mut names: Vec<_> = found(cwd.path())
        .into_iter()
        .map(|found| found.name)
        .collect();
    names.retain(|name| !builtin_names().any(|builtin| builtin == name));
    names.sort();
    assert_eq!(names, ["broken", "fine", "renamed"]);
    let expected = std::iter::once("fine").chain(builtin_names());
    assert!(listed(cwd.path()).iter().eq(expected));
}

#[cfg(unix)]
#[test]
fn a_linked_skill_directory_is_a_skill() {
    let [cwd, elsewhere] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    write_skill(elsewhere.path(), "linked", skill_md("linked", ""));
    let root = cwd.path().join(".exarch/skills");
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("linked"), root.join("linked")).unwrap();
    assert_eq!(listed(cwd.path())[0], "linked");
}

#[test]
fn yaml_parser_detail_is_foreign_and_body_loading_still_needs_no_metadata() {
    let broken = SkillLocation {
        name: "broken".into(),
        source: SkillSource::Builtin("---\nname: [unclosed\n---\nbody"),
    };
    let error = read_skill_body(&broken).unwrap_err();
    let Reason::Host(host) = error.reason else {
        panic!("host failure")
    };
    assert_eq!(host.host(), "exarch");
    let prefix =
        "skill: could not load skill 'broken' from built into exarch: invalid YAML frontmatter: ";
    let detail = host.message().strip_prefix(prefix);
    assert!(
        detail.is_some_and(|detail| !detail.is_empty()),
        "{}",
        host.message()
    );
    for body in ["plain body", "---\nanything: 1\n---\nplain body"] {
        let found = SkillLocation {
            name: "body-only".into(),
            source: SkillSource::Builtin(body),
        };
        assert_eq!(read_skill_body(&found).unwrap(), "plain body");
        assert!(parse_skill(&found).is_err());
    }
}

#[test]
fn non_utf8_skill_file_carries_the_utf8_hint() {
    let cwd = tempfile::tempdir().unwrap();
    write_skill(&cwd.path().join(".exarch/skills"), "binary", [0xff, 0xfe]);
    let binary = &found(cwd.path())[0];
    for error in [
        read_skill_body(binary).unwrap_err(),
        parse_skill(binary).unwrap_err(),
    ] {
        let Reason::Invalid(failure) = &error.reason else {
            panic!("{error:?}")
        };
        assert!(matches!(
            &failure.detail.cause,
            InvalidCause::Codec(CodecFailure::Utf8 {
                subject: Utf8Subject::Path(_),
                ..
            })
        ));
        assert_eq!(
            error.hints(),
            ["skills are loaded as UTF-8 text only".into()]
        );
    }
}
