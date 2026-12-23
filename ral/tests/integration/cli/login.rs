//! A login shell (`-l`) sources the profile into the environment it runs in.

#![cfg(unix)]

use crate::common::{Output, output, ral_command, repl_printed};

fn login(profile: &str, flags: &[&str], input: &str) -> Output {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".profile"), profile).unwrap();
    output(
        ral_command()
            .args(["-l", "-i", "--surface", "minimal"])
            .args(flags)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("RAL_DROP_ME", "x")
            .env("SHLVL", "7")
            .env_remove("RAL_LOGIN_PROBE"),
        input,
    )
}

#[test]
fn login_adopts_new_changed_and_removed_variables() {
    let out = login(
        "export RAL_LOGIN_PROBE=from-profile RAL_GIVEN=$PATH PATH=/ral-probe/bin:$PATH SHLVL=9\n\
         unset RAL_DROP_ME\n",
        &[],
        "echo !{env}[RAL_LOGIN_PROBE] $[!{env}[PATH] == \"/ral-probe/bin:!{env}[RAL_GIVEN]\"] \
         !{env}[SHLVL] !{has !{env} RAL_DROP_ME}\n",
    );
    assert_eq!(out.status, 0, "{out:?}");
    // The profile's own shell does not count.
    let line = "from-profile true 8 false";
    assert!(repl_printed(&out, line), "{out:?}");
}

#[test]
fn failed_profile_warns_and_keeps_the_session() {
    let out = login("export RAL_LOGIN_PROBE=x\nexit 3\n", &[], "echo ok\n");
    assert_eq!(out.status, 0, "{out:?}");
    assert!(repl_printed(&out, "ok"), "{out:?}");
    assert!(
        out.stderr.contains("was not adopted") && out.stderr.contains("status 3"),
        "{out:?}"
    );
}

#[test]
fn norc_skips_login_adoption() {
    let out = login(
        "export RAL_LOGIN_PROBE=x\n",
        &["--norc"],
        "echo !{has !{env} RAL_LOGIN_PROBE}\n",
    );
    assert!(repl_printed(&out, "false"), "{out:?}");
}

/// The job is not waited for, though it holds what the profile's shell held.
#[test]
fn background_profile_job_cannot_hold_the_report_open() {
    let out = login(
        "sleep 30 > /dev/null 2>&1 &\necho $! > ~/job\n",
        &[],
        "echo reached-prompt\n^kill !{from-line < ~/job}\n",
    );
    assert_eq!(out.status, 0, "{out:?}");
    assert!(repl_printed(&out, "reached-prompt"), "{out:?}");
}
