//! One engine held across `run_shell` calls, as exarch holds it between tool calls.

use super::surface::SurfaceApplier;
use super::*;
use crate::agent::testkit::{here, records_after};
use crate::card::{Change, Row, Tag};
use crate::exarchate::{Emitter, Exarchate};
use crate::record::{AgentId, Decision, Record, Started, ViewEvent};
use ral_core::authority::grant::value::{Grant, Side, listed};
use ral_core::carrier::{Host as _, IdentityTransport, Transport as _};
use ral_core::data::datum::Datum as _;
use ral_core::fact::Read;
use ral_core::own::{OwnDir, TestDir};
use ral_core::path::shown;
use ral_core::process::SessionScope;
use ral_core::protocol::{Attach, EngineSpec, FreshSession, RecordedGrants, Report};
use ral_core::shell::runtime::{Observation, Observed, Surfaced, WriteOutcome};
use ral_core::test_helper::absolute;
#[cfg(target_os = "linux")]
use ral_core::test_helper::confinement::{Confining, denied};
#[cfg(unix)]
use ral_core::test_helper::confinement::{Output, admitted};
#[cfg(unix)]
use ral_core::test_helper::eventually;
use std::path::{Path, PathBuf};

#[cfg(unix)]
fn enforcement_output(result: &ToolResult) -> Output {
    Output {
        stdout: String::from_utf8_lossy(&result.printed.stdout.bytes).into_owned(),
        stderr: stderr(result),
        status: i32::from(result.exit),
    }
}

fn stderr(result: &ToolResult) -> String {
    String::from_utf8_lossy(&result.printed.stderr.bytes).into_owned() + &result.said
}

fn fresh() -> IdentityTransport {
    crate::boot::test_transport()
}

fn under(grant: Grant) -> IdentityTransport {
    let layer = ral_core::test_helper::layer(grant);
    crate::boot::test_transport_under(ral_core::test_helper::stack([layer]))
}

/// Everything readable but `denied`.
fn reading_all_but(denied: impl AsRef<Path>) -> Grant {
    Grant {
        allow: Side {
            read: listed([absolute("/")]),
            ..Side::default()
        },
        deny: Side {
            read: listed([absolute(denied)]),
            ..Side::default()
        },
    }
}

/// One tool run through the production `run_shell` and `tool_result`; it must
/// reach an ending.
fn run_shell_direct(
    transport: &IdentityTransport,
    cmd: &str,
    timeout_secs: u64,
    recorder: &Emitter,
) -> ToolResult {
    let mut applier = SurfaceApplier::new(recorder.clone());
    let within = SessionScope::default().child();
    match run_shell(
        transport,
        "turn 1",
        cmd,
        timeout_secs,
        &mut applier,
        &within,
        false,
    ) {
        Ok(Report::Ran(ran)) => {
            report::tool_result(ran, &applier.births(), None, &[], timeout_secs)
        }
        Ok(other) => panic!("{cmd}: {other:?}"),
        Err(loss) => panic!("{cmd}: {}", loss.into_disconnect()),
    }
}

fn run_once(engine: &IdentityTransport, cmd: &str) -> ToolResult {
    let (_dir, emit) = Emitter::for_test();
    run_shell_direct(engine, cmd, 30, &emit)
}

/// The value of a run that must succeed.
fn ok(engine: &IdentityTransport, cmd: &str) -> String {
    let result = run_once(engine, cmd);
    assert_eq!(result.exit, 0, "{cmd}: {}", stderr(&result));
    result.value.unwrap_or_default()
}

/// The stderr of a run that must fail.
fn refused(engine: &IdentityTransport, cmd: &str) -> String {
    let result = run_once(engine, cmd);
    assert_ne!(result.exit, 0, "{cmd} must fail");
    stderr(&result)
}

fn bound(engine: &IdentityTransport, name: &str) -> bool {
    let names = engine
        .completion_names()
        .expect("an identity engine answers");
    names.bindings.iter().any(|bound| bound == name)
}

/// `files` in a directory of this test's own, deleted when the guard falls.
fn tree(files: &[(&str, &str)]) -> (TestDir, PathBuf) {
    let dir = OwnDir::for_test("shell-tree").expect("scratch dir");
    let root = dir.path().canonicalize().expect("canonical scratch dir");
    for (file, body) in files {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().expect("a file has a parent")).expect("fixture dir");
        std::fs::write(path, body).expect("fixture file");
    }
    (dir, root)
}

fn file(body: &str) -> (TestDir, PathBuf, String) {
    let (dir, root) = tree(&[("file.txt", body)]);
    let path = root.join("file.txt");
    let spelt = shown(&path);
    (dir, path, spelt)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read back the fixture")
}

/// A type left open by the unit that binds a name fails every later unit that uses it.
#[test]
fn a_later_unit_can_use_every_session_binding() {
    let engine = fresh();
    let names = engine
        .completion_names()
        .expect("an identity engine answers");
    let uses = names
        .bindings
        .iter()
        .map(|name| format!("let f = ${name}\n"));
    ok(&engine, &uses.collect::<String>());
}

/// The helpers are plain locals, which could shadow the table their docs live in.
#[test]
fn explain_answers_every_agent_helper_with_its_doc() {
    let engine = fresh();
    for (name, doc) in crate::library::agent_library_docs() {
        let run = run_once(&engine, &format!("explain {name}"));
        // `explain` indents every line it prints; a family's doc spans lines.
        let out = String::from_utf8_lossy(&run.printed.stdout.bytes).replace("\n  ", "\n");
        let (usage, prose) = doc
            .split_once("  — ")
            .map_or((None, doc.as_str()), |(usage, prose)| (Some(usage), prose));
        let usage_shown = |usage: &str| {
            out.lines()
                .filter_map(|line| line.strip_prefix("usage"))
                .any(|rest| rest.trim_start() == usage)
        };
        assert!(
            out.contains(prose) && usage.is_none_or(usage_shown),
            "`explain {name}`:\n{out}"
        );
    }
}

/// Bindings and directory changes made before failure persist to the next call.
#[test]
fn tool_call_partial_effects_persist_on_error() {
    let engine = fresh();
    let (_dir, root) = tree(&[]);
    let root = shown(&root);
    refused(
        &engine,
        &format!("let pre = $[41]\ncd '{root}'\ncat /nonexistent\nlet post = 2"),
    );
    assert!(bound(&engine, "pre") && !bound(&engine, "post"));
    assert_eq!(ok(&engine, "return $[$pre + 1]"), "42");
    assert_eq!(ok(&engine, "cwd"), root);
}

/// Every hash resolves against one read before anything is written: a stale
/// one writes nothing, and adjacent edits do not disturb each other.
#[test]
fn edit_batch_is_atomic_and_non_interfering() {
    const BODY: &str = "dup\ndup\ndelete-me\nexpand-me\ndup\n";
    let engine = fresh();
    let (_dir, path, spelt) = file(BODY);
    let edit = |edits: &str| {
        let source =
            format!("let rows = view-hash '{spelt}' $[1] $[6]\nedit-hash '{spelt}' [{edits}]");
        run_once(&engine, &source)
    };

    // `zzzzzz` is not hex, so it matches no witness.
    let stale = edit("[hash: $rows[1][hash], line: 'X'], [hash: 'zzzzzz', line: 'Y']");
    assert_ne!(stale.exit, 0);
    assert_eq!(read(&path), BODY);

    let clean = edit(
        "[hash: $rows[1][hash], line: 'ONE'], [hash: $rows[2][hash], line: ''], \
         [hash: $rows[3][hash], line: 'X\nY']",
    );
    assert_eq!(
        (clean.exit, stderr(&clean)),
        (0, format!("[EXARCH] Replaced lines 2, 3, 4 of {spelt}.\n"))
    );
    assert_eq!(read(&path), "dup\nONE\nX\nY\ndup\n");
}

/// The model copies a witness bare, and a backslash in the replacement is
/// meant.
#[test]
fn a_bare_witness_edits_one_line_verbatim() {
    let engine = fresh();
    let (_dir, path, spelt) = file("body\n");
    let witness = ok(
        &engine,
        &format!("let rows = view-hash '{spelt}' $[1] $[2]; $rows[0][hash]"),
    );
    let source = format!(r"edit-hash '{spelt}' [[hash: {witness}, line: 'A\n']]");
    let edited = run_once(&engine, &source);
    assert_eq!(
        (edited.exit, stderr(&edited)),
        (0, format!("[EXARCH] Replaced line 1 of {spelt}.\n"))
    );
    assert_eq!(read(&path), "A\\n\n");
}

#[test]
fn edit_replace_rewrites_a_unique_match_and_nothing_else() {
    const BODY: &str = "fn main() {\n\tlet x = 1;\n\tlet y = 1;\n}\n";
    let engine = fresh();
    let (_dir, path, spelt) = file(BODY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    for (from, says) in [
        ("let z = 2;", "not found"),
        ("fn main() {\\n\\tlet x = 1;", "not found"),
        ("    let x = 1;", "not found"),
        (" = 1", "2"),
    ] {
        let why = refused(&engine, &format!("edit-replace '{spelt}' '{from}' 'new'"));
        assert!(why.contains(says), "{from}: {why}");
        assert_eq!(read(&path), BODY, "{from}");
    }
    ok(&engine, &format!("edit-replace '{spelt}' 'x = 1' 'x = 2'"));
    assert_eq!(read(&path), BODY.replace("x = 1", "x = 2"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755, "an edit keeps the file's mode");
    }
}

/// A CRLF file reads and edits as `\n` text and keeps its ending: a multi-line
/// FROM matches, `$` anchors before `\r\n`, and a line rebuilt from a grep hit
/// gains no stray `\r`.  A mixed file stays as it is.
#[test]
fn a_crlf_file_edits_as_lf_and_keeps_its_ending() {
    let engine = fresh();
    let (_dir, path, spelt) = file("one\r\ntwo\r\nthree\r\n");
    ok(
        &engine,
        &format!("edit-replace '{spelt}' 'one\ntwo' 'ONE\nTWO'"),
    );
    assert_eq!(read(&path), "ONE\r\nTWO\r\nthree\r\n");
    ok(
        &engine,
        &format!(
            "let hits = grep-files 'three$' '{spelt}'\n\
             let hit = $hits[0]\n\
             let row = view-hash '{spelt}' $hit[line] $[$hit[line] + 1]\n\
             edit-hash '{spelt}' [[hash: $row[0][hash], line: \"$hit[text]\nfour\"]]"
        ),
    );
    assert_eq!(read(&path), "ONE\r\nTWO\r\nthree\r\nfour\r\n");
    std::fs::write(&path, "a\r\nb\n").expect("write mixed file");
    ok(&engine, &format!("edit-replace '{spelt}' 'b' 'B'"));
    assert_eq!(read(&path), "a\r\nB\n");
}

/// `boot::seed_no_color`'s suppression reaches spawned commands.
#[cfg(unix)]
#[test]
fn spawned_commands_inherit_color_suppression() {
    let cmd = "/bin/sh -c 'printf %s \"$NO_COLOR/$CLICOLOR_FORCE\"'";
    assert_eq!(run_once(&fresh(), cmd).printed.stdout.bytes, b"1/0");
}

/// Forks a `sleep` which holds the stdout pipe open, tells its pid, and waits
/// for it: killing the leader alone would leave the orphan.
#[cfg(unix)]
const FORKS: &str = "/bin/sh -c 'sleep 30 & echo $!; wait'";

#[cfg(unix)]
const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(unix)]
fn assert_reaped(pid: &str) {
    let pid = pid
        .trim()
        .parse()
        .ok()
        .and_then(rustix::process::Pid::from_raw);
    let pid = pid.expect("the grandchild told its pid");
    let gone = || {
        rustix::process::test_kill_process(pid)
            .is_err()
            .then_some(())
    };
    assert!(eventually(WAIT, gone).is_some(), "{pid:?} outlived its run");
}

/// The wall ends the whole tree, and the grace exarch grants lets a guard's
/// release still run a command.
#[cfg(unix)]
#[test]
fn timeout_kills_external_subprocess_tree() {
    let (_dir, path, spelt) = file("");
    let guarded = format!(
        "guard {{ () }} {{ |_| {FORKS} }} {{ |_ _| /bin/sh -c 'echo released > \"$0\"' '{spelt}' }}"
    );
    let started = std::time::Instant::now();
    let (_dir, emit) = Emitter::for_test();
    let r = run_shell_direct(&fresh(), &guarded, 1, &emit);
    assert!(started.elapsed() < WAIT);
    assert_eq!(r.exit, 124);
    assert_reaped(&String::from_utf8_lossy(&r.printed.stdout.bytes));
    assert_eq!(read(&path), "released\n");
    let why = stderr(&r);
    for part in ["timed out after 1s", "timeout_secs"] {
        assert!(why.contains(part), "{why}");
    }
}

/// The parent of a confined run blocks in IPC, where no poll reaches it: the
/// tree is killed out of band.
#[cfg(unix)]
#[test]
fn timeout_kills_sandboxed_subprocess_tree() {
    let proof = ral_core::require_confinement!();
    let engine = under(Grant {
        allow: Side {
            read: listed([absolute("/")]),
            write: listed([absolute("/")]),
            ..Side::default()
        },
        ..Grant::default()
    });
    let control = run_once(&engine, "/bin/sh -c 'echo ok'");
    admitted(&proof, &enforcement_output(&control), "ok");
    // Found by its argv: a pid it told would be its own namespace's.
    let marker = format!("sleep 30.{}", std::process::id());
    let started = std::time::Instant::now();
    let cmd = format!("/bin/sh -c '{marker} & wait'");
    let (_dir, emit) = Emitter::for_test();
    let r = run_shell_direct(&engine, &cmd, 1, &emit);
    assert!(started.elapsed() < WAIT);
    assert_eq!(r.exit, 124, "{}", stderr(&r));
    let gone = || {
        let ps = std::process::Command::new("ps")
            .args(["-A", "-o", "args="])
            .output()
            .expect("ps lists the host's processes");
        let ps = String::from_utf8_lossy(&ps.stdout);
        (!ps.lines().any(|args| args.trim() == marker)).then_some(())
    };
    assert!(
        eventually(WAIT, gone).is_some(),
        "`{marker}` outlived its run"
    );
}

/// Ending the session from outside unwinds a run in flight and its tree.
#[cfg(unix)]
#[test]
fn root_cancel_unwinds_inflight_run_shell() {
    let engine = fresh();
    let (_dir, path, spelt) = file("");
    let cmd = format!("/bin/sh -c 'sleep 30 & echo $! > \"$0\"; wait' '{spelt}'");
    let started = std::time::Instant::now();
    let r = std::thread::scope(|s| {
        let worker = s.spawn(|| run_once(&engine, &cmd));
        let told = eventually(WAIT, || read(&path).ends_with('\n').then_some(()));
        let _ = engine.end();
        assert!(told.is_some(), "the run forks its sleep");
        worker.join().expect("run_shell worker")
    });
    assert!(started.elapsed() < WAIT);
    assert_ne!(r.exit, 0);
    // The shell's own stop, or the death of the child it was waiting on.
    let why = stderr(&r);
    assert!(
        why.contains("cancelled") || why.contains("SIGTERM"),
        "{why}"
    );
    assert_reaped(&read(&path));
}

/// A `Bytes` field shows the model text, not the decimal array `to-json` writes.
#[test]
fn byte_fields_render_as_lossy_text_not_decimal() {
    let value = ok(
        &fresh(),
        "return [stderr: !{ints-to-bytes $[[107, 105, 108, 108, 101, 100, 255]] | from-bytes}]",
    );
    assert!(
        value.contains("stderr: #'killed") && !value.contains("107") && !value.contains("255"),
        "{value}"
    );
}

/// A walk skips only what it finds: `grep-files` passes over hidden and
/// ignored entries, `grep-hidden` enters all of them bar `.git`, and a path
/// named outright is searched by either.
#[test]
fn grep_walks_skip_only_what_they_find() {
    let engine = fresh();
    let (_dir, root) = tree(&[
        (".gitignore", "target/\n"),
        (".git/config", "NEEDLE\n"),
        (".github/ci.yml", "NEEDLE\n"),
        (".env", "NEEDLE\n"),
        ("gates.txt", "NEEDLE\n"),
        ("src/a.txt", "NEEDLE\n"),
        ("target/out.txt", "NEEDLE\n"),
    ]);
    ok(&engine, &format!("cd '{}'", shown(&root)));
    let hidden = [
        ".env",
        ".github/ci.yml",
        "gates.txt",
        "src/a.txt",
        "target/out.txt",
    ];
    for (search, files) in [
        ("grep-files NEEDLE .", ["gates.txt", "src/a.txt"].as_slice()),
        ("grep-hidden NEEDLE .", &hidden),
        ("grep-files NEEDLE src", &["src/a.txt"]),
        ("grep-files NEEDLE .env", &[".env"]),
        ("grep-files NEEDLE target", &["target/out.txt"]),
    ] {
        let found = ok(
            &engine,
            &format!("intercalate ',' !{{map {{ |h| $h[file] }} !{{{search}}}}}"),
        );
        let mut found: Vec<&str> = found.split(',').collect();
        found.sort_unstable();
        assert_eq!(found, files, "{search}");
    }
}

/// Name-ordered, relative to the cwd, without the root, to the depth asked,
/// and skipping hidden and ignored entries as `grep-files` does.
#[test]
fn explore_dir_lists_the_tree_to_the_depth_asked() {
    let engine = fresh();
    let (_dir, root) = tree(&[
        (".git/config", ""),
        (".gitignore", "target/\nnotes.txt\n"),
        (".env", ""),
        ("notes.txt", ""),
        ("target/out.o", ""),
        ("a.txt", ""),
        ("sub/b.txt", ""),
        ("sub/deep/c.txt", ""),
    ]);
    ok(&engine, &format!("cd '{}'", shown(&root)));
    for (depth, listing) in [
        (1, "a.txt,sub"),
        (2, "a.txt,sub,sub/b.txt,sub/deep"),
        (3, "a.txt,sub,sub/b.txt,sub/deep,sub/deep/c.txt"),
    ] {
        let walk = format!("intercalate ',' !{{explore-dir $[{depth}] .}}");
        assert_eq!(ok(&engine, &walk), listing);
    }
}

/// A search skips a directory it cannot enter, reports it on stderr, and
/// returns what it could read.
#[cfg(unix)]
#[test]
fn a_search_reports_and_skips_a_directory_it_cannot_enter() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        ral_core::errln!("skipped: root enters every directory");
        return;
    }
    let engine = fresh();
    let (_dir, root) = tree(&[("locked/a.rs", ""), ("b.rs", "")]);
    let mode = |m| std::fs::set_permissions(root.join("locked"), PermissionsExt::from_mode(m));
    mode(0o000).expect("lock the fixture dir");
    let search = format!(
        "cd '{}'\nintercalate ',' !{{find-files rs .}}",
        shown(&root)
    );
    let r = run_once(&engine, &search);
    mode(0o700).expect("unlock the fixture dir");
    let stderr = stderr(&r);
    assert_eq!((r.exit, r.value.as_deref()), (0, Some("b.rs")), "{stderr}");
    assert!(
        stderr.contains("find-files") && stderr.contains("locked") && stderr.contains("skipped"),
        "{stderr}"
    );
}

/// A file that the system does not open is named, and the others are searched.
#[cfg(unix)]
#[test]
fn a_search_names_a_file_it_cannot_open() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        ral_core::errln!("skipped: root opens every file");
        return;
    }
    let engine = fresh();
    let (_dir, root) = tree(&[("locked", "NEEDLE"), ("open", "NEEDLE")]);
    std::fs::set_permissions(root.join("locked"), PermissionsExt::from_mode(0o000))
        .expect("lock the fixture file");
    let search = format!("cd '{}'\nlength !{{grep-files NEEDLE .}}", shown(&root));
    let r = run_once(&engine, &search);
    let stderr = stderr(&r);
    assert_eq!((r.exit, r.value.as_deref()), (0, Some("1")), "{stderr}");
    assert!(stderr.contains("locked: skipped"), "{stderr}");
}

/// An absent root is an error, not an empty walk; where the grant denies the
/// root, the denial is said, whether it exists or not.
#[test]
fn a_denied_walk_root_is_refused_as_denied_even_when_absent() {
    let (_dir, root) = tree(&[("present/secret.txt", "")]);
    for (name, exists) in [("present", true), ("absent", false)] {
        let path = root.join(name);
        for walk in ["explore-dir $[2]", "find-files q"] {
            let walk = format!("{walk} '{}'", shown(&path));
            let why = refused(&under(reading_all_but(&path)), &walk);
            assert!(!why.contains("does not exist"), "{walk}: {why}");
            if exists {
                ok(&fresh(), &walk);
            } else {
                assert!(refused(&fresh(), &walk).contains("does not exist"));
            }
        }
    }
}

/// `skill NAME` joins the name onto each skills root, so a name that could
/// climb out of one is refused unread. A root without the skill is no failure.
#[test]
fn skill_name_validation_confines_the_join_to_the_skills_root() {
    let engine = fresh();
    let (_dir, root) = tree(&[
        (
            ".exarch/skills/demo/SKILL.md",
            "---\nname: demo\ndescription: d\n---\n# Demo\nbody line\n",
        ),
        (".exarch/secret/SKILL.md", "TOPSECRET\n"),
    ]);
    ok(&engine, &format!("cd '{}'", shown(&root)));
    let body = ok(&engine, "skill 'demo'");
    assert!(
        body.contains("// skill root:") && body.contains("body line"),
        "{body}"
    );
    for name in ["../secret", "demo/../../secret", ".", "../../etc/passwd"] {
        let why = refused(&engine, &format!("skill '{name}'"));
        assert!(why.contains("is not a skill name"), "{name}: {why}");
    }
    let why = refused(&engine, "skill 'nowhere'");
    assert!(why.contains("no skill named 'nowhere'"), "{why}");
}

#[test]
fn shared_project_skills_are_listed_and_loaded_from_a_subdirectory() {
    let engine = fresh();
    let (_dir, root) = tree(&[
        (".git", "gitdir: elsewhere\n"),
        ("src/a.rs", ""),
        (
            ".agents/skills/shared-demo/SKILL.md",
            "---\nname: shared-demo\ndescription: shared instructions\n---\nshared body\n",
        ),
    ]);
    ok(&engine, &format!("cd '{}'", shown(root.join("src"))));
    let listed = ok(&engine, "skill-list");
    for skill in ["shared-demo: shared instructions", "exarch-sandbox: "] {
        assert!(listed.contains(skill), "{listed}");
    }
    let skill = root.join(".agents/skills/shared-demo");
    let loaded = ok(&engine, "skill shared-demo");
    let banner = format!("// skill root: {}\n\n", shown(&skill));
    assert!(
        loaded.starts_with(&banner) && loaded.contains("shared body"),
        "{loaded}"
    );
    std::fs::write(skill.join("SKILL.md"), "updated body\n").unwrap();
    assert!(ok(&engine, "skill shared-demo").contains("updated body"));
    let built_in = ok(&engine, "skill exarch-sandbox");
    assert!(
        built_in.starts_with("// skill root: built into exarch") && built_in.contains("--extend"),
        "{built_in}"
    );
}

/// Whatever can be set stands in a text that an agent can open, the flags and the slash commands as
/// they are declared; `RAL_BLESS=1` writes the flags anew. A skill names no `exarch-…` that is not
/// there.
#[test]
fn what_can_be_set_is_explained() {
    use crate::provider::identity::{Auth, built_in_services, protocols};
    use ral_core::authority::grant::freeze::{PathBase, Selector};
    use std::collections::BTreeSet;
    use strum::VariantArray as _;

    let flags = include_str!("../../data/skills/exarch-flags/SKILL.md");
    let (head, _) = flags.split_once("```\n").unwrap();
    let declared = format!("{head}```\n{}```\n", crate::cli::manual());
    if std::env::var_os("RAL_BLESS").is_some() {
        let file = "data/skills/exarch-flags/SKILL.md";
        std::fs::write(Path::new(env!("CARGO_MANIFEST_DIR")).join(file), declared).unwrap();
    } else {
        assert!(
            flags == declared,
            "exarch-flags is not what `--help` prints: `RAL_BLESS=1` writes it"
        );
    }
    let window = include_str!("../../data/skills/exarch-window/SKILL.md");
    let commands = crate::tui::commands();
    assert!(
        window.contains(&commands),
        "exarch-window needs these lines:\n{commands}"
    );

    let engine = fresh();
    let words = |cmd: &str| -> BTreeSet<String> {
        let read = run_once(&engine, cmd);
        assert_eq!(read.exit, 0, "{cmd}: {}", stderr(&read));
        let printed = String::from_utf8(read.printed.stdout.bytes).unwrap();
        let text = printed + &read.value.unwrap_or_default();
        let apart = |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_';
        text.split(apart).map(str::to_owned).collect()
    };
    let services = built_in_services().into_iter();
    let services = services.flat_map(|service| match service.auth {
        Auth::Key(var) => vec![service.name.to_string(), var],
        Auth::OAuth(_) => vec![service.name.to_string()],
    });
    let owned = |names: Vec<&str>| names.into_iter().map(str::to_owned).collect::<Vec<_>>();
    let efforts = crate::provider::EFFORT_LADDER.iter().map(|&(rung, _)| rung);
    let bases = crate::policy::Profile::VARIANTS.iter().map(Into::into);
    let places = PathBase::all().map(PathBase::tag).chain(Selector::names());
    let grant = [Grant::default().unsaid(), owned(places.collect())].concat();
    let explained = [
        ("skill exarch-settings", owned(crate::config::Word::names())),
        (
            "skill exarch-models",
            services
                .chain(owned(efforts.chain(protocols()).collect()))
                .collect(),
        ),
        ("skill exarch-sandbox", owned(bases.collect())),
        ("explain grant", grant),
    ];
    for (text, names) in explained {
        let said = words(text);
        let unsaid: Vec<_> = names.iter().filter(|name| !said.contains(*name)).collect();
        assert!(unsaid.is_empty(), "`{text}` does not name {unsaid:?}");
    }

    let mut there = engine.builtin_names().unwrap();
    there.extend(engine.completion_names().unwrap().bindings);
    there.extend(
        crate::skill::BUILTIN
            .iter()
            .map(|&(name, _)| name.to_owned()),
    );
    for (skill, _) in crate::skill::BUILTIN {
        let mut named = words(&format!("skill {skill}")).into_iter();
        let absent = named.find(|name| name.starts_with("exarch-") && !there.contains(name));
        assert_eq!(absent, None, "`skill {skill}` speaks of what is not there");
    }
}

fn with_recorder<T>(observe: impl FnOnce(Emitter) -> T) -> T {
    let dir = ral_core::own::OwnDir::for_test("surface").unwrap();
    let root = SessionScope::default();
    let started = Started {
        name: "surface".into(),
        selected: crate::record::ModelSelection::for_test("surface"),
        grants: ral_core::protocol::RecordedGrants::default(),
        began: None,
    };
    let starting = Decision::Start {
        started,
        tools: false,
        place: None,
        returns: false,
        machine: false,
        system: String::new(),
    };
    let (exarchate, _) = Exarchate::start(&dir, &root, starting).unwrap();
    let recorder = exarchate.emitter(AgentId::new(0));
    recorder
        .attach_for_test("surface", None, &root.child())
        .unwrap();
    observe(recorder)
}

/// The records a run that must succeed leaves, by the whole path from core's
/// surface to the row.
fn surfaced(engine: &IdentityTransport, cmd: &str) -> Vec<Record> {
    with_recorder(|recorder| {
        let since = here(recorder.exarchate());
        let result = run_shell_direct(engine, cmd, 30, &recorder);
        assert_eq!(result.exit, 0, "{cmd}: {}", stderr(&result));
        records_after(recorder.exarchate(), since)
    })
}

/// Each record as its card's one line.
fn card_lines(records: &[Record]) -> Vec<String> {
    records
        .iter()
        .map(|record| match record {
            Record::Display(ViewEvent::Card { card }) => crate::card::summary_line(card),
            other => panic!("a card: {other:?}"),
        })
        .collect()
}

#[test]
fn a_loaded_skill_is_recorded_by_name_and_a_listing_not_at_all() {
    let engine = fresh();
    let loaded = surfaced(&engine, "skill exarch-sandbox");
    assert!(
        matches!(&loaded[..], [Record::Display(ViewEvent::Skill { name })] if name == "exarch-sandbox"),
        "{loaded:?}"
    );
    assert_eq!(card_lines(&surfaced(&engine, "skill-list")), [""; 0]);
}

#[test]
fn a_value_of_no_known_class_is_shown_as_its_printing() {
    let records = surfaced(&fresh(), "exarch-surface `tally [count: 3]");
    assert_eq!(card_lines(&records), ["`tally [count: 3]"]);
}

#[test]
fn a_scripts_value_is_a_card_whatever_its_tag() {
    let engine = fresh();
    for (tag, body) in [
        ("observed", "[what: `read [path: 'a']]"),
        ("done", "[id: 1, title: 't']"),
        ("notice", "`reap [id: 1, title: 't', cause: `retention]"),
        ("watch", "[label: 'l', line: 'x']"),
        ("edit", "[path: 'a', hunks: []]"),
        ("skill", "'exarch-sandbox'"),
    ] {
        let records = surfaced(&engine, &format!("exarch-surface `{tag} {body}"));
        assert_eq!(card_lines(&records).len(), 1, "{tag}");
    }
}

fn observations(records: &[Record]) -> Vec<Observed> {
    records
        .iter()
        .filter_map(|r| match r {
            Record::Display(ViewEvent::Observation { value, deferred }) => {
                assert!(!deferred, "a foreground observation");
                Observation::decode(value).ok().map(|o| o.what)
            }
            _ => None,
        })
        .collect()
}

fn changes(records: &[Record]) -> Vec<Change> {
    records
        .iter()
        .filter_map(|r| match r {
            Record::Display(ViewEvent::Change { change, deferred }) => {
                assert!(!deferred, "a foreground change");
                Some(change.clone())
            }
            _ => None,
        })
        .collect()
}

/// A change's rows as a unified diff spells them.
fn unified(change: &Change) -> Option<Vec<String>> {
    let spell = |row: &Row| {
        let sign = match row.tag {
            Tag::Context => ' ',
            Tag::Del => '-',
            Tag::Add => '+',
        };
        format!("{sign}{}", row.text())
    };
    let hunks = &change.diff.as_ref()?.hunks;
    Some(hunks.iter().flat_map(|h| &h.rows).map(spell).collect())
}

/// A write shows what it did to what stood there: no diff where the file was
/// too large to read whole, and nothing where nothing changed.
#[test]
fn a_write_reads_as_the_change_it_made() {
    let engine = fresh();
    let long = "x".repeat(70_000);
    let headed = format!("HEAD\n{long}");
    let context = format!(" {long}");
    for (body, act, diff) in [
        (
            "hello\nworld\n",
            r#"to-string "hello\nfriend\n" >"#,
            Some([" hello", "-world", "+friend"].as_slice()),
        ),
        ("one\n", r#"to-string "two\n" >>"#, Some(&[" one", "+two"])),
        (&headed, "HEAD", Some(&["-HEAD", "+TAIL", &context])),
        (&long, "to-string 'short' >", None),
    ] {
        let (_dir, _, path) = file(body);
        let cmd = if act == "HEAD" {
            format!("edit-replace '{path}' 'HEAD' 'TAIL'")
        } else {
            format!("{act} '{path}'")
        };
        let records = surfaced(&engine, &cmd);
        assert_eq!(observations(&records), [], "{act}");
        let [change] = changes(&records).try_into().expect("one act, one change");
        assert_eq!(
            (change.path.as_str(), change.outcome),
            (path.as_str(), WriteOutcome::Committed),
            "{act}"
        );
        let shown = unified(&change);
        let shown = shown.as_ref().map(|rows| rows.iter().map(String::as_str));
        assert!(
            match (shown, diff) {
                (Some(shown), Some(diff)) => shown.eq(diff.iter().copied()),
                (None, None) => true,
                _ => false,
            },
            "{act}: {:.400?}",
            unified(&change)
        );
    }
    let (_dir, _, path) = file("one\ntwo\n");
    let records = surfaced(&engine, &format!("edit-replace '{path}' 'two' 'two'"));
    assert!(changes(&records).is_empty() && observations(&records).is_empty());
}

/// The trail holds an edit's write, images and all; the card is the edit's own.
#[test]
fn an_edit_is_one_write_in_a_trail_and_one_card() {
    let engine = fresh();
    let (_dir, _, path) = file("one\n");
    let cmd = format!(
        "let t = audit {{ edit-replace '{path}' 'one' 'two' }}\n\
         for $t[trail] {{ |o| case $o[what] [`write: {{ |w| echo $w[mode] $w[new-bytes] }}, _: {{ |_| echo other }}] }}"
    );
    let records = surfaced(&engine, &cmd);
    assert_eq!(observations(&records), []);
    assert_eq!(changes(&records).len(), 1);
    assert_eq!(
        ok(&engine, "return $t[trail]").matches("new-bytes").count(),
        1
    );
}

/// A redirect and a host builtin's read are reads, only an external command is
/// an exec, and loading code shows nothing.
#[test]
fn a_run_shows_its_reads_and_execs_in_order() {
    let engine = fresh();
    let (_dir, _, path) = file("let answer = 42\n");
    let read = || Observed::Read(Read { path: path.clone() });
    for (cmd, expected) in [
        (format!("from-string < '{path}'"), vec![read()]),
        (format!("view-text '{path}' $[1] $[2]"), vec![read()]),
        (format!("use '{path}'"), vec![]),
        #[cfg(unix)]
        (
            format!("/bin/cat < '{path}'"),
            vec![
                read(),
                Observed::Command(ral_core::fact::Command::new(
                    "/bin/cat",
                    [],
                    0,
                    ral_core::shell::runtime::CommandOrigin::External,
                    ral_core::fact::AuditIo::default(),
                    None,
                )),
            ],
        ),
    ] {
        assert_eq!(observations(&surfaced(&engine, &cmd)), expected, "{cmd}");
    }
}

#[test]
fn a_static_module_refusal_reaches_the_record_at_its_use_site() {
    let (_dir, root) = tree(&[("lib.ral", "let answer = 42\n")]);
    let path = shown(root.join("lib.ral"));
    let engine = under(reading_all_but(&root));
    with_recorder(|recorder| {
        let since = here(recorder.exarchate());
        let mut applier = SurfaceApplier::new(recorder.clone());
        let source = format!("let never_bound = 1\nuse '{path}'");
        let within = SessionScope::default().child();
        let Ok(Report::Static {
            rendered, trail, ..
        }) = run_shell(&engine, "turn 1", &source, 30, &mut applier, &within, false)
        else {
            panic!("a denied module read rejects the source before evaluation")
        };
        assert_eq!(trail.len(), 1, "the check records its one refused read");
        let event = Observation::decode(&trail[0]).expect("an encoded observation");
        assert_eq!((event.site.script.as_ref(), event.site.line), ("turn 1", 2));
        let Observed::Check(check) = &event.what else {
            panic!("a refused read records a capability check")
        };
        assert_eq!(check.resource, ral_core::fact::Resource::Fs);
        assert_eq!(check.fields.get("op").map(String::as_str), Some("read"));
        assert_eq!(check.fields.get("path"), Some(&path));
        report::record_trail(&trail, &applier, &SessionScope::default());
        let recorded = observations(&records_after(recorder.exarchate(), since));
        assert_eq!(recorded, [event.what]);
        assert!(report::rejection(&rendered).contains("no command ran"));
        assert!(!bound(&engine, "never_bound"));
    });
}

#[test]
fn user_json_spells_bytes_as_base64_and_a_variant_by_its_label() {
    let variant = |label: &str, payload: Option<FOValue>| FOValue::Variant {
        label: label.into(),
        payload: payload.map(Into::into),
    };
    let bytes = FOValue::Bytes {
        value: b"hi".to_vec(),
    };
    for (value, json) in [
        (bytes, r#""aGk=""#),
        (
            variant("some", Some(FOValue::Int { value: 3 })),
            r#"{"some":3}"#,
        ),
        (variant("none", None), r#""none""#),
    ] {
        assert_eq!(super::user_json(&value), json);
    }
}

#[test]
fn user_json_renders_a_deep_reply_on_a_small_stack() {
    use ral_core::test_helper::deep::{DEPTH, deep_mixed, on_a_small_stack};
    on_a_small_stack(|| {
        let json = super::user_json(&deep_mixed(DEPTH));
        assert!(json.starts_with(r#"{"duplicate":1,"duplicate":[{"nested":"#));
    });
}

/// The self layer in the kernel, on Linux: exarch's own binary (the test
/// binary, supplied explicitly) is refused directly, by a name resolving to it and
/// through `sh -c`, while a bundled tool still runs.  The binary's directory is
/// admitted by an extension, so only the self layer can refuse it.
#[cfg(target_os = "linux")]
mod self_layer {
    use super::*;
    use ral_core::authority::grant::value::{Side, Target, listed};
    use ral_core::authority::policy::GrantStack;
    use ral_core::environ::EnvVars;

    struct Fixture {
        dir: tempfile::TempDir,
        exe: String,
        link: String,
        cwd: std::path::PathBuf,
        extend: std::path::PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("scratch dir");
        let exe = std::fs::canonicalize(std::env::current_exe().expect("test binary"))
            .expect("the test binary exists");
        let link = dir.path().join("elsewhere");
        std::os::unix::fs::symlink(&exe, &link).expect("symlink to exarch");
        let root = dir.path().to_string_lossy().into_owned();
        let extend = dir.path().join("extend.ral");
        std::fs::write(
            &extend,
            format!(
                "return [allow: [read: [`absolute {root}], write: [`absolute {root}], run: [`dir `absolute {}]]]\n",
                ral_core::path::shown(exe.parent().expect("a directory"))
            ),
        )
        .expect("extension file");
        Fixture {
            exe: exe.to_string_lossy().into_owned(),
            link: link.to_string_lossy().into_owned(),
            cwd: dir.path().to_path_buf(),
            extend,
            dir,
        }
    }

    fn run(stack: &GrantStack, cmd: &str) -> ToolResult {
        let (_dir, emit) = Emitter::for_test();
        run_shell_direct(
            &crate::boot::test_transport_under(stack.clone()),
            cmd,
            20,
            &emit,
        )
    }

    fn refuses_exarch(proof: &Confining, f: &Fixture, stack: &GrantStack) {
        let control = enforcement_output(&run(stack, "/bin/sh -c 'echo Usage'"));
        for cmd in [
            format!("{} --help", f.exe),
            format!("{} --help", f.link),
            format!("/bin/sh -c '{} --help'", f.exe),
        ] {
            let out = enforcement_output(&run(stack, &cmd));
            denied(proof, &control, &out, "Usage");
        }
    }

    fn bundled_tool_runs(proof: &Confining, f: &Fixture, stack: &GrantStack) {
        let (from, to) = (f.dir.path().join("from"), f.dir.path().join("to"));
        std::fs::write(&from, "x").expect("source file");
        let r = run(
            stack,
            &format!(
                "mv {} {}; echo ok",
                ral_core::path::shown(&from),
                ral_core::path::shown(&to)
            ),
        );
        admitted(proof, &enforcement_output(&r), "ok");
        assert!(to.exists(), "mv moved the file");
    }

    fn reasonable(f: &Fixture) -> GrantStack {
        let scratch = f.cwd.join("scratch");
        let cwd = ral_core::path::CwdPath::new(f.cwd.clone()).expect("fixture cwd");
        let sandbox = crate::policy::Sandbox {
            base: "reasonable".into(),
            extend: (crate::policy::CapabilityFile::all(
                std::slice::from_ref(&f.extend),
                "--extend",
                &cwd,
                &ral_core::process::until_a_signal(),
            ))
            .expect("the extension loads")
            .pop()
            .map(Box::new),
            restrict: vec![],
            cwd,
        };
        let own = Some(std::path::Path::new(&f.exe));
        crate::policy::for_invocation(&scratch.to_string_lossy(), &sandbox, &[], own)
            .expect("reasonable composes")
    }

    /// The extension admits exarch's own directory, so only the self layer
    /// refuses it.
    #[test]
    fn exarch_is_refused_in_a_reasonable_session() {
        ral_core::require_landlock!(1);
        let proof = ral_core::require_confinement!();
        let f = fixture();
        refuses_exarch(&proof, &f, &reasonable(&f));
    }

    #[test]
    #[cfg_attr(
        ctor_without_argv,
        ignore = "bundled tools need std's argv, absent in musl constructors"
    )]
    fn a_bundled_tool_runs_in_a_reasonable_session() {
        ral_core::require_landlock!(1);
        let proof = ral_core::require_confinement!();
        let f = fixture();
        bundled_tool_runs(&proof, &f, &reasonable(&f));
    }

    /// A spawned child's `Base` or `Restrict` layer is pushed without passing
    /// through `for_invocation`, and still sits above the self layer.
    #[test]
    fn a_spawned_child_inherits_the_self_layer() {
        ral_core::require_landlock!(1);
        let proof = ral_core::require_confinement!();
        let f = fixture();
        let parent = reasonable(&f);
        let scratch = f.cwd.join("scratch");
        let resolver = ral_core::authority::grant::freeze::GrantResolver::at(
            EnvVars::new(),
            ral_core::path::CwdPath::new(f.cwd.clone()).expect("the fixture cwd is absolute"),
        )
        .with_scratch(Some(scratch.to_string_lossy()));
        let dir = |path: &str| Target::Dir(ral_core::test_helper::absolute(path));
        let exe_dir = std::path::Path::new(&f.exe).parent().expect("a directory");
        // `/bin` for the control's shell: only the self layer refuses exarch.
        let restriction = Grant {
            allow: Side {
                run: listed([dir(&exe_dir.to_string_lossy()), dir("/bin")]),
                ..Side::default()
            },
            ..Grant::default()
        };
        for grant in [
            ral_core::SpawnGrant::Profile("reasonable".into()),
            ral_core::SpawnGrant::Restrict(Box::new(restriction)),
        ] {
            let layer = grant
                .resolve(crate::policy::named_profile, &resolver)
                .expect("the grant resolves");
            let mut child = parent.clone();
            child.push(layer);
            refuses_exarch(&proof, &f, &child);
        }
    }
}

/// Git, under each base that grants `gitdir`, in a linked worktree whose main checkout lies outside
/// the project: what may not write there may still look.
#[cfg(unix)]
#[test]
fn git_works_in_a_linked_worktree_as_the_base_lets_it() {
    let proof = ral_core::require_confinement!();
    let (_dir, root) = tree(&[("main/file", "one\n"), ("scratch/x", "")]);
    let at = |name: &str| root.join(name);
    let git = |args: &str| {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
            .arg(at("main"))
            .args(args.split(' '))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .expect("git is installed");
        assert!(done.status.success(), "git {args}: {done:?}");
        String::from_utf8(done.stdout).unwrap()
    };
    for args in ["init -q", "add file", "commit -qm first"] {
        git(args);
    }
    let hook = at("main/.git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho hooked >&2\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    for (base, commits) in [("reasonable", true), ("read-only", false)] {
        git(&format!("worktree add -q -b {base} ../{base}"));
        let work = at(base);
        std::fs::write(work.join("file"), "two\n").unwrap();
        let cwd = ral_core::path::CwdPath::new(work.clone()).unwrap();
        let sandbox = crate::policy::Sandbox {
            base: base.into(),
            extend: None,
            restrict: vec![],
            cwd,
        };
        let own = std::env::current_exe().unwrap();
        let stack = crate::policy::for_invocation(&shown(at("scratch")), &sandbox, &[], Some(&own));
        let engine = crate::boot::test_transport_under(stack.unwrap());
        let run = |args: &str| {
            enforcement_output(&run_once(
                &engine,
                &format!(
                    "cd '{}'; within [env: [:, HOME: '{}', GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1']] {{ git -c user.name=t -c user.email=t@t {args} }}",
                    shown(&work),
                    shown(at("scratch")),
                ),
            ))
        };
        admitted(&proof, &run("status --short"), " M file");
        let done = run("commit -qam second");
        assert_eq!(done.status == 0, commits, "{base}: {done:?}");
        assert_eq!(done.stderr.contains("hooked"), commits, "{base}: {done:?}");
        let made = git(&format!("log --format=%s {base}"));
        assert_eq!(
            made,
            if commits {
                "second\nfirst\n"
            } else {
                "first\n"
            },
            "{base}"
        );
        let peeked = run_once(&engine, &format!("/bin/cat '{}'", shown(at("main/file"))));
        assert_ne!(peeked.exit, 0, "{base} reads the main checkout's files");
    }
}

/// An engine that has `scratch`.
fn scratched(scratch: &Path, recorded: RecordedGrants) -> IdentityTransport {
    let here = [(crate::app::SCRATCH_VAR, shown(scratch))];
    let session = FreshSession {
        env: ral_core::environ::EnvVars::from_pairs(here).unwrap(),
        recorded,
        ..crate::boot::test_session()
    };
    let attach = Attach::fresh(EngineSpec::new(builtins::ENGINE_TAG), session);
    IdentityTransport::boot(&crate::ENGINE_DEFINITIONS, attach, SessionScope::default()).unwrap()
}

#[test]
fn a_long_output_is_read_back_by_the_name_its_result_gives() {
    let scratch = tempfile::tempdir().unwrap();
    let engine = scratched(scratch.path(), RecordedGrants::default());
    let print = format!("echo '{}last'", "line\n".repeat(4000));
    let shown = crate::agent::digest::render(&run_once(&engine, &print));
    let (_, kept) = shown.split_once("is kept in ").expect("the rest is kept");
    let (name, _) = kept.split_once(": read a part").unwrap();
    assert!(ok(&engine, &format!("view-text {name} $[4001] $[4002]")).contains("last"));
}

/// Narrower grants bar reading earlier output through ral or programs, even after resume.
#[cfg(target_os = "linux")]
#[test]
fn what_was_printed_is_not_for_one_that_reads_less() {
    ral_core::require_landlock!(1);
    let _ = ral_core::require_confinement!();
    let scratch = tempfile::tempdir().unwrap();
    let engine = |recorded| scratched(scratch.path(), recorded);
    let (_dir, root) = tree(&[("long", &"line\n".repeat(4000))]);
    let print = format!("/bin/cat '{}'", shown(root.join("long")));
    let owner = engine(RecordedGrants::default());
    let kept = run_once(&owner, &print).printed.stdout.file.unwrap();
    let ways = [
        format!("view-text '{kept}' $[1] $[2]"),
        format!("/bin/cat '{kept}'"),
    ];
    let everything = Grant {
        allow: Side {
            read: listed([absolute("/")]),
            write: listed([absolute(scratch.path())]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let layer = ral_core::test_helper::layer(everything);
    let less = engine(RecordedGrants::seal(ral_core::test_helper::stack([layer])));
    for way in ways {
        assert_eq!(run_once(&owner, &way).exit, 0);
        assert_ne!(run_once(&less, &way).exit, 0, "resumed: {way}");
        let block = format!("grant [allow: [read: [`absolute '/']]] {{ {way} }}");
        assert_ne!(run_once(&owner, &block).exit, 0, "{block}");
    }
    let own = run_once(&less, &print);
    assert_eq!((own.exit, own.printed.stdout.file), (0, None));
}

/// The indented code block in prompt text `md` that opens with `first`,
/// dedented: a test runs the snippet the model is shown, not a copy.
fn prompt_snippet(md: &str, first: &str) -> String {
    let block: Vec<&str> = md
        .lines()
        .skip_while(|l| l.trim_start() != first)
        .take_while(|l| l.starts_with("    "))
        .map(|l| &l[4..])
        .collect();
    assert!(!block.is_empty(), "no code block opening with {first:?}");
    block.join("\n")
}

/// Each edit scheme's grep idiom runs as printed: one search, then its
/// mode's reader around every hit; only the hash scheme's carries witnesses.
#[test]
fn the_prompt_grep_idioms_run() {
    let engine = fresh();
    let (_dir, root) = tree(&[("src/a.rs", "x\nfn parse_a() {}\ny\n")]);
    ok(&engine, &format!("cd '{}'", shown(&root)));
    for (md, witnessed) in [
        (include_str!("../../data/edit-hash.md"), true),
        (include_str!("../../data/edit-replace.md"), false),
    ] {
        let idiom = prompt_snippet(md, "let hits = grep-files #'fn parse_'# src");
        let value = ok(&engine, &idiom);
        assert!(
            value.contains("total: $[1]") && value.contains("fn parse_a() {}"),
            "{value}"
        );
        assert_eq!(value.contains("hash: "), witnessed, "{value}");
    }
}

/// The card each surfacing prompt prints is shown by the engine that exarch and Synod share.
#[test]
fn the_prompt_cards_are_surfaced() {
    for md in [
        include_str!("../../data/surface.md"),
        include_str!("../../../synod/data/surface.md"),
    ] {
        let records = surfaced(&fresh(), &prompt_snippet(md, "exarch-surface `card ["));
        assert_eq!(card_lines(&records).len(), 1, "{records:?}");
    }
}

#[test]
fn a_value_that_is_not_data_succeeds_with_a_note() {
    let transport = fresh();
    let (_dir, recorder) = Emitter::for_test();
    let run = |cmd| run_shell_direct(&transport, cmd, 5, &recorder);

    let noted = run("[n: 1, k: { echo hi }]");
    let value = noted.value.as_deref().unwrap_or_default();
    assert!(value.contains('1') && value.contains("opaque"), "{value}");
    assert_eq!(noted.exit, 0, "{}", stderr(&noted));
    assert!(
        stderr(&noted).contains("value holds a block"),
        "{}",
        stderr(&noted)
    );

    let data = run("let h = spawn 'w' { return 1 }; return 5");
    assert_eq!((stderr(&data).as_str(), data.exit), ("", 0));
}

/// What the model reads is cut to its context; what a program reads is whole.
#[test]
fn a_reply_is_whole_where_no_context_bounds_it() {
    let list = Vec::from_iter(0..9000i64).encode();
    assert!(ral_value_to_text(&list).unwrap().contains("more"));
    let whole = String::from_utf8(ral_value_whole(&list).unwrap()).unwrap();
    assert_eq!(whole.matches(',').count(), 8999, "{whole}");
    let bytes = FOValue::Bytes {
        value: vec![0xFF, 0xFE],
    };
    assert_eq!(ral_value_whole(&bytes).unwrap(), [0xFF, 0xFE]);
}

#[test]
fn a_call_that_is_accounted_for_hears_no_more() {
    with_recorder(|recorder| {
        let since = here(recorder.exarchate());
        let applier = SurfaceApplier::new(recorder.clone());
        let late = applier.listener();
        let _births = applier.finish();
        late.emit(
            Surfaced::Script(ral_core::data::FOValue::Unit),
            &SessionScope::default(),
        );
        assert_eq!(records_after(recorder.exarchate(), since).len(), 0);
    });
}
