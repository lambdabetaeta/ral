//! Failure hints for commands that ran under the OS sandbox, and for scripts
//! whose interpreter the launch projection withholds.

use crate::authority::remedy::{self, FsList};
#[cfg(not(target_os = "macos"))]
use crate::fact::Failure;
use crate::process::{Group, Spawned};
#[cfg(unix)]
use crate::syntax::quote::quote_word;
use crate::text::code;

#[cfg(target_os = "macos")]
mod macos;

/// What a confined command's failure is explained from, taken at its spawn.
pub(crate) struct Denials {
    /// macOS: the program's pid, which Seatbelt's records name.
    #[cfg(target_os = "macos")]
    pid: u32,
    /// macOS: read immediately before the spawn, where the log read begins.
    #[cfg(target_os = "macos")]
    since: std::time::Instant,
}

impl Denials {
    pub(crate) fn begin() -> impl FnOnce(&Spawned<Group>) -> Self {
        #[cfg(target_os = "macos")]
        {
            let since = std::time::Instant::now();
            move |spawned| Self {
                pid: spawned.child.program(),
                since,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            |_| Self {}
        }
    }

    #[cfg(all(target_os = "macos", test))]
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    #[cfg(seccomp)]
    pub(crate) fn hint(&self, failure: &Failure) -> Option<String> {
        let Self {} = self;
        const SIGSYS_STATUS: i32 = 128 + libc::SIGSYS;
        let lead = match *failure {
            Failure::Signaled(libc::SIGSYS) => format_args!("it was killed by SIGSYS."),
            Failure::Exited(SIGSYS_STATUS) => format_args!(
                "exit status {SIGSYS_STATUS} may be a shell reporting a child killed by SIGSYS; \
                 an ordinary program can also exit {SIGSYS_STATUS}."
            ),
            _ => return None,
        };
        let lines = super::linux::seccomp::killed()
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!(
            "{lead} Every confined program runs under ral's seccomp deny-set, which kills any \
             call through a syscall ABI other than the host's own (x32, or 32-bit) and a call to \
             any of the following, and no grant admits one:\n{lines}\nA SIGSYS can also come from \
             the program's own seccomp filter, or from a signal another process sent."
        ))
    }

    #[cfg(all(target_os = "linux", not(seccomp)))]
    pub(crate) fn hint(&self, _: &Failure) -> Option<String> {
        let Self {} = self;
        None
    }

    /// Windows denial hints use the exit code; it carries no path.
    #[cfg(windows)]
    pub(crate) fn hint(&self, failure: &Failure) -> Option<String> {
        let Self {} = self;
        if !matches!(*failure, Failure::Exited(code) if plausible_access_denied_exit(code)) {
            return None;
        }
        Some(format!(
            "the command failed while an OS sandbox (AppContainer) was active. On Windows a blocked \
             filesystem access surfaces only as an access-denied error on the command, with no kernel \
             log naming the path, so the exact path cannot be shown here. If the command needs a file \
             or directory the active grant does not allow to be read or written, {}. {} {} A \
             `` deny: [net: [`any]] `` grant likewise withholds the network capability, so a command that \
             needs a socket will fail the same way.",
            remedy::add_to_fs("it", FsList::Either),
            written_as("grant [ allow: [read: [`absolute …]] ] { … }"),
            if_excluded(),
        ))
    }
}

/// The hint for a script whose `execve` a sandbox under `projection` refused:
/// what withholds its `interpreter`.  An exclusion on either axis first, as
/// no allowance reopens it; then a missing exec allowance, whose remedy also
/// reads it; then a missing read, which bwrap shows as absence.  `None` where
/// nothing withholds it, or it is not absolute.
#[cfg(unix)]
pub(crate) fn interpreter_hint(
    projection: &super::SandboxProjection,
    interpreter: &std::path::Path,
) -> Option<String> {
    use crate::authority::policy::{Subject, Withheld};
    use crate::path::{LeafMode, LexicalPath, walk};
    let interpreter = LexicalPath::absolute(interpreter)?;
    let walked = walk(&interpreter, LeafMode::Follow).ok()?;
    let trace = walked.trace();
    trace.kind()?;
    let at = crate::path::Subject::Access(trace);
    let exec = match &projection.exec {
        super::ExecProjection::Restricted(rules) => rules.withheld(Subject::Program(at)),
        super::ExecProjection::Unrestricted => None,
    };
    let read = projection
        .fs
        .lists()
        .and_then(|lists| lists.read_withheld(at));
    let shown = quote_word(&crate::path::shown(interpreter.as_path())).into_owned();
    let excluded = |by: String| {
        format!(
            "its interpreter {shown} is excluded by {by}: {}",
            remedy::remove_the_exclusion()
        )
    };
    match (exec, read) {
        (Some(Withheld::Excluded { scope, .. }), _) => Some(excluded(code(&scope.to_string()))),
        (_, Some(Withheld::Excluded { scope, .. })) => Some(excluded(format!(
            "`deny: [read: …]` of {}",
            code(&scope.to_string())
        ))),
        (Some(Withheld::MissingAllowance), _) => Some(format!(
            "its interpreter {shown} is not admitted by the grant: allowing a script does \
             not allow the interpreter its `#!` line names, which runs as a program of its \
             own; {}. {}",
            remedy::add_to_exec(),
            written_as(&format!(
                "grant [ allow: [run: [`absolute {shown}]] ] {{ … }}"
            )),
        )),
        (None, Some(Withheld::MissingAllowance)) => Some(format!(
            "its interpreter {shown} lies outside what the grant allows to be read, and a confined \
             command cannot start what it cannot read: {}. {}",
            remedy::add_to_fs("it (or a parent directory)", FsList::Read),
            written_as(&format!(
                "grant [ allow: [read: [`absolute {shown}]] ] {{ … }}"
            )),
        )),
        (None, None) => None,
    }
}

/// Exit codes an `AppContainer` denial plausibly produces: the raw Win32
/// `ERROR_ACCESS_DENIED`, which a child that does not translate its own Win32
/// failures surfaces verbatim, and the NTSTATUS `STATUS_ACCESS_DENIED`, which
/// the loader exits with when a denied read kills the process before its own
/// code runs.  The gate stands in for the denial line macOS gets: without it, a
/// `diff` reporting a difference would have the sandbox blamed.
#[cfg(windows)]
fn plausible_access_denied_exit(code: i32) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const STATUS_ACCESS_DENIED: i32 = 0xC000_0022_u32.cast_signed();
    code == ERROR_ACCESS_DENIED || code == STATUS_ACCESS_DENIED
}

/// Where a widening is written: `block` is the ral `grant` that makes it.
fn written_as(block: &str) -> String {
    format!(
        "Widen the grant where the host configures its ceiling (in ral, the {} block).",
        code(block)
    )
}

/// The caveat on an allowance the denial cannot tell is excluded.
#[cfg(windows)]
fn if_excluded() -> String {
    format!(
        "If an exclusion covers it, {}.",
        remedy::remove_the_exclusion()
    )
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    /// A projection reading `read` and excluding `deny`, under `exec`.
    #[cfg(unix)]
    fn confining(
        read: &[&std::path::Path],
        deny: &[&std::path::Path],
        exec: super::super::ExecProjection,
    ) -> super::super::SandboxProjection {
        use crate::authority::policy::{FsAllow, FsOp, GrantPath};
        use crate::authority::sandbox::{FsLists, FsProjection, SandboxProjection};
        use crate::path::{Excluded, GrantSpelling, Trace};
        let spelling =
            |p: &&std::path::Path| GrantSpelling::from_surface(crate::path::utf8(p).unwrap());
        let read = read.iter().map(spelling).map(GrantPath::<Trace>::walk);
        let deny = deny.iter().map(spelling).map(GrantPath::<Excluded>::walk);
        SandboxProjection {
            fs: FsProjection::Restricted(FsLists {
                read: read.map(|p| FsAllow::Prefix(p.unwrap())).collect(),
                deny: deny.map(|p| (FsOp::Read, p.unwrap())).collect(),
                ..FsLists::default()
            }),
            exec,
            ..SandboxProjection::default()
        }
    }

    /// An interpreter outside the read set, exec unrestricted, is named with
    /// the read that admits it: bwrap shows it as absent, Seatbelt refuses
    /// its exec, and neither says why.
    #[cfg(unix)]
    #[test]
    fn an_unread_interpreter_is_named_with_the_read_it_needs() {
        use super::super::ExecProjection::Unrestricted;
        let tmp = tempfile::tempdir().unwrap();
        let tree = crate::test_helper::Tree::lay(tmp.path(), &["/work/run", "/lib/sh"]);
        let (work, lib, interp) = (tree.path("/work"), tree.path("/lib"), tree.path("/lib/sh"));
        let shown = quote_word(&crate::path::shown(&interp)).into_owned();
        let unread = confining(&[&work], &[], Unrestricted);
        assert_eq!(
            interpreter_hint(&unread, &interp),
            Some(format!(
                "its interpreter {shown} lies outside what the grant allows to be read, and a confined \
                 command cannot start what it cannot read: add it (or a parent directory) to \
                 the grant's `allow: [read: …]`. Widen the grant where the host configures its ceiling \
                 (in ral, the `` grant [ allow: [read: [`absolute {shown}]] ] {{ … }} `` block)."
            ))
        );
        assert_eq!(
            interpreter_hint(&confining(&[&work, &lib], &[], Unrestricted), &interp),
            None
        );
    }

    /// An exclusion on either axis is named before any missing allowance, and
    /// a missing exec allowance before a missing read, which it would supply.
    #[cfg(unix)]
    #[test]
    fn the_interpreter_hint_names_an_exclusion_then_exec_then_read() {
        use super::super::ExecProjection::Restricted;
        let tmp = tempfile::tempdir().unwrap();
        let tree = crate::test_helper::Tree::lay(tmp.path(), &["/work/run", "/lib/sh"]);
        let (work, lib, interp) = (tree.path("/work"), tree.path("/lib"), tree.path("/lib/sh"));
        let nothing = || Restricted(crate::authority::policy::ExecRules::default().for_kernel());
        let unadmitted = interpreter_hint(&confining(&[&work], &[], nothing()), &interp);
        let unadmitted = unadmitted.expect("exec withholds it");
        assert!(
            unadmitted.contains("is not admitted by the grant")
                && unadmitted.contains(remedy::add_to_exec()),
            "{unadmitted}"
        );
        let excluded = interpreter_hint(&confining(&[&work, &lib], &[&interp], nothing()), &interp);
        let excluded = excluded.expect("fs excludes it");
        let deny = code(&crate::path::shown(&interp));
        assert!(
            excluded.contains(&format!("is excluded by `deny: [read: …]` of {deny}"))
                && excluded.ends_with(remedy::remove_the_exclusion()),
            "{excluded}"
        );
    }

    #[cfg(seccomp)]
    #[test]
    fn a_sigsys_end_names_every_call_the_deny_set_kills() {
        let denials = Denials {};
        for (failure, lead) in [
            (Failure::Signaled(libc::SIGSYS), "it was killed by SIGSYS."),
            (
                Failure::Exited(159),
                "exit status 159 may be a shell reporting a child killed by SIGSYS; \
                 an ordinary program can also exit 159.",
            ),
        ] {
            let hint = denials.hint(&failure).expect("a SIGSYS hint");
            assert!(hint.starts_with(lead), "{hint}");
            assert!(
                hint.contains("syscall ABI other than the host's own"),
                "{hint}"
            );
            assert!(hint.contains("`ptrace`"), "{hint}");
            assert!(
                hint.contains(
                    "the program's own seccomp filter, or from a signal another process sent"
                ),
                "{hint}"
            );
            for line in super::super::linux::seccomp::killed() {
                assert!(hint.lines().any(|shown| shown == line), "{line}");
            }
        }
        for failure in [
            Failure::Exited(1),
            Failure::Signaled(libc::SIGKILL),
            Failure::Exited(137),
        ] {
            assert!(denials.hint(&failure).is_none(), "{failure:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_denial_hint_reads_the_raw_exit_code() {
        let denials = Denials {};
        let hint = denials.hint(&Failure::Exited(0xC000_0022_u32.cast_signed()));
        assert!(hint.is_some_and(|h| !h.contains("`offline`")));
        assert!(denials.hint(&Failure::Signaled(5)).is_none());
        assert!(denials.hint(&Failure::Exited(1)).is_none());
    }
}
