//! The path contracts at the shell boundary: an access is resolved as the
//! kernel resolves it, a grant prefix is a logical spelling, and the root
//! and a name ending in a separator are directories.  On Linux, a glob over a
//! non-UTF-8 name keeps the native bytes and refuses a match it cannot show.

use ral_core::Value;
#[cfg(unix)]
use ral_core::View;
#[cfg(target_os = "linux")]
use ral_core::path::CwdPath;
use ral_core::protocol::Run;
#[cfg(unix)]
use ral_core::shell::runtime::Break;
use ral_core::shell::runtime::Settled;
use ral_core::source::SourceOrigin;
#[cfg(target_os = "linux")]
use std::ffi::OsStr;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// `body` run with `dir` for its working directory.
fn run_in(dir: &Path, body: &str) -> Settled<Value> {
    let source = format!("within [dir: '{}'] {{ {body} }}", dir.display());
    ral_core::test_helper::fresh_shell()
        .run(Run::captured(source, SourceOrigin::named("<test>")))
        .expect_ran()
        .into_settled()
}

fn shown(dir: &Path, body: &str) -> String {
    run_in(dir, body)
        .unwrap_or_else(|_| panic!("{body} must run"))
        .to_string()
}

/// A tempdir as the walk resolves it, holding `file` and `deep/dir`.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::create_dir_all(dir.join("deep/dir")).unwrap();
    std::fs::write(dir.join("file"), "original").unwrap();
    (tmp, dir)
}

/// A deny on a dangling link names its target, as the write through it does.
#[cfg(unix)]
#[test]
fn a_deny_on_a_dangling_link_holds_at_its_target() {
    let (_tmp, dir) = fixture();
    std::os::unix::fs::symlink("absent", dir.join("dlink")).unwrap();
    for target in ["dlink", "absent"] {
        let body = format!(
            "grant [fs: [read: [`absolute /], write: [`cwd .], deny: [`cwd dlink]]] {{ echo pwn > {target} }}"
        );
        assert!(run_in(&dir, &body).is_err(), "> {target} must be refused");
    }
    assert!(!dir.join("absent").exists());
}

/// A trailing separator names a directory, and the kernel's ENOTDIR stands.
#[cfg(unix)]
#[test]
fn a_trailing_separator_names_a_directory() {
    let (_tmp, dir) = fixture();
    std::os::unix::fs::symlink("file/", dir.join("slashlink")).unwrap();
    assert_eq!(shown(&dir, "is-file 'file/'"), "false");
    assert_eq!(shown(&dir, "is-dir 'deep/'"), "true");
    assert!(run_in(&dir, "echo x > 'file/'").is_err());
    assert!(run_in(&dir, "echo x > slashlink").is_err());
    assert_eq!(
        std::fs::read_to_string(dir.join("file")).unwrap(),
        "original"
    );
}

/// `resolve-path` reads `..` physically; `absolute-path` folds it.
#[cfg(unix)]
#[test]
fn resolve_path_is_physical_and_absolute_path_is_lexical() {
    let (_tmp, dir) = fixture();
    std::fs::write(dir.join("deep/file"), "").unwrap();
    std::os::unix::fs::symlink("deep/dir", dir.join("link")).unwrap();
    let at = |rel: &str| dir.join(rel).display().to_string();
    assert_eq!(shown(&dir, "resolve-path 'link/../file'"), at("deep/file"));
    assert!(run_in(&dir, "resolve-path 'missing/../file'").is_err());
    for raw in ["link/../file", "missing/../file"] {
        assert_eq!(shown(&dir, &format!("absolute-path '{raw}'")), at("file"));
    }
}

#[test]
fn resolve_path_says_why_a_file_is_no_directory() {
    let (_tmp, dir) = fixture();
    for raw in ["file/", "file/under"] {
        let refused = run_in(&dir, &format!("resolve-path '{raw}'")).unwrap_err();
        assert!(refused.to_string().contains("not a directory"), "{refused}");
    }
    assert_eq!(shown(&dir, "exists 'file/'"), "false");
}

#[test]
fn the_root_is_a_directory() {
    let (_tmp, dir) = fixture();
    assert_eq!(shown(&dir, "exists '/'"), "true");
    assert_eq!(shown(&dir, "is-dir '/'"), "true");
    assert_eq!(shown(&dir, "$[!{length !{list-dir '/'}} > 0]"), "true");
    assert_eq!(shown(&dir, "!{file-info '/'}[type]"), "`dir");
    assert!(run_in(&dir, "echo x > '/'").is_err());
}

/// A deny on `dlink` holds the link and the target it had; retargeted inside
/// the block, by an external `ln`, at a file whose name is not Unicode, it
/// holds `dlink` itself and the old target, and not the new one.
#[cfg(target_os = "linux")]
#[test]
fn a_deny_holds_a_retargeted_link_and_its_old_target_not_the_new_one() {
    let (_tmp, dir) = fixture();
    let moved = dir.join(OsStr::from_bytes(b"tgt\xFF"));
    std::fs::write(&moved, "original").unwrap();
    std::fs::write(dir.join("tgt"), "original").unwrap();
    let script = dir.join("retarget.sh");
    let ln = "#!/bin/sh\nln -sfn \"$(printf 'tgt\\377')\" dlink\n";
    ral_core::test_helper::plant_program(&script, ln);
    let after_retarget = |op: &str| {
        std::fs::remove_file(dir.join("dlink")).ok();
        std::os::unix::fs::symlink("tgt", dir.join("dlink")).unwrap();
        let body = format!(
            "grant [fs: [read: [`absolute /], write: [`cwd .], deny: [`cwd dlink]]] \
             {{ ./retarget.sh; {op} }}"
        );
        run_in(&dir, &body)
    };
    after_retarget("exists dlink").expect_err("the link itself stays denied");
    after_retarget("echo x > 'tgt'").expect_err("the old target stays denied");
    let kept = std::fs::read_to_string(dir.join("tgt")).unwrap();
    assert_eq!(kept, "original");
    after_retarget("to-string overwritten > 'dlink'").expect("the new target was never denied");
    assert_eq!(std::fs::read_to_string(&moved).unwrap(), "overwritten");
}

#[cfg(unix)]
#[test]
fn a_removed_process_cwd_is_no_working_directory() {
    ral_core::isolated!(a_removed_process_cwd_is_no_working_directory, || {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        drop(dir);
        assert_eq!(ral_core::host::cwd(), None);
    });
}

/// `xdg:` reads the `XDG_*_HOME` of the effective environment, an overlay
/// included.
#[cfg(unix)]
#[test]
fn xdg_reads_the_overlay_environment() {
    let (_tmp, dir) = fixture();
    let body = format!(
        "within [env: [:, XDG_CONFIG_HOME: '{}']] {{ absolute-path xdg:config/probe }}",
        dir.display()
    );
    assert_eq!(shown(&dir, &body), format!("{}/probe", dir.display()));
}

/// `..` climbs before the first wildcard, as written, and is refused after it.
#[cfg(unix)]
#[test]
fn glob_climbs_only_before_a_wildcard() {
    let (_tmp, dir) = fixture();
    std::fs::write(dir.join("deep/b.rs"), "").unwrap();
    let Err(e) = run_in(&dir, "glob '*/../*.rs'") else {
        panic!("glob '*/../*.rs' must be refused");
    };
    assert!(e.to_string().contains("'..'"), "{e}");
    assert_eq!(shown(&dir.join("deep/dir"), "glob '../*.rs'"), "[../b.rs]");
}

/// A glob reports an unreadable directory only if the pattern must enter it.
#[cfg(unix)]
#[test]
fn glob_fails_at_a_directory_it_reaches_but_cannot_enter() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        ral_core::errln!("skipped: root enters every directory");
        return;
    }
    let (_tmp, dir) = fixture();
    std::fs::create_dir(dir.join("locked")).unwrap();
    std::fs::write(dir.join("locked/x"), "").unwrap();
    std::fs::write(dir.join("deep/x"), "").unwrap();
    let mode = |m| std::fs::set_permissions(dir.join("locked"), PermissionsExt::from_mode(m));
    mode(0o000).unwrap();
    let reached = ["glob '**/x'", "glob '*/x'", "glob '**/*'"].map(|body| run_in(&dir, body));
    let beside = shown(&dir, "glob '*'");
    mode(0o700).unwrap();
    for failed in reached {
        let Err(e) = failed else {
            panic!("a glob that reaches into locked must fail");
        };
        let e = e.to_string();
        assert!(
            e.contains("locked") && e.contains("permission denied"),
            "{e}"
        );
    }
    assert_eq!(beside, "[deep, file, locked]");
}

/// The cwd is a literal directory, including malformed pattern syntax in
/// its name.  Matches stay sorted and relative; an unmatched pattern is empty.
#[test]
fn glob_does_not_parse_the_cwd_as_a_pattern() {
    let (_tmp, dir) = fixture();
    std::fs::create_dir(dir.join("audio1")).unwrap();
    std::fs::write(dir.join("audio1/wrong.txt"), "").unwrap();
    std::fs::write(dir.join("parent.txt"), "").unwrap();
    for name in ["audio[1]", "unclosed{"] {
        let cwd = dir.join(name);
        std::fs::create_dir(&cwd).unwrap();
        for file in ["z.txt", "a.txt"] {
            std::fs::write(cwd.join(file), "").unwrap();
        }
        for (pattern, matches) in [
            ("./*.txt", "[a.txt, z.txt]"),
            ("../*.txt", "[../parent.txt]"),
            ("a.txt", "[a.txt]"),
        ] {
            let found = shown(&cwd, &format!("glob '{pattern}'"));
            assert_eq!(found, matches, "{name}: {pattern}");
        }
    }
}

/// `~` and `xdg:` abbreviate written words; in a string they are text, so both
/// ends of a redirect and a program's argument name one file, and a listed
/// name opens its own folder.
#[cfg(unix)]
#[test]
fn an_abbreviation_in_data_is_a_name() {
    let (_tmp, dir) = fixture();
    let home = dir.join("home");
    std::fs::create_dir_all(dir.join("~")).unwrap();
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("secret"), "HOME").unwrap();
    std::fs::write(dir.join("~/secret"), "LITERAL").unwrap();
    let scoped = |body: &str| {
        let body = format!(
            "within [env: [:, HOME: '{0}', XDG_CONFIG_HOME: '{0}']] {{ {body} }}",
            home.display()
        );
        shown(&dir, &body)
    };
    let both =
        "let p = '~/secret'; let a = from-string < $p; let b = /bin/cat $p; return \"$a $b\"";
    assert_eq!(scoped(both), "LITERAL LITERAL");
    scoped("to-string CHANGED > '~/secret'");
    assert_eq!(
        std::fs::read_to_string(home.join("secret")).unwrap(),
        "HOME"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("~/secret")).unwrap(),
        "CHANGED"
    );
    let listed = "let n = filter { |e| return $[$e[name] == '~'] } !{list-dir .}; \
                  list-dir $n[0][name]";
    assert!(scoped(listed).contains("secret"));
    for (written, read) in [
        ("~/secret", "HOME"),
        ("xdg:config/secret", "HOME"),
        ("\"~/secret\"", "CHANGED"),
    ] {
        let body = format!("let b = /bin/cat {written}; return $b");
        assert_eq!(scoped(&body), read, "{written}");
    }
}

/// Nothing found at a name holding a quoted `~` or `xdg:` says why.
#[cfg(unix)]
#[test]
fn a_quoted_abbreviation_that_names_nothing_says_it_is_text() {
    let (_tmp, dir) = fixture();
    for body in [
        "from-string < '~/absent'",
        "to-string x > '~/absent'",
        "from-string < \"~/absent\"",
        "list-dir 'xdg:config/absent'",
        "cd '~'",
        "file-info '~/absent'",
        "resolve-path 'xdg:cofnig'",
    ] {
        let Err(Break::Error(error)) = run_in(&dir, body) else {
            panic!("{body} must fail");
        };
        let advice = error.reason.advice().concat();
        assert!(advice.contains("in a string is text"), "{body}: {error}");
    }
}

/// A deny on a name that is not there refuses the question and the read alike,
/// so a denied absent name never reads as merely absent: the grant judges the
/// create-target object the walk finds, and where an intermediate directory is
/// absent too, `exists` and `file-info` judge the name itself.
#[cfg(unix)]
#[test]
fn a_denied_absent_name_is_refused_not_reported_absent() {
    let (_tmp, dir) = fixture();
    let refused = |deny: &str, body: &str| {
        let body = format!("grant [fs: [read: [`absolute /], deny: [`cwd {deny}]]] {{ {body} }}");
        let message = run_in(&dir, &body).expect_err("a denied name must be refused");
        let message = message.to_string();
        assert!(
            message.contains("denied by grant"),
            "{body} must be refused by the grant, got: {message}"
        );
    };
    for body in ["exists deep/.env", "file-info deep/.env", "cat < deep/.env"] {
        refused("deep/.env", body);
    }
    for body in ["exists gone/x", "file-info gone/x"] {
        refused("gone", body);
    }
}

/// A walk that fails under a denied tree, at a missing component or a file
/// where a directory is due, is refused by the grant, in a write redirect as
/// in a read: the error never says what is there.  Under an allowance it is
/// still the walk's.
#[cfg(unix)]
#[test]
fn a_walk_failing_under_a_denied_tree_is_refused_by_the_grant() {
    let (_tmp, dir) = fixture();
    std::fs::create_dir_all(dir.join("allowed")).unwrap();
    std::fs::create_dir_all(dir.join("denied/sub")).unwrap();
    std::fs::write(dir.join("denied/sub/f"), "").unwrap();
    let run = |body: &str| {
        let body =
            format!("grant [fs: [read: [`cwd allowed], write: [`cwd allowed]]] {{ {body} }}");
        let err = run_in(&dir, &body).expect_err("the walk must fail");
        err.to_string()
    };
    for body in [
        "from-string < denied/sub/f",
        "from-string < denied/sub/nosuch",
        "from-string < denied/nosuch/f",
        "from-string < denied/sub/f/x",
        "exists denied/nosuch/f",
        "echo x > denied/nosuch/f",
        "echo x > denied/sub/f/x",
    ] {
        assert_fs_denial(
            &dir,
            &format!("grant [fs: [read: [`cwd allowed], write: [`cwd allowed]]] {{ {body} }}"),
        );
    }
    let message = run("from-string < allowed/nosuch/f");
    assert!(message.contains("no such file or directory"), "{message}");
}

#[cfg(unix)]
fn assert_fs_denial(dir: &Path, body: &str) {
    use ral_core::data::{FOValue, datum::Datum};
    use ral_core::fact::{Decision, Observation, Observed, Resource};

    let report = run_in(dir, &format!("audit {{ {body} }}")).expect("audit returns the refusal");
    let View::Map(report) = report.view() else {
        panic!("audit must return a record");
    };
    let outcome = report.get("outcome").unwrap().to_string();
    assert!(
        ["grant does not allow", "denied by grant"]
            .iter()
            .any(|refusal| outcome.contains(refusal)),
        "{body}: {outcome}"
    );
    assert!(!outcome.contains("too many levels"), "{body}: {outcome}");
    let trail = report.get("trail").unwrap();
    let View::List(trail) = trail.view() else {
        panic!("audit must return a trail");
    };
    let checks: Vec<_> = trail
        .iter()
        .filter_map(|fact| {
            let fact = FOValue::try_from(fact).unwrap();
            match Observation::decode(&fact).unwrap().what {
                Observed::Check(check) => Some(check),
                _ => None,
            }
        })
        .collect();
    assert_eq!(checks.len(), 1, "{body}: {trail:?}");
    assert_eq!(checks[0].resource, Resource::Fs);
    assert_eq!(checks[0].decision(), Decision::Denied);
}

#[cfg(unix)]
#[test]
fn a_loop_diagnostic_is_judged_at_the_failed_link() {
    use std::os::unix::fs::symlink;

    let (_tmp, dir) = fixture();
    std::fs::create_dir(dir.join("allowed")).unwrap();
    std::fs::create_dir(dir.join("denied")).unwrap();
    symlink("relative", dir.join("denied/relative")).unwrap();
    symlink(dir.join("denied/absolute"), dir.join("denied/absolute")).unwrap();
    symlink("loop", dir.join("allowed/loop")).unwrap();
    symlink("../denied/relative", dir.join("allowed/out")).unwrap();
    symlink("../allowed/loop", dir.join("denied/in")).unwrap();
    std::fs::write(dir.join("allowed/ok"), "allowed").unwrap();
    symlink("../allowed/ok", dir.join("denied/link")).unwrap();
    symlink("../denied/relative", dir.join("allowed/bad-link")).unwrap();

    for policy in [
        "read: [`cwd allowed], write: [`cwd allowed]",
        "read: [`cwd .], write: [`cwd .], deny: [`cwd denied]",
        "read: [`cwd allowed/ok], write: [`cwd allowed/ok]",
    ] {
        for (op, path) in [
            ("exists", "denied/relative"),
            ("file-info", "denied/absolute"),
            ("from-string <", "allowed/out"),
            ("echo x >", "allowed/out"),
        ] {
            let body = format!("grant [fs: [{policy}]] {{ {op} {path}/child }}");
            assert_fs_denial(&dir, &body);
        }
    }
    for (op, path) in [("exists", "allowed/loop"), ("echo x >", "denied/in")] {
        let body = format!(
            "grant [fs: [read: [`cwd allowed], write: [`cwd allowed]]] {{ {op} {path}/child }}"
        );
        let error = run_in(&dir, &body).expect_err("an admitted loop must remain an error");
        let at = ral_core::text::quote_native(dir.join("allowed/loop").as_os_str());
        let loops = format!("too many levels of symbolic links at {at}");
        assert!(error.to_string().contains(&loops), "{body}: {error}");
    }
    assert_eq!(
        shown(
            &dir,
            "grant [fs: [read: [`cwd allowed], deny: [`cwd denied]]] { from-string < denied/link }"
        ),
        "allowed"
    );
    assert_fs_denial(
        &dir,
        "grant [fs: [read: [`cwd allowed]]] { from-string < allowed/bad-link }",
    );
}

#[cfg(unix)]
#[test]
fn a_refused_link_does_not_disclose_its_target_in_errors_or_audit() {
    use std::os::unix::fs::symlink;

    let (_tmp, dir) = fixture();
    std::fs::create_dir(dir.join("hidden")).unwrap();
    std::fs::write(dir.join("hidden/undisclosed-file"), "secret").unwrap();
    std::fs::create_dir(dir.join("hidden/undisclosed-directory")).unwrap();
    symlink("undisclosed-file", dir.join("hidden/file")).unwrap();
    symlink(
        dir.join("hidden/undisclosed-file"),
        dir.join("hidden/absolute"),
    )
    .unwrap();
    symlink("undisclosed-absent", dir.join("hidden/absent")).unwrap();
    symlink("undisclosed-directory", dir.join("hidden/directory")).unwrap();
    symlink("undisclosed-loop", dir.join("hidden/loop")).unwrap();
    symlink("undisclosed-loop", dir.join("hidden/undisclosed-loop")).unwrap();

    let mut audited = Vec::new();
    for policy in ["read: []", "read: [`cwd .], deny: [`cwd hidden]"] {
        for operation in [
            "from-string < hidden/file",
            "from-string < hidden/absolute",
            "exists hidden/absent",
            "file-info hidden/file",
            "list-dir hidden/directory",
            "exists hidden/directory/missing/child",
            "exists hidden/loop/child",
            "echo x > hidden/file",
            "within [dir: hidden/directory] { cwd }",
            "./hidden/file",
            "./hidden/loop/child",
        ] {
            let body = format!("grant [fs: [{policy}]] {{ {operation} }}");
            let error = run_in(&dir, &body).expect_err("the access must be refused");
            let diagnostic = format!("{error:?}");
            assert!(diagnostic.contains("hidden/"), "{body}: {diagnostic}");
            assert!(!diagnostic.contains("undisclosed"), "{body}: {diagnostic}");
            audited.push(format!("try {{ {body}; () }} {{ |_| () }}"));
        }
    }
    let report = shown(&dir, &format!("audit {{ {} }}", audited.join("\n")));
    assert!(report.contains("denied"), "{report}");
    assert!(!report.contains("undisclosed"), "{report}");
}

/// `within [dir: d]` enters the directory `d` is: refused where a deny holds
/// it, however spelled, and under an allowance the cwd is its real position.
#[cfg(unix)]
#[test]
fn within_dir_is_refused_under_a_deny_and_enters_the_real_position_under_an_allowance() {
    let (_tmp, dir) = fixture();
    std::os::unix::fs::symlink("deep/dir", dir.join("link")).unwrap();
    for spelling in ["deep/dir", "link"] {
        let body = format!(
            "grant [fs: [read: [`absolute /], deny: [`cwd deep/dir]]] \
             {{ within [dir: {spelling}] {{ cwd }} }}"
        );
        assert!(run_in(&dir, &body).is_err(), "{spelling} must be refused");
    }
    let body = "grant [fs: [read: [`cwd deep]]] { within [dir: link] { cwd } }";
    assert_eq!(
        shown(&dir, body),
        dir.join("deep/dir").display().to_string()
    );
}

/// `list-dir` judges each entry as the listing saw it: a link is a link,
/// whatever it leads to, so a deny on its target does not drop it and a deny
/// on the link does.
#[cfg(unix)]
#[test]
fn list_dir_judges_a_linked_entry_as_the_link() {
    let (_tmp, dir) = fixture();
    std::fs::write(dir.join("secret"), "s").unwrap();
    std::os::unix::fs::symlink("../secret", dir.join("deep/link")).unwrap();
    let under = |deny: &str, body: &str| {
        let body = format!("grant [fs: [read: [`absolute /], deny: [`cwd {deny}]]] {{ {body} }}");
        shown(&dir, &body)
    };
    assert_eq!(under("secret", "length !{list-dir deep}"), "2");
    assert_eq!(under("secret", "!{list-dir deep}[1][type]"), "`symlink");
    assert_eq!(under("deep/link", "length !{list-dir deep}"), "1");
}

/// The discard device is opened by its fixed name, never by a spelling: a
/// redirect to one that folds to `/dev/null` and leads, through a link, to a
/// regular file writes the device and leaves the file be.
#[cfg(unix)]
#[test]
fn a_redirect_through_a_link_spelling_that_folds_to_the_device_writes_the_device() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    // `link`, then enough `..` to fold away `link` and every name of `dir`,
    // and, since the link leads that many levels below `p`, to climb back to
    // `p` through it.
    let ups = dir.components().count();
    let mut deep = dir.join("p");
    deep.extend((0..ups).map(|level| format!("c{level}")));
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::create_dir_all(dir.join("p/dev")).unwrap();
    std::fs::write(dir.join("p/dev/null"), b"").unwrap();
    std::os::unix::fs::symlink(&deep, dir.join("link")).unwrap();
    let mut spelling = dir.join("link");
    spelling.extend(std::iter::repeat_n("..", ups));
    spelling.push("dev/null");

    let body = format!("echo swallowed > '{}'", spelling.display());
    run_in(&dir, &body).expect("the device swallows the write");
    assert_eq!(std::fs::read(dir.join("p/dev/null")).unwrap(), b"");
}

/// Under a grant that leaves files alone, no name leads to a process's memory.
#[cfg(target_os = "linux")]
#[test]
fn a_grant_opens_no_process_memory() {
    use std::os::fd::AsRawFd;
    let (_tmp, dir) = fixture();
    std::os::unix::fs::symlink("/proc/self/mem", dir.join("link")).unwrap();
    let held = std::fs::File::open("/proc/self/mem").unwrap();
    for name in [
        "/proc/self/mem".to_owned(),
        format!("/proc/thread-self/../{}/mem", std::process::id()),
        format!("/proc/self/fd/{}", held.as_raw_fd()),
        "link".to_owned(),
    ] {
        for body in [
            format!("/bin/true < '{name}'"),
            format!("/bin/true >> '{name}'"),
            format!("is-file '{name}'"),
        ] {
            let refused = run_in(&dir, &format!("grant [net: `offline] {{ {body} }}"));
            let refused = refused.expect_err(&body).to_string();
            assert!(refused.contains("a process's memory"), "{body}: {refused}");
            run_in(&dir, &body).expect(&body);
        }
    }
    let status = "grant [net: `offline] { from-string < /proc/self/status }";
    assert!(shown(&dir, status).starts_with("Name:"));
    let own = "grant [net: `offline] { to-string mine > mem; to-string ' too' >> mem; from-string < mem }";
    assert_eq!(shown(&dir, own), "mine too");
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_utf8_cwd_stays_native_and_its_matches_can_be_relative_text() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join(OsStr::from_bytes(b"cwd\xFF[1]"));
    std::fs::create_dir(&cwd).unwrap();
    std::fs::write(cwd.join("ok.txt"), "").unwrap();
    let mut shell = ral_core::test_helper::fresh_shell();
    shell.seed_cwd(CwdPath::new(cwd).unwrap());
    let result = shell
        .run(Run::captured("glob '*.txt'", SourceOrigin::named("<test>")))
        .expect_ran()
        .into_settled()
        .unwrap();
    assert_eq!(result.to_string(), "[ok.txt]");
}

#[cfg(target_os = "linux")]
#[test]
fn a_matching_non_utf8_name_is_refused_and_a_sibling_is_harmless() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(OsStr::from_bytes(b"bad\xFFname.txt")), "x").unwrap();
    std::fs::write(tmp.path().join("ok.txt"), "x").unwrap();
    let refused = run_in(tmp.path(), "glob '*.txt'").expect_err("a name that is no text");
    assert!(refused.to_string().contains("is not UTF-8"), "{refused}");
    assert_eq!(shown(tmp.path(), "glob 'ok*'"), "[ok.txt]");
}

/// A name no string holds fails the listing: altered, it could name another file.
#[cfg(target_os = "linux")]
#[test]
fn list_dir_refuses_a_non_utf8_entry() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(OsStr::from_bytes(b"caf\xE9.txt")), "x").unwrap();
    let refused = run_in(tmp.path(), "list-dir '.'").expect_err("a name that is no text");
    let refused = refused.to_string();
    assert!(
        refused.contains(r#"caf\xE9.txt" is not UTF-8"#),
        "{refused}"
    );
}

#[test]
fn glob_spells_a_leading_dash_as_a_path() {
    let (_tmp, dir) = fixture();
    std::fs::write(dir.join("-rf"), "").unwrap();
    for pattern in ["-*", "./*f"] {
        assert_eq!(shown(&dir, &format!("glob '{pattern}'")), "[./-rf]");
    }
}
