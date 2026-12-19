use super::*;
use crate::authority::sandbox::Denials;
use crate::fact::Failure;

// The filter must apply even with unrestricted exec.

fn on_path(tool: &str) -> bool {
    let path = std::env::var("PATH").unwrap_or_default();
    crate::path::locate(tool, Some(&path), None).is_some()
}

/// Check `128 + SIGSYS` to distinguish a seccomp kill from a capability
/// refusal. Requires `mount`.
#[test]
fn a_mount_inside_the_wrapper_is_killed() {
    if !on_path("mount") {
        eprintln!("skipping: no `mount` on this host's PATH");
        return;
    }
    let policy = exec_policy(ExecProjection::Unrestricted);
    let Some(env) = live_wrapper(&policy) else {
        return;
    };
    let out = run_confined(
        &env,
        &policy,
        "mount -t tmpfs none /tmp 2>/dev/null; echo RC=$?",
    )
    .expect("spawn bwrap");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        field(&stdout, "RC="),
        Some("159"),
        "mount inside the envelope must be killed with SIGSYS, not merely denied: {stdout}"
    );
}

/// A user namespace is refused with `EPERM`, not killed: `unshare`'s own
/// self-check must print "Operation not permitted", and the exit must be
/// neither a clean `0` nor a `159` SIGSYS. Requires `unshare` (util-linux).
#[test]
fn a_user_namespace_is_refused_not_killed() {
    if !on_path("unshare") {
        eprintln!("skipping: no `unshare` on this host's PATH");
        return;
    }
    let policy = exec_policy(ExecProjection::Unrestricted);
    let Some(env) = live_wrapper(&policy) else {
        return;
    };
    let out = run_confined(&env, &policy, "unshare -U true 2>&1; echo RC=$?").expect("spawn bwrap");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Operation not permitted"),
        "unshare -U must fail with EPERM, worded by unshare itself: {stdout}"
    );
    let rc = field(&stdout, "RC=");
    assert!(
        rc.is_some_and(|rc| rc != "0" && rc != "159"),
        "a user namespace must be refused, neither allowed nor killed: {stdout}"
    );
}

/// A confined `sh -c` whose program the deny-set kills gets a SIGSYS hint.
/// Requires `mount`.
#[test]
fn a_confined_program_killed_by_the_deny_set_is_hinted() {
    use crate::shell::exec::command::Started;
    use crate::shell::runtime::Break;

    if !on_path("mount") {
        eprintln!("skipping: no `mount` on this host's PATH");
        return;
    }
    if live_wrapper(&exec_policy(ExecProjection::Unrestricted)).is_none() {
        return;
    }
    let settled = start_granted("exec mount -t tmpfs none /tmp", Started::collect);
    let Err(Break::Error(error)) = settled else {
        panic!("a program the deny-set kills is the command's error: {settled:?}");
    };
    assert_eq!(
        error.reason.failure(),
        Some(&Failure::Signaled(libc::SIGSYS)),
        "{error:?}"
    );
    let hint = error.hints().first().expect("a SIGSYS hint");
    assert!(hint.contains("seccomp deny-set"), "{hint}");
}

/// The status the shell reports for a killed `ptrace` gets a hint naming it.
/// Requires `strace`.
#[test]
fn a_confined_ptrace_is_killed_and_named() {
    if !on_path("strace") {
        eprintln!("skipping: no `strace` on this host's PATH");
        return;
    }
    let policy = exec_policy(ExecProjection::Unrestricted);
    let Some(env) = live_wrapper(&policy) else {
        return;
    };
    let out = run_confined(
        &env,
        &policy,
        "strace -o /dev/null true 2>/dev/null; echo RC=$?",
    )
    .expect("spawn bwrap");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let code = field(&stdout, "RC=")
        .and_then(|code| code.parse().ok())
        .expect("the shell reports its child's status");
    assert_eq!(
        code, 159,
        "a confined ptrace must be killed with SIGSYS: {stdout}"
    );
    let denials = Denials {};
    let hint = denials
        .hint(&Failure::Exited(code))
        .expect("a hint for the shell-reported status");
    assert!(hint.contains("`ptrace`"), "{hint}");
}
