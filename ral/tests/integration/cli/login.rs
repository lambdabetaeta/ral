//! A login shell (`-l`) sources the profile into the environment it runs in.

#![cfg(unix)]

use crate::common::pty::PtySession;
use crate::common::{Output, output, plugins_ral, ral_command, rc_home, repl_printed};
use ral_core::test_helper::rc_source;
use std::time::Duration;

fn login(profile: &str, flags: &[&str], input: &str) -> Output {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".profile"), profile).unwrap();
    output(
        ral_command()
            .args(["-l", "-i", "--editor", "minimal"])
            .args(flags)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("RAL_DROP_ME", "x")
            // A name that std refuses to unset, and that `sh` may drop.
            .env("=x", "y")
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

/// A Ctrl-C ends the startup file that hangs, and what came before it stands.
/// The session ends with a `--capabilities` profile, which it would otherwise
/// run without, and with a SIGTERM.
#[test]
fn a_signal_in_a_hung_startup_file_ends_what_it_should() {
    const WAIT: Duration = Duration::from_secs(20);
    const HANG: &str = "echo hanging\n^sleep 60\n";
    const PROMPT: [(&str, &str); 1] = [("prompt", "`set { return 'mine> ' }")];
    let (rc, hung_rc) = (rc_source(&PROMPT), HANG.to_owned() + &rc_source(&PROMPT));
    let (plugins, hung_plugins) = (
        "return [plugins: []]",
        &*format!("{HANG}return [plugins: []]"),
    );
    let interrupt = |session: &mut PtySession| session.send("\x03");
    let terminate = |session: &mut PtySession| session.signal(libc::SIGTERM);
    for (rc, plugins, profile, strike, prompt, status) in [
        (
            &hung_rc,
            plugins,
            false,
            interrupt as fn(&mut _),
            Some("\u{276f} "),
            0,
        ),
        (&rc, hung_plugins, false, interrupt, Some("mine> "), 0),
        (&rc, plugins, true, interrupt, None, 130),
        (&hung_rc, plugins, false, terminate, None, 143),
    ] {
        let (dir, env) = rc_home(rc);
        plugins_ral(&env[0].1, plugins);
        let mut ral = ral_command();
        ral.args(["-l", "--editor", "minimal"]).envs(env);
        if profile {
            let path = dir.path().join("profile.ral");
            // Its status is no stop, and must not pass for a refused profile.
            let trap = r#"^sh -c 'trap "exit 1" INT; echo hanging; while :; do sleep 0.05; done'"#;
            std::fs::write(&path, format!("{trap}\nreturn [allow: [shell: []]]")).unwrap();
            ral.arg("--capabilities").arg(path);
        }
        let mut session = PtySession::spawn_command(ral);
        assert!(
            session.wait_until(WAIT, |text| text.contains("hanging")),
            "{}",
            session.text()
        );
        strike(&mut session);
        if let Some(prompt) = prompt {
            let prompted = session.wait_until(WAIT, |text| text.contains(prompt));
            assert!(prompted, "no {prompt:?}: {}", session.text());
            assert!(
                session.text().contains("sourcing stopped"),
                "{}",
                session.text()
            );
            session.send_line("exit");
        }
        assert_eq!(
            session.wait_for_exit(WAIT).code(),
            Some(status),
            "{}",
            session.text()
        );
    }
}
