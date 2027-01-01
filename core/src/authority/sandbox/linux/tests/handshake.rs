use super::*;
use crate::process::{Group, SessionScope, Spawned, StdioSpec};
use std::io::{BufRead, Read};
use std::sync::mpsc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

/// `sh -c script` under real bwrap, its stdin and stderr null.
fn confined_sh(
    env: &Wrapper<'_>,
    policy: &SandboxProjection,
    script: &str,
    ownership: Ownership,
    stdout: impl Into<std::os::fd::OwnedFd>,
) -> crate::process::launch::WrappedLaunch {
    let mut launch = wrapped(
        env,
        policy,
        &ProgramImage::of(&sh()),
        &["-c".into(), script.into()],
        None,
        ownership,
        environment(),
    )
    .expect("the launch builds");
    launch
        .launch_mut()
        .stdin(StdioSpec::Null)
        .stdout(StdioSpec::from_owned(stdout))
        .stderr(StdioSpec::Null);
    launch
}

/// The refusal a kept confined launch meets on a kernel whose pidfds cannot
/// signal a process group names the floor, the feature and the kernel's word.
#[test]
fn the_kernel_floor_refusal_names_the_floor_the_feature_and_the_refusal() {
    let refused = std::io::Error::from_raw_os_error(libc::EINVAL);
    let why = crate::authority::sandbox::launch::kernel_floor(
        crate::fact::KernelFeatureFailure::GroupPidfd(crate::fact::OsFailure::from(&refused)),
    )
    .to_string();
    for part in [
        "Linux 6.9 or later",
        "PIDFD_SIGNAL_PROCESS_GROUP",
        &refused.to_string(),
    ] {
        assert!(why.contains(part), "{part:?} missing: {why}");
    }
}

/// A kept launch lands on the group its trampoline handed over, and a kill
/// through that handle reaches every payload process while sparing bwrap's
/// monitor, which then reports its child's death by `SIGKILL` as `128 + 9`.
#[test]
fn a_kept_wrapper_lands_its_payloads_group_and_a_kill_through_it_reaches_the_payload() {
    let policy = unrestricted();
    let Some(env) = live_wrapper() else {
        return;
    };
    let (says, stdout) = crate::process::cloexec_pipe().expect("a pipe");
    let launch = confined_sh(
        &env,
        &policy,
        "echo READY; exec sleep 30",
        Ownership::Kept,
        stdout,
    );
    let mut says = std::io::BufReader::new(says);
    let Spawned {
        mut child, group, ..
    } = launch
        .spawn(&SessionScope::default().child())
        .expect("spawn the confined sh");
    let Group::Wrapped(payload) = group else {
        panic!("a kept wrapper lands on its payload's group: {group:?}");
    };
    let (said, hear) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = says.read_line(&mut line);
        let _ = said.send(line);
        let _ = says.read_to_end(&mut Vec::new());
        let _ = said.send(String::new());
    });
    assert_eq!(
        hear.recv_timeout(WAIT).expect("the payload must start"),
        "READY\n"
    );
    payload.kill();
    hear.recv_timeout(WAIT)
        .expect("the kill must end every holder of the payload's stdout");
    let (ended, end) = mpsc::channel();
    std::thread::spawn(move || ended.send(child.reap()));
    let status = end
        .recv_timeout(WAIT)
        .expect("bwrap's monitor ends with its payload")
        .expect("reap bwrap");
    assert_eq!(
        status.code(),
        Some(128 + libc::SIGKILL),
        "the monitor must outlive the kill and report its child's: {status:?}"
    );
}

/// A member the payload's leader leaves behind outlives the leader's reap by
/// bwrap's monitor, and a kill through the handle still reaches it. Under
/// `--unshare-pid` the case is empty: bwrap's init leads the group, and its
/// death ends the namespace.
#[test]
fn a_kill_through_the_payload_group_reaches_a_member_left_after_its_leaders_reap() {
    let policy = unrestricted();
    let Some(mut env) = live_wrapper() else {
        return;
    };
    env.host.private_pids = false;
    let (mut ours, theirs) =
        crate::test_helper::terminal::checkpoints().expect("a checkpoint socket");
    // An asynchronous list's stdin is `/dev/null`: the member talks on stdout.
    let launch = confined_sh(
        &env,
        &policy,
        "{ printf M; read -r _ <&1; printf A; read -r _ <&1; } &",
        Ownership::Kept,
        theirs,
    );
    let Spawned {
        mut child, group, ..
    } = launch
        .spawn(&SessionScope::default().child())
        .expect("spawn the confined sh");
    let Group::Wrapped(payload) = group else {
        panic!("a kept wrapper lands on its payload's group: {group:?}");
    };
    ours.expect(b'M').expect("the member must start");
    let (ended, end) = mpsc::channel();
    std::thread::spawn(move || ended.send(child.reap()));
    let status = end
        .recv_timeout(WAIT)
        .expect("bwrap's monitor ends with its leader")
        .expect("reap bwrap");
    assert!(status.success(), "{status:?}");
    ours.release_line().expect("the member is cued");
    ours.expect(b'A')
        .expect("the member must outlive its leader's reap");
    payload.kill();
    // The member's stdout is still open here: only the kill ends it.
    ours.ended().expect("the kill must end the member");
}

/// What a confined command leaves in its group ends with it, and holds up no
/// pipe, where no private pid namespace would end it.
#[test]
fn what_a_confined_command_left_in_its_group_ends_with_it() {
    let policy = unrestricted();
    let Some(mut env) = live_wrapper() else {
        return;
    };
    env.host.private_pids = false;
    let (mut ours, theirs) =
        crate::test_helper::terminal::checkpoints().expect("a checkpoint socket");
    let script = "{ printf M; exec sleep 30; } & read -r _ <&1";
    let shell = crate::test_helper::core_shell();
    let spawned = confined_sh(&env, &policy, script, Ownership::Kept, theirs)
        .spawn(&shell.dynamic.control.scope)
        .expect("spawn the confined sh");
    ours.expect(b'M').expect("the leftover must start");
    ours.release_line().expect("the command is cued");
    let settled = crate::shell::exec::pipeline::collect_spawned(spawned, &shell);
    assert!(settled.is_ok(), "{settled:?}");
    ours.ended()
        .expect("the leftover must end with its command");
}

/// A detached launch must omit the group handoff; a group record rejects it.
#[test]
fn a_detached_wrapper_performs_no_handshake() {
    let policy = unrestricted();
    let Some(env) = live_wrapper() else {
        return;
    };
    let (says, stdout) = crate::process::cloexec_pipe().expect("a pipe");
    let launch = confined_sh(
        &env,
        &policy,
        "echo DETACHED",
        Ownership::Surrendered,
        stdout,
    );
    let mut says = std::io::BufReader::new(says);
    launch
        .spawn_detached(&SessionScope::default().child())
        .expect("a detached envelope starts without a handshake");
    let (said, hear) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = says.read_line(&mut line);
        let _ = said.send(line);
    });
    assert_eq!(
        hear.recv_timeout(WAIT).expect("the survivor must run"),
        "DETACHED\n"
    );
}
