//! Assemble the system prompt as `(heading, body)` sections; the shape of the
//! prompt is the shape of the Vec built in `assemble`.

pub mod host;
mod place;

pub(crate) use place::furnish;

use crate::skill::{self, Boot};
use ral_core::authority::policy::{Baseline, GrantStack, LocateError};
use ral_core::environ::EnvVars;
use ral_core::path::{CwdPath, RealPath, Trace};
use ral_core::protocol::probe::Grants;
use std::fmt::Write;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub const RAL_REFERENCE: &str = include_str!("../data/ral.md");
pub const EDIT_REPLACE: &str = include_str!("../data/edit-replace.md");
const EDIT_HASH: &str = include_str!("../data/edit-hash.md");
const GRANT_LEGEND: &str = include_str!("../data/grant-legend.md");

/// The stand-in system prompt for `--chat`, which assembles none.
///
/// A bare period: the Responses adapter rejects an empty system prompt
/// and Anthropic a whitespace-only one, and chat does not branch on the
/// adapter.
pub const CHAT_SYSTEM: &str = ".";

/// The editing scheme `--edit` selects: one system-prompt section, since both
/// editing builtins are registered regardless.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum EditScheme {
    /// Teach the agent to inspect text and replace an exact string.
    Replace,
    /// Teach the agent to inspect line hashes and make changes tied to the
    /// lines it inspected.
    Hash,
}

/// Build the ordered `(heading, body)` sections [`render`] walks.
///
/// Every section but Builtins and the Host grant is agent-invariant and
/// stands as baked here; those hold [`BUILTIN_INDEX_PLACEHOLDER`] and
/// [`GRANT_PLACEHOLDER`], the prompt being assembled once at boot. Each is
/// resolved as an agent is constructed, once its own bits and grants exist.
///
/// # Errors
/// If reading a `--system` file fails.
pub fn assemble(
    files: &[PathBuf],
    stack: &GrantStack,
    baseline: &Baseline,
    cwd: &CwdPath,
    interactive: bool,
    edit: EditScheme,
) -> Result<String, String> {
    assemble_workspace(files, stack, baseline, cwd, &[], interactive, edit)
}

/// [`assemble`] over shared host `folders`, each with whether it is
/// read-only; a section lists them.
///
/// `AGENTS.md` is read from every folder (from `cwd` when there are none);
/// skills are listed from `cwd` alone, the one place the `skill` builtins
/// look.  `Host` is probed at `cwd`.
///
/// # Errors
/// As [`assemble`].
pub fn assemble_workspace(
    files: &[PathBuf],
    stack: &GrantStack,
    baseline: &Baseline,
    cwd: &CwdPath,
    folders: &[(PathBuf, bool)],
    interactive: bool,
    edit: EditScheme,
) -> Result<String, String> {
    let env = EnvVars::new();
    let mut reader = Boot::new(stack, baseline, &env, cwd);
    let persona = persona_section(files, &reader)?;
    let roots: Vec<&Path> = if folders.is_empty() {
        vec![cwd.as_path()]
    } else {
        folders.iter().map(|(path, _)| path.as_path()).collect()
    };
    let workspace = read_agents(&roots, &reader, &|_| true);
    let skills = skill::discover_metadata(&skill::roots(cwd.as_path()), &mut reader);
    let mut middle = vec![(Some("Host"), host_section(cwd.as_path()))];
    if !folders.is_empty() {
        let mut body = String::from("Shared host folders:\n");
        for (path, read_only) in folders {
            let mode = if *read_only { "read-only" } else { "writable" };
            let _ = writeln!(body, "- {} ({mode})", ral_core::path::shown(path));
        }
        middle.push((Some("The folders"), body));
    }
    Ok(assemble_spine(
        persona,
        edit,
        middle,
        workspace,
        &skills,
        interactive,
    ))
}

/// Assemble the guest system prompt for `exarch --vm` and `exarch-gui` in VM mode.
///
/// `--system` files and each host folder's `AGENTS.md` are read on the host,
/// relative paths against its working directory; a link is followed to a file
/// inside a folder of `host_folders` alone.  Skills are the built-in
/// ones alone: no host skill folder is in the guest, where `skill` looks.
/// The Network section is `profile`'s.
///
/// # Errors
/// The working directory is unavailable; else as [`assemble`].
pub fn assemble_guest(
    files: &[PathBuf],
    host_folders: &[&RealPath],
    interactive: bool,
    edit: EditScheme,
    profile: crate::policy::Profile,
) -> Result<String, String> {
    let env = EnvVars::new();
    let cwd = ral_core::host::cwd()
        .ok_or("the guest prompt cannot be assembled: the working directory is unavailable")?;
    let ambient = GrantStack::default();
    let baseline = Baseline::default();
    let reader = Boot::new(&ambient, &baseline, &env, &cwd);
    let persona = persona_section(files, &reader)?;

    let folders_body = "Shared host folders are mounted under `/work/<name>` (writable or read-only as configured). `/work` itself is read-only; scratch files belong under the scratch directory named under Host.\n".to_string();
    let net_body = if profile.offline() {
        "Networking is offline (`` deny: [net: [`any]] ``): no network call is permitted.\n"
            .to_string()
    } else {
        let install = if profile.installs() {
            " A missing program is an `apt install NAME…` away (`apt search WORD` finds the name; raise `timeout_secs` for a big one) if your grant runs `apt-get`, by ral's own `apt`, not one started from Python or `sh`."
        } else {
            ""
        };
        format!(
            "Outbound HTTPS passes through the host `netgate` allowlist on port 443; nothing installed inside the guest survives session end.{install}\n"
        )
    };

    let roots: Vec<&Path> = host_folders.iter().map(|root| root.as_path()).collect();
    let shared = |at: &RealPath| host_folders.iter().any(|root| root.contains(at));
    let workspace = read_agents(&roots, &reader, &shared);
    let skills = skill::builtin_metadata();

    Ok(assemble_spine(
        persona,
        edit,
        vec![
            (Some("Host"), guest_host_section()),
            (Some("The folders"), folders_body),
            (Some("Network"), net_body),
        ],
        workspace,
        &skills,
        interactive,
    ))
}

/// The template for engines at a place: `--system` files are read here, and the Host, Workspace
/// and Skills sections are left for [`furnish`].
///
/// # Errors
/// The working directory is unavailable, or a `--system` file cannot be read.
#[cfg(unix)]
pub(crate) fn assemble_remote(
    files: &[PathBuf],
    interactive: bool,
    edit: EditScheme,
) -> Result<String, String> {
    let env = EnvVars::new();
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let (ambient, baseline) = (GrantStack::default(), Baseline::default());
    let persona = persona_section(files, &Boot::new(&ambient, &baseline, &env, &cwd))?;
    let place = vec![(None, place::PLACEHOLDER.to_owned())];
    Ok(assemble_spine(
        persona,
        edit,
        place,
        String::new(),
        &[],
        interactive,
    ))
}

fn persona_section(files: &[PathBuf], reader: &Boot<'_>) -> Result<String, String> {
    // Persona is the only section `--system` replaces; the rest stand.
    if files.is_empty() {
        Ok(include_str!("../data/system.md").into())
    } else {
        read_files(files, reader)
    }
}

fn assemble_spine(
    persona: String,
    edit: EditScheme,
    middle: Vec<(Option<&str>, String)>,
    workspace: String,
    skills: &[skill::Skill],
    interactive: bool,
) -> String {
    let mut sections: Vec<(Option<&str>, String)> = vec![
        (None, persona),
        (Some("Ral"), RAL_REFERENCE.into()),
        (
            Some("Editing"),
            match edit {
                EditScheme::Hash => EDIT_HASH.into(),
                EditScheme::Replace => EDIT_REPLACE.into(),
            },
        ),
        (Some("Builtins"), BUILTIN_INDEX_PLACEHOLDER.to_string()),
        (Some("Tasks"), include_str!("../data/tasks.md").into()),
        (
            Some("Context management"),
            include_str!("../data/context.md").into(),
        ),
    ];
    sections.extend(middle);
    if !workspace.is_empty() {
        sections.push((Some("Workspace"), workspace));
    }
    if !skills.is_empty() {
        let listed: Vec<String> = (skills.iter())
            .map(|skill| format!("{}: {}", skill.name, skill.description))
            .collect();
        sections.push((Some("Skills"), skills_section(&listed)));
    }
    if interactive {
        sections.push((Some("Surfacing"), include_str!("../data/surface.md").into()));
    }
    render(&sections)
}

fn guest_host_section() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "You are an agent named '{NAME_PLACEHOLDER}'.\n");
    let _ = writeln!(out, "- os: Linux (Ubuntu dev userland)");
    let _ = writeln!(out, "- cwd: /work");
    let _ = write!(
        out,
        "\n{GRANT_PLACEHOLDER}- scratch: `${}` = {SCRATCH_PLACEHOLDER}; guest temporary space, discarded when the session ends.\n",
        crate::app::SCRATCH_VAR
    );
    out
}

/// [`assemble`]'s stand-in for the per-agent builtin index, never sent to a
/// model: the prompt is baked once at boot, before any agent's own grants
/// exist to filter by, so the agent's [`BuiltinIndex::apply`] fills the slot
/// and appends each granted family's section as the agent is constructed.
///
/// [`BuiltinIndex::apply`]: crate::agent::index::BuiltinIndex::apply
pub(crate) const BUILTIN_INDEX_PLACEHOLDER: &str = "@@EXARCH_BUILTIN_INDEX@@";

/// The same stand-in for the one host fact that is not the host's: which agent
/// is reading.  A name is the handle every other agent addresses it by and the
/// only way it picks its own row out of a roster, so it cannot be baked with
/// the rest of [`host_section`] — the agent's
/// [`BuiltinIndex::apply`](crate::agent::index::BuiltinIndex::apply) fills it.
pub(crate) const NAME_PLACEHOLDER: &str = "@@EXARCH_AGENT_NAME@@";

/// The same stand-in for the scratch path, which is the engine's to name: the
/// trunk fills it from the booted engine's own environment.
pub const SCRATCH_PLACEHOLDER: &str = "@@EXARCH_SCRATCH_PATH@@";

/// The same stand-in for the grant, which is each agent's own: a child's
/// engine holds a layer no other agent's does, so [`with_grant`] fills it from
/// the agent's own engine as the agent is constructed.
pub const GRANT_PLACEHOLDER: &str = "@@EXARCH_GRANT@@";

/// Fill [`GRANT_PLACEHOLDER`] with the grant an agent's every eval runs
/// under: its engine session's layers.
pub(crate) fn with_grant(template: &str, grants: &Grants) -> String {
    template.replace(GRANT_PLACEHOLDER, &grant_section(grants))
}

/// The `AGENTS.md` chain's text, outermost first so the most specific file's
/// recency dominates: the operator's `<config>/AGENTS.md` — the trusted XDG
/// root [`crate::config`] loads `config.ral` from — then every `AGENTS.md`
/// along [`work_tree_chain`](ral_core::path::git::work_tree_chain), the repo root
/// down to `cwd`.  Outside a repo, only `cwd/AGENTS.md`.
///
/// The repo files sit in the agent's own writable tree, so unlike `config.ral`
/// they are untrusted: each is a read the reader's stack judges, and where a
/// link leads, `links` as well.  One that cannot be read is skipped and said
/// so — prompt text is a convenience, as an ignore file is.  They add prompt
/// text, never capabilities, and cannot widen the grant.
fn read_agents(roots: &[&Path], reader: &Boot<'_>, links: &dyn Fn(&RealPath) -> bool) -> String {
    read_agents_in(
        roots,
        crate::app::EXARCH
            .xdg_dir(ral_core::path::XdgKind::Config)
            .as_deref(),
        reader,
        links,
    )
}

/// [`read_agents`] with the operator's file in `config_dir`.  A link of his own may lead anywhere,
/// but one that lies where `links` admits may be an agent's, and is held to it.
fn read_agents_in(
    roots: &[&Path],
    config_dir: Option<&Path>,
    reader: &Boot<'_>,
    links: &dyn Fn(&RealPath) -> bool,
) -> String {
    let mut dirs = Vec::new();
    for dir in config_dir.into_iter().chain(
        roots
            .iter()
            .flat_map(|r| ral_core::path::git::work_tree_chain(r)),
    ) {
        if !dirs.iter().any(|seen: &PathBuf| seen.as_path() == dir) {
            dirs.push(dir.to_path_buf());
        }
    }
    let mut texts = Vec::new();
    for dir in dirs {
        let file = dir.join("AGENTS.md");
        let shown = ral_core::path::shown(&file);
        let own = config_dir == Some(&*dir);
        let led = |at: &Trace| links(at.real()) || own && !at.passed().iter().any(links);
        match reader.read_guidance(&file, led) {
            Ok(text) => texts.push(text),
            Err(LocateError::Io(e)) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => ral_core::errln!("exarch: skipped {shown}: {e}"),
        }
    }
    texts.join("\n\n")
}

/// Concatenate the `--system` files into one section body, blank-line
/// separated in the order given.
fn read_files(files: &[PathBuf], reader: &Boot<'_>) -> Result<String, String> {
    let texts: Result<Vec<_>, _> = files
        .iter()
        .map(|path| {
            let refused = |why: String| format!("{}: {why}", ral_core::path::shown(path));
            let text = reader.read(path).map_err(|e| refused(e.to_string()))?;
            if text.trim().is_empty() {
                return Err(refused(
                    "this --system file holds no text: name one that does. An exarchate in a \
                     process of its own has no stdin to read it from"
                        .into(),
                ));
            }
            Ok(text)
        })
        .collect();
    Ok(texts?.join("\n\n"))
}

/// Join the sections one blank line apart, headed ones under a `# heading`.
///
/// Bodies are `trim_end`ed first so that gap stays exactly one line however
/// many blank lines a section's own source happened to end with.
pub fn render(sections: &[(Option<&str>, String)]) -> String {
    sections
        .iter()
        .map(|(h, body)| match h {
            None => body.trim_end().to_string(),
            Some(h) => format!("# {h}\n\n{}", body.trim_end()),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
        + "\n"
}

/// The `Host` section: where the agent stands, at `cwd`, then the authority it
/// holds.
///
/// Every line is a *host* truth, which is why the composition is exarch's
/// alone — synod's engine lives in a guest VM where none of them hold, so it
/// builds its own around the shared [`GRANT_PLACEHOLDER`].
pub fn host_section(cwd: &Path) -> String {
    let state = crate::app::EXARCH.xdg_dir(ral_core::path::XdgKind::State);
    host_body(&host::snapshot(cwd, state.as_deref()))
}

/// The `Host` section around what is `known` of the machine, a Markdown list.
fn host_body(known: &str) -> String {
    format!(
        "You are an agent named '{NAME_PLACEHOLDER}'.\n\n{known}\n{GRANT_PLACEHOLDER}- scratch: `${}` = {SCRATCH_PLACEHOLDER}; temporary files go in `!{{env}}[TMPDIR]` under this session scratch. Hardcoded `/tmp` is discarded after each command on Linux and refused on macOS.\n",
        crate::app::SCRATCH_VAR
    )
}

/// The grant a stack denotes, as the model reads it.
///
/// The legend of what grants mean, then each layer in ral's own `grant`
/// syntax, oldest first, and any limits the engine host reports on enforcement.
/// The caller appends the `- scratch:` bullet, since exarch names a seeded env
/// var and host path where synod names the guest's tmpfs.
pub(crate) fn grant_section(grants: &Grants) -> String {
    // The denial legend would describe a runtime event that cannot occur.
    if grants.layers.is_empty() {
        return "Ambient authority: every command, path, network call and GPU access is permitted; \
the sandbox is the trust boundary.\n\n"
            .into();
    }
    let layers: Vec<String> = grants.layers.iter().map(ToString::to_string).collect();
    let mut s = format!(
        "{}\n\n```ral\n{}\n```\n",
        GRANT_LEGEND.trim_end(),
        layers.join("\n")
    );
    if !grants.not_given.is_empty() {
        let names = grants.not_given.join("`, `");
        let _ = writeln!(s, "Set outside, but not given: `{names}`");
    }
    if grants.gpu_unheld {
        s.push_str(
            "This platform cannot withhold the GPU: `` deny: [gpu: [`any]] `` leaves it in reach.\n",
        );
    }
    if grants.exec_spawn_only {
        s.push_str(
            "This platform holds `run` only where ral itself starts a program: \
             a program ral started may start any other program it can reach.\n",
        );
    }
    s.push('\n');
    s
}

#[cfg(any(test, feature = "test-util"))]
pub use golden::pin_grant_section;

#[cfg(any(test, feature = "test-util"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod golden {
    use super::{Grants, Path, grant_section};

    /// Pin the grant section `grants` renders to the file `golden`; with
    /// `RAL_BLESS` set, write it there instead.
    ///
    /// # Panics
    /// If the section differs from the file, or the file cannot be read or
    /// written.
    pub fn pin_grant_section(golden: &Path, grants: &Grants) {
        let shown = grant_section(grants);
        if std::env::var_os("RAL_BLESS").is_some() {
            std::fs::write(golden, &shown)
                .unwrap_or_else(|e| panic!("bless {}: {e}", golden.display()));
            return;
        }
        let pinned = std::fs::read_to_string(golden)
            .unwrap_or_else(|e| panic!("{}: {e}; `RAL_BLESS=1` writes it", golden.display()));
        assert_eq!(
            shown,
            pinned,
            "the grant section differs from {}",
            golden.display()
        );
    }
}

/// The Skills section: `name: description` per skill, the same
/// progressive-disclosure shape as
/// [`BuiltinIndex`](crate::agent::index::BuiltinIndex).
fn skills_section(skills: &[String]) -> String {
    let mut body =
        String::from("Available skills (call `skill <name>` to load, `skill-list` to refresh):\n");
    for s in skills {
        let _ = writeln!(body, "- {s}");
    }
    body
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::authority::grant::freeze::PathBase;
    use ral_core::authority::grant::value::{AnyWord, Grant, Item, Side, Target, listed};
    use ral_core::authority::policy::EditorVerb;
    use ral_core::data::datum::Datum as _;

    /// A grant as it crosses to another host, with the answering host's limits.
    fn crossed(gpu_unheld: bool, exec_spawn_only: bool) -> Grants {
        let work = |sub: &str| PathBase::Absolute.path(format!("/work{sub}"));
        let guest = Grant {
            allow: Side {
                read: listed([work("")]),
                write: listed([work("")]),
                run: listed([
                    Target::Name("git".into()),
                    Target::Dir(PathBase::Absolute.path("/usr/bin")),
                ]),
                editor: listed([EditorVerb::Read]),
                ..Side::default()
            },
            deny: Side {
                read: listed([work("/.env")]),
                run: listed([Target::Name("bash".into())]),
                net: Some(vec![Item::Any]),
                gpu: Some(vec![AnyWord::Any]),
                ..Side::default()
            },
        };
        let layer = guest;
        let grants = Grants {
            layers: vec![layer],
            gpu_unheld,
            exec_spawn_only,
            not_given: Vec::new(),
        };
        Grants::decode(&grants.encode()).expect("the answer decodes where it crossed to")
    }

    /// The guest's spellings, whatever the host's own paths look like.
    #[test]
    fn a_crossed_grant_shows_the_guests_spellings_on_every_host() {
        let shown = with_grant(GRANT_PLACEHOLDER, &crossed(false, false));
        for spelled in [
            "`absolute '/work/.env'",
            "`dir `absolute '/usr/bin'",
            "`name 'git'",
            "`name 'bash'",
            "net: [`any]",
            "gpu: [`any]",
        ] {
            assert!(shown.contains(spelled), "{spelled}:\n{shown}");
        }
    }

    /// A host that cannot hold a restriction says so rather than claim it.
    #[test]
    fn a_restriction_this_platform_cannot_hold_is_admitted_last() {
        let gpu = "This platform cannot withhold the GPU: `` deny: [gpu: [`any]] `` leaves it in reach.\n\n";
        let exec = "This platform holds `run` only where ral itself starts a program: \
                    a program ral started may start any other program it can reach.\n\n";
        for (gpu_unheld, exec_spawn_only) in [(false, false), (true, false), (false, true)] {
            let shown = with_grant(GRANT_PLACEHOLDER, &crossed(gpu_unheld, exec_spawn_only));
            assert_eq!(shown.ends_with(gpu), gpu_unheld, "{shown}");
            assert_eq!(shown.ends_with(exec), exec_spawn_only, "{shown}");
        }
    }

    #[test]
    fn a_repeated_layer_is_shown() {
        let mut grants = crossed(false, false);
        grants.layers.push(grants.layers[0].clone());
        let shown = with_grant(GRANT_PLACEHOLDER, &grants);
        let layers = shown.lines().filter(|line| line.starts_with("grant "));
        assert_eq!(layers.count(), 2, "{shown}");
        assert_eq!(
            shown.matches("`absolute '/work/.env'").count(),
            2,
            "{shown}"
        );
    }

    /// The `AGENTS.md` chain is read through the stack: a link to a file the
    /// stack refuses is skipped, the same link under an allowance is read.
    #[cfg(unix)]
    #[test]
    fn an_agents_link_to_a_denied_file_is_skipped_and_one_under_an_allowance_is_read() {
        use ral_core::authority::grant::freeze::WrittenPath;
        use ral_core::authority::grant::value::{Grant, Side, listed};
        use ral_core::authority::policy::GrantStack;
        use ral_core::test_helper::absolute;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(root.join("notes.md"), "linked text").unwrap();
        std::os::unix::fs::symlink(root.join("notes.md"), work.join("AGENTS.md")).unwrap();
        let (baseline, env) = (Baseline::default(), EnvVars::new());
        let cwd = CwdPath::new(work.clone()).unwrap();
        let reading = |deny: Vec<WrittenPath>| {
            ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
                allow: Side {
                    read: listed([absolute(&root)]),
                    ..Side::default()
                },
                deny: Side {
                    read: listed(deny),
                    ..Side::default()
                },
            })])
        };
        let agents = |stack: &GrantStack| {
            let reader = Boot::new(stack, &baseline, &env, &cwd);
            read_agents_in(&[&work], None, &reader, &|_| true)
        };
        assert_eq!(agents(&reading(Vec::new())), "linked text");
        assert_eq!(
            agents(&reading(vec![absolute(root.join("notes.md"))])),
            "",
            "a refused file is skipped, not an error"
        );
    }

    #[test]
    fn assemble_guest_includes_guest_sections_and_gates_surfacing() {
        let prompt_offline = assemble_guest(
            &[],
            &[&ral_core::test_helper::real(std::env::temp_dir())],
            true,
            EditScheme::Replace,
            crate::policy::Profile::Confined,
        )
        .unwrap();
        assert!(prompt_offline.contains("Linux (Ubuntu dev userland)"));
        assert!(prompt_offline.contains("- cwd: /work"));
        assert!(prompt_offline.contains(NAME_PLACEHOLDER));
        assert!(prompt_offline.contains(GRANT_PLACEHOLDER));
        assert!(prompt_offline.contains(SCRATCH_PLACEHOLDER));
        assert!(prompt_offline.contains(crate::app::SCRATCH_VAR));
        assert!(prompt_offline.contains("# The folders"));
        assert!(prompt_offline.contains("net: [`any]"));
        assert!(prompt_offline.contains("# Surfacing"));

        let prompt_online = assemble_guest(
            &[],
            &[&ral_core::test_helper::real(std::env::temp_dir())],
            false,
            EditScheme::Replace,
            crate::policy::Profile::Reasonable,
        )
        .unwrap();
        assert!(prompt_online.contains("netgate"));
        assert!(!prompt_online.contains("# Surfacing"));
    }

    #[test]
    fn a_guest_is_told_it_can_install_only_where_its_profile_can() {
        use strum::VariantArray as _;
        for &profile in crate::policy::Profile::VARIANTS {
            let prompt = assemble_guest(&[], &[], false, EditScheme::Replace, profile).unwrap();
            assert_eq!(
                prompt.contains("apt install"),
                profile.installs(),
                "{profile}"
            );
        }
    }

    /// A skill `name` under `root`, as `skill` finds one.
    pub(super) fn lay_skill(root: &Path, name: &str) {
        let dir = root.join(".agents/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: the {name} skill\n---\nbody\n"),
        )
        .unwrap();
    }

    /// The guest lists only what `skill` finds in the guest: no host folder.
    #[test]
    fn assemble_guest_lists_the_built_in_skills_alone() {
        let tmp = tempfile::tempdir().unwrap();
        lay_skill(tmp.path(), "host-only");
        let prompt = assemble_guest(
            &[],
            &[&ral_core::test_helper::real(tmp.path())],
            false,
            EditScheme::Replace,
            crate::policy::Profile::Reasonable,
        )
        .unwrap();
        assert!(prompt.contains(skill::BUILTIN[0].0), "{prompt}");
        assert!(!prompt.contains("host-only"), "{prompt}");
    }

    /// `AGENTS.md` comes from every shared folder; skills only from `cwd`,
    /// where `skill` looks.
    #[test]
    fn assemble_workspace_probes_supplied_cwd_and_reads_every_shared_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_cwd = tmp.path().join("scratch-cwd");
        let dir_ro = tmp.path().join("ro-repo");
        std::fs::create_dir_all(&dir_cwd).unwrap();
        std::fs::create_dir_all(&dir_ro).unwrap();
        std::fs::write(dir_ro.join("AGENTS.md"), "repo instructions here").unwrap();
        lay_skill(&dir_cwd, "at-cwd");
        lay_skill(&dir_ro, "in-folder");
        let cwd = CwdPath::new(dir_cwd.clone()).unwrap();
        let prompt = assemble_workspace(
            &[],
            &GrantStack::default(),
            &Baseline::default(),
            &cwd,
            &[(dir_ro.clone(), true)],
            true,
            EditScheme::Hash,
        )
        .unwrap();
        assert!(prompt.contains(&format!("- cwd: {}", ral_core::path::shown(&dir_cwd))));
        assert!(prompt.contains("# The folders"));
        assert!(prompt.contains(&format!("{} (read-only)", ral_core::path::shown(&dir_ro))));
        assert!(prompt.contains("repo instructions here"));
        assert!(prompt.contains("- at-cwd: the at-cwd skill"), "{prompt}");
        assert!(!prompt.contains("in-folder"), "{prompt}");
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod assembly;
