//! `ral --capabilities a.ral[,b.ral...]` pushes the profiles as permanent
//! session peers; and what the kernel makes of a grant's exclusions, reads and
//! process budget.

use crate::common::{self, ral};
#[cfg(unix)]
use ral_core::test_helper::confinement::Confining;
use ral_core::test_helper::confinement::admitted;
#[cfg(unix)]
use ral_core::test_helper::confinement::denied;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;

/// `script` under the profiles `bodies`, a comma between their paths.
fn profiled(bodies: &[&str], script: &str) -> common::Output {
    let dir = common::Scratch::new("caps");
    let profiles = (bodies.iter().enumerate())
        .map(|(i, body)| {
            let path = dir.join(&format!("{i}.ral"));
            std::fs::write(&path, format!("return {body}\n")).unwrap();
            ral_core::path::shown(path)
        })
        .collect::<Vec<_>>()
        .join(",");
    ral(&["--capabilities", &profiles, "-c", script])
}

#[test]
fn missing_profile_file_errors_clean() {
    let out = ral(&["--capabilities", "/no/such/profile.ral", "-c", "echo never"]);
    assert_eq!((out.status, out.stdout.as_str()), (125, ""), "{out:?}");
}

/// Profiles meet: every deny survives, and an allowance one of them omits does
/// not, whichever comes first.
#[test]
fn profiles_compose_by_the_meet_of_their_layers() {
    ral_core::require_landlock!(1);
    let proof = ral_core::require_confinement!();
    let (ls, cat) = ("ls .; echo caps-ran", "cat Cargo.toml; echo caps-ran");
    let both = ["[deny: [run: [`name ls]]]", "[deny: [run: [`name cat]]]"];
    let control = profiled(&both, "echo caps-ran");
    for script in [ls, cat] {
        common::denied_by_active_grant(&proof, &control, &profiled(&both, script), "caps-ran");
    }
    let mut one_sided = [
        "[allow: [run: [`name ls, `name cat]]]",
        "[allow: [run: [`name ls]]]",
    ];
    for _ in 0..2 {
        let control = profiled(&one_sided, ls);
        admitted(&proof, &control, "caps-ran");
        common::denied_by_active_grant(&proof, &control, &profiled(&one_sided, cat), "caps-ran");
        one_sided.reverse();
    }
}

/// A profile that reads nothing refuses what only another profile runs, and
/// restricts no other's loading, wherever it stands among them.
#[test]
fn profiles_mean_the_same_in_every_order() {
    let dir = common::Scratch::new("caps-order");
    let at = dir.join("read-me");
    std::fs::write(&at, "caps-read\n").unwrap();
    let place = common::places(&[&at]);
    let runs = format!("[allow: [run: [`name cat, {place}]]]");
    let (blind, offline) = ("[allow: [read: []]]", "[deny: [net: [`any]]]");
    let script = format!("echo booted; echo !{{from-string < '{}'}}", at.display());
    for order in [
        [&*runs, blind, offline],
        [&runs, offline, blind],
        [blind, &runs, offline],
        [blind, offline, &runs],
        [offline, &runs, blind],
        [offline, blind, &runs],
    ] {
        let out = profiled(&order, &script);
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (125, "booted\n"),
            "{out:?}"
        );
        assert!(out.stderr.contains("does not allow read access"), "{out:?}");
    }
}

/// A ral confined by a ral grant reaches a granted file the way the kernel's
/// resolver does: by search on ancestors the profile admits as metadata only.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn confined_ral_walks_to_a_granted_file() {
    let proof = ral_core::require_confinement!();
    let d = common::Scratch::new("walk");
    std::fs::write(d.join("f.txt"), "walked\n").unwrap();
    let (at, bin) = (d.0.display(), common::ral_bin());
    let out = ral(&[
        "-c",
        &format!(
            "within [dir: '{at}'] {{ grant [allow: [read: [{}]]] {{ {} -c 'cat < {at}/f.txt' }} }}",
            common::places(&[&d.0, bin.parent().unwrap()]),
            bin.display()
        ),
    ]);
    admitted(&proof, &out, "walked");
}

#[cfg(target_os = "macos")]
#[test]
fn confined_ral_can_read_a_link_but_not_its_target_directory() {
    let proof = ral_core::require_confinement!();
    let d = std::fs::canonicalize(scratch_dir("walk_link")).unwrap();
    std::fs::create_dir_all(d.join("real/walked")).unwrap();
    std::fs::write(d.join("real/walked/f.txt"), "walked\n").unwrap();
    std::os::unix::fs::symlink("real", d.join("link")).unwrap();
    let leaf = d.join("link/walked").to_string_lossy().into_owned();
    let bin = common::ral_bin();
    let bin_s = bin.to_string_lossy();
    let bin_dir = bin.parent().unwrap().to_string_lossy();
    let control = ral(&[
        "-c",
        &format!(
            "within [dir: '{leaf}'] {{ grant [allow: [read: [`absolute '{leaf}', `absolute '{bin_dir}']]] {{ {bin_s} -c 'cat < {leaf}/f.txt' }} }}"
        ),
    ]);
    let listed = ral(&[
        "-c",
        &format!(
            "within [dir: '{leaf}'] {{ grant [allow: [read: [`absolute '{leaf}', `absolute '{bin_dir}']]] {{ /bin/ls {}/real }} }}",
            d.display()
        ),
    ]);
    std::fs::remove_dir_all(&d).unwrap();
    denied(&proof, &control, &listed, "walked");
    assert_ne!(listed.status, 0, "the target directory became listable");
    assert!(
        listed.stderr.contains("Operation not permitted"),
        "{}",
        listed.stderr
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = common::fresh_tmp_path(&format!("pin_{tag}"), "dir");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An ancestor of a deny keeps its name, up to and including the root of the
/// write prefix, so the denied file never reaches a name no grant denies; what
/// is inside the ancestor stays mutable.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_denys_ancestors_cannot_be_renamed_and_their_entries_stay_mutable() {
    let proof = ral_core::require_confinement!();
    let (d, elsewhere) = (common::Scratch::new("pin"), common::Scratch::new("pin_to"));
    for (dir, file) in [(".ssh", "id_rsa"), ("control", "f")] {
        std::fs::create_dir(d.join(dir)).unwrap();
        std::fs::write(d.join(dir).join(file), "SENTINEL").unwrap();
    }
    let all = common::places(&[&d.0, &elsewhere.0]);
    let child = |body: &str| {
        let body = body
            .replace("D/", &format!("{}/", d.0.display()))
            .replace("E/", &format!("{}/", elsewhere.0.display()));
        ral(&[
            "-c",
            &format!(
                "grant [allow: [read: [{all}], write: [{all}]], deny: [read: [`absolute '{}/.ssh/id_rsa']]] {{ sh -c '{body}' }}",
                d.0.display()
            ),
        ])
    };
    let control = child("mv D/control E/control && cat E/control/f");
    admitted(&proof, &control, "SENTINEL");
    for body in [
        "mv D/.ssh D/x && cat D/x/id_rsa",
        "mv D/ E/r && cat E/r/.ssh/id_rsa",
    ] {
        let out = child(body);
        denied(&proof, &control, &out, "SENTINEL");
        assert!(!out.stderr.contains("SENTINEL"), "{body}: {out:?}");
        assert!(d.join(".ssh/id_rsa").exists(), "{body} was not refused");
        for moved in [d.join("x"), elsewhere.join("r/.ssh/id_rsa")] {
            assert!(!moved.exists(), "{body} was not refused");
        }
    }
    let out = child("touch D/.ssh/new && echo made");
    admitted(&proof, &out, "made");
    assert!(d.join(".ssh/new").exists());
    let out = child("rm D/.ssh/new && echo gone");
    admitted(&proof, &out, "gone");
    assert!(!d.join(".ssh/new").exists());
}

/// A `bwrap` that the grant's programs may write, or reach a link to, is not
/// run: the system's is, and where there is no other the launch is refused.
#[cfg(target_os = "linux")]
#[test]
fn a_bwrap_the_grant_can_write_is_not_run() {
    let proof = ral_core::require_confinement!();
    let (d, elsewhere) = (
        common::Scratch::new("bwrap"),
        common::Scratch::new("bwrap_to"),
    );
    let (bin, link) = (d.join("bin"), d.join("link"));
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(&elsewhere.0, &link).unwrap();
    for dir in [&bin, &elsewhere.0] {
        std::fs::copy("/bin/true", dir.join("bwrap")).unwrap();
    }
    let here = common::places(&[&d.0]);
    // Passed over, it is still guarded: another grant may run it.
    let script = format!(
        "grant [allow: [read: [{here}], write: [{here}]]] {{ /bin/sh -c '/bin/cp /bin/false bin/other && echo ran; /bin/cp /bin/false bin/bwrap || :' }}"
    );
    let started = |path: &std::ffi::OsStr| {
        let mut cmd = common::ral_command();
        cmd.env("PATH", path)
            .current_dir(&d.0)
            .args(["-c", &script]);
        common::output(&mut cmd, "")
    };
    let host = std::env::var_os("PATH").unwrap();
    let dirs = [bin.clone(), link.clone()].into_iter();
    let both = started(&std::env::join_paths(dirs.chain(std::env::split_paths(&host))).unwrap());
    admitted(&proof, &both, "ran");
    let planted = std::fs::read(bin.join("bwrap")).unwrap();
    assert!(planted == std::fs::read("/bin/true").unwrap(), "{both:?}");
    for dir in [bin, link] {
        let alone = started(dir.as_os_str());
        denied(&proof, &both, &alone, "ran");
        let passed = ral_core::path::shown(dir.join("bwrap"));
        assert!(
            alone.status != 0 && alone.stderr.contains(&passed),
            "{alone:?}"
        );
    }
}

/// A script whose interpreter lies outside the fs reads, exec omitted, is
/// refused on both kernels (Seatbelt refuses its exec; bwrap shows nothing
/// there), and the hint names the read that admits it, never a missing
/// interpreter.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn an_unread_interpreter_is_refused_naming_the_read_it_needs() {
    let _proof = ral_core::require_confinement!();
    let d = common::Scratch::new("interp_unread");
    let (script, interp) = (d.join("work/run"), d.join("lib/sh"));
    std::fs::create_dir(d.join("lib")).unwrap();
    ral_core::test_helper::copy_program(std::path::Path::new("/bin/sh"), &interp);
    common::executable(&script, &format!("#!{}\necho ran\n", interp.display()));
    let out = ral(&[
        "-c",
        &format!(
            "grant [allow: [read: [{}]]] {{ {} }}",
            common::places(&[&d.join("work")]),
            script.display()
        ),
    ]);
    assert!(out.status != 0 && out.stdout.is_empty(), "{out:?}");
    for part in [
        "lies outside what the grant allows to be read",
        "to the grant's `allow: [read: …]`",
        &ral_core::path::shown(&interp),
    ] {
        assert!(out.stderr.contains(part), "{part}: {out:?}");
    }
    assert!(!out.stderr.contains("does not exist"), "{out:?}");
}

/// A confined command can fork; macOS also sets a hard process budget.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_confined_command_forks_and_macos_budgets_its_processes() {
    let proof = ral_core::require_confinement!();
    let d = scratch_dir("brake");
    let d_s = d.to_string_lossy().into_owned();
    let out = common::run_with_timeout(
        "brake",
        &[],
        &format!(
            "grant [allow: [read: [`absolute '{d_s}']]] {{ /bin/bash -c 'echo $(ulimit -Su) $(ulimit -Hu); \
             i=0; while [ $i -lt 50 ]; do /usr/bin/true & i=$((i+1)); done; wait; echo forked' }}"
        ),
        std::time::Duration::from_secs(30),
    )
    .expect("the confined fork run hung");
    std::fs::remove_dir_all(&d).ok();

    admitted(&proof, &out, "forked");
    #[cfg(target_os = "macos")]
    {
        let mut lines = out.stdout.lines();
        let limits: Vec<u64> = lines
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .map(process_limit)
            .collect();
        assert_eq!(lines.next(), Some("forked"), "stdout:\n{}", out.stdout);

        let free = free_limits()[0];
        assert!(
            matches!(*limits, [soft, hard] if soft == hard && soft <= free),
            "the confined limit must be one value no higher than the user's {free}: {limits:?}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn process_limit(n: &str) -> u64 {
    match n {
        "unlimited" => u64::MAX,
        _ => n.parse().expect("a process limit is numeric or unlimited"),
    }
}

/// The `(soft, hard)` process limits a `bash` child reports, run as `wrap`
/// writes the probe into a script.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn child_limits(proof: &Confining, tag: &str, wrap: impl Fn(&str) -> String) -> Vec<u64> {
    const PROBE: &str = "/bin/bash -c 'echo $(ulimit -Su) $(ulimit -Hu); echo limits-ok'";
    let out = common::run_with_timeout(tag, &[], &wrap(PROBE), std::time::Duration::from_secs(30))
        .expect("the limit probe hung");

    admitted(proof, &out, "limits-ok");
    out.stdout
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .map(process_limit)
        .collect()
}

/// The `(soft, hard)` process limits an unconfined `bash` has.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn free_limits() -> [u64; 2] {
    let ulimit = |flag: &str| -> u64 {
        let out = Command::new("/bin/bash")
            .args(["-c", &format!("ulimit {flag}")])
            .output()
            .unwrap();
        assert!(out.status.success(), "ulimit {flag} failed: {out:?}");
        process_limit(String::from_utf8(out.stdout).unwrap().trim())
    };
    [ulimit("-Su"), ulimit("-Hu")]
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const FULL_VERBS: &str = "allow: [editor: [`read, `write, `tui], shell: [`chdir, `detach]]";

/// A neutral policy launches ambient: the child keeps the user's own limits.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_neutral_policy_leaves_the_process_limits_alone() {
    let proof = ral_core::require_confinement!();
    let limits = child_limits(&proof, "brake_neutral", |probe| {
        format!("grant [{FULL_VERBS}] {{ {probe} }}")
    });
    assert_eq!(limits, free_limits(), "a neutral grant applies no budget");
}

/// Neutral layers preserve launch restrictions, including macOS's process budget.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn neutral_layers_around_a_restriction_launch_confined_and_keep_the_macos_budget() {
    let proof = ral_core::require_confinement!();
    let d = scratch_dir("brake_wrapped");
    let d_s = d.to_string_lossy().into_owned();
    let wrapped = child_limits(&proof, "brake_wrapped", |probe| {
        format!(
            "grant [{FULL_VERBS}] {{ grant [allow: [read: [`absolute '{d_s}']]] {{ \
             grant [{FULL_VERBS}] {{ {probe} }} }} }}"
        )
    });
    let verb = child_limits(&proof, "brake_verb", |probe| {
        format!("grant [allow: [shell: [`chdir]]] {{ {probe} }}")
    });
    std::fs::remove_dir_all(&d).ok();
    #[cfg(target_os = "macos")]
    {
        let free = free_limits()[0];
        for limits in [wrapped, verb] {
            assert!(
                matches!(*limits, [soft, hard] if soft == hard && soft <= free),
                "the budget must survive: {limits:?} against the user's {free}"
            );
        }
    }
    #[cfg(target_os = "linux")]
    assert_eq!(
        [wrapped.len(), verb.len()],
        [2, 2],
        "both confined probes must run"
    );
}

/// A canonical scratch directory holding `bin/good/x` and an executable
/// stash script `x` outside `bin`, which a grant body copies in after the
/// grant froze.
#[cfg(unix)]
struct ExecScratch(common::Scratch);

#[cfg(unix)]
impl ExecScratch {
    fn new(tag: &str) -> Self {
        let s = Self(common::Scratch::new(&format!("exec_spelling_{tag}")));
        common::script(&s.stash());
        common::script(&s.bin().join("good/x"));
        s
    }

    fn bin(&self) -> std::path::PathBuf {
        self.0.join("bin")
    }

    fn stash(&self) -> std::path::PathBuf {
        self.0.join("x")
    }
}

/// `body` under an exec grant allowing `<bin>` and `/bin` and denying
/// `<bin>/<deny>` (a directory if `deny` ends in `/`),
/// reading the scratch directory and writing `<bin>`, so the body may author
/// there.
#[cfg(unix)]
fn under_exec_deny(bin: &std::path::Path, deny: &str, body: &str) -> common::Output {
    let (root, b) = (bin.parent().unwrap().display(), bin.display());
    let deny = match deny.strip_suffix('/') {
        Some(dir) => format!("`dir `absolute '{b}/{dir}'"),
        None => format!("`absolute '{b}/{deny}'"),
    };
    ral(&[
        "-c",
        &format!(
            "grant [allow: [read: [`absolute '{root}'], write: [`absolute '{b}'], run: [`dir `absolute '{b}', `dir `absolute /bin, `name mkdir, `name cp]], deny: [run: [{deny}]]] {{ {body} }}"
        ),
    ])
}

/// An exec deny frozen while its name is absent holds the program a later
/// create makes under another spelling, and the refusal says why.
#[cfg(unix)]
#[test]
fn an_absent_exec_deny_holds_a_case_variant() {
    ral_core::require_landlock!(1);
    let proof = ral_core::require_confinement!();
    for (deny, made, body) in [
        (
            "Evil/",
            "`dir `absolute ",
            "/bin/mkdir B/evil; /bin/cp S B/evil/x; B/evil/x",
        ),
        ("Tool", "`absolute ", "/bin/cp S B/tool; B/tool"),
    ] {
        let scratch = ExecScratch::new("absent");
        let bin = scratch.bin();
        let under = |body: &str| {
            let body = body
                .replace("B/", &format!("{}/", bin.display()))
                .replace(" S ", &format!(" {} ", scratch.stash().display()));
            under_exec_deny(&bin, deny, &body)
        };
        let out = under(body);
        denied(&proof, &under("B/good/x"), &out, "ran");
        let said = format!(
            "is excluded by `` {made}'{}' ``, a name that some filesystem takes for the same; a deny holds under every spelling",
            bin.join(deny.trim_end_matches('/')).display()
        );
        assert!(
            out.status != 0 && out.stderr.contains(&said),
            "{said}: {out:?}"
        );
    }
}

/// Seatbelt folds an exec deny as the guard does, so a child's exec of
/// the case variant is refused and the stored sibling admitted.
#[cfg(target_os = "macos")]
#[test]
fn seatbelt_refuses_a_case_variant_of_an_absent_exec_deny() {
    ral_core::require_landlock!(1);
    let proof = ral_core::require_confinement!();
    let scratch = ExecScratch::new("seatbelt");
    let (bin, stash) = (scratch.bin(), scratch.stash());
    let b = bin.display();
    // The grant freezes `Evil` before it exists; only then does `evil/x` appear.
    let control = under_exec_deny(&bin, "Evil/", &format!("/bin/sh -c {b}/good/x"));
    let out = under_exec_deny(
        &bin,
        "Evil/",
        &format!(
            "/bin/mkdir {b}/evil; /bin/cp {} {b}/evil/x; /bin/sh -c {b}/evil/x",
            stash.display()
        ),
    );

    denied(&proof, &control, &out, "ran");
    assert!(
        bin.join("evil/x").is_file(),
        "the denied executable must have been created: {out:?}"
    );
}

/// An allow beneath a deny never reaches the OS backend, so a child is
/// refused what the guard refuses: a deny outranks an allow at any depth.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn an_allow_beneath_a_deny_never_reaches_the_backend() {
    let proof = ral_core::require_confinement!();

    let d = common::Scratch::new("caps_beneath");
    let (beneath, beside) = (d.join("Secrets/sub/f"), d.join("other/f"));
    for (file, text) in [(&beneath, "beneath"), (&beside, "beneath")] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let allows = common::places(&[&d.0, &d.join("Secrets/sub")]);
    let cat = |file: &std::path::Path| {
        common::run(
            "caps_beneath",
            &format!(
                "grant [allow: [read: [{allows}], write: [{allows}]], deny: [read: [`absolute '{}']]] \
                 {{ sh -c 'cat {}' }}",
                d.join("Secrets").display(),
                file.display()
            ),
        )
    };

    let control = cat(&beside);
    admitted(&proof, &control, "beneath");
    let out = cat(&beneath);
    denied(&proof, &control, &out, "beneath");
}
