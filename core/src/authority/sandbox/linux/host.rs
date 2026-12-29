//! Probe the pinned bwrap's available isolation features. A container that
//! masks `/proc` can prevent fresh procfs and devpts mounts. Report unavailable
//! isolation; its absence does not reject a grant.

use super::Bwrap;
use super::landlock::Landlock;
use crate::Role;
use crate::authority::sandbox::reexec::Pinned;
use crate::authority::sandbox::warrant::FdPlan;
use crate::fact::{
    BwrapProbeFailure, LaunchFailure, NativeStatus, OsFailure, ParcelRole, PrepareCause,
    PrepareFailure, PrepareStep, UnavailableFailure,
};
use crate::path::RealPath;
use crate::site::{Silent, site};
use std::os::fd::AsFd;
use std::process::Stdio;

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts, each its own probe"
)]
pub(crate) struct SandboxFeatures {
    /// `--unshare-pid` with a fresh `/proc` mounts.
    pub(crate) private_pids: bool,
    /// `--dev /dev` mounts; otherwise [`super::render_dev`] stands in.
    pub(crate) virtual_dev: bool,
    /// `--unshare-cgroup` builds, so the cgroup tree is re-rooted on ral's
    /// own; otherwise the payload sees the host's.
    pub(crate) private_cgroup: bool,
    /// Result of the kernel's Landlock version probe.
    pub(crate) landlock: Landlock,
}

impl SandboxFeatures {
    /// Probe the features `bwrap` supports on this host.
    ///
    /// # Errors
    /// No envelope at all, or no answer: neither is kept, so the next launch
    /// asks again.
    pub(super) fn of(
        (pin, known): &Bwrap,
        trampoline: &Pinned,
    ) -> Result<Self, UnavailableFailure> {
        if let Some(features) = known.get() {
            return Ok(features.clone());
        }
        let probed = Self::probe(pin, trampoline).map_err(|cause| {
            let binary = crate::path::shown(pin.arg0());
            UnavailableFailure::BwrapProbe { binary, cause }
        })?;
        Ok(known.get_or_init(|| probed).clone())
    }

    fn probe(bwrap: &Pinned, trampoline: &Pinned) -> Result<Self, BwrapProbeFailure> {
        binds_by_fd(bwrap, trampoline)?;
        let builds =
            |pieces: &[&str]| built(bwrap_builds(bwrap, trampoline, pieces, FdPlan::default()));
        Ok(Self {
            private_pids: builds(&["--unshare-pid", "--proc", "/proc"])?,
            virtual_dev: builds(&["--dev", "/dev"])?,
            private_cgroup: builds(&["--unshare-cgroup"])?,
            landlock: Landlock::probe(),
        })
    }
}

/// Whether a probe built what it asked for.
///
/// # Errors
/// Anything but bwrap's own refusal, an exit with 1: a signal, in the sandbox
/// or out of it, or a want of processes, memory, descriptors or namespaces,
/// which only its words tell, says nothing of the host.
fn built(probe: Result<(), BwrapProbeFailure>) -> Result<bool, BwrapProbeFailure> {
    const WANT: [&str; 4] = [
        "temporarily unavailable",
        "memory",
        "open files",
        "No space left",
    ];
    let wanting = |said: &String| WANT.iter().any(|word| said.contains(word));
    match probe {
        Ok(()) => Ok(true),
        Err(BwrapProbeFailure::Exited {
            status: NativeStatus::Exited(1),
            stderr,
        }) if !stderr.as_ref().is_some_and(wanting) => Ok(false),
        Err(why) => Err(why),
    }
}

/// Check a bare sandbox first, then require a descriptor bind (`--ro-bind-fd`,
/// bwrap 0.8.0) to succeed at a directory and fail at a symlink to that
/// directory (bwrap 0.10.0).
fn binds_by_fd(bwrap: &Pinned, trampoline: &Pinned) -> Result<(), BwrapProbeFailure> {
    bwrap_builds(bwrap, trampoline, &[], FdPlan::default())?;
    let root = super::mount_plan::open_dir_nofollow(&RealPath::universal())
        .map_err(BwrapProbeFailure::RootOpen)?
        .ok_or(BwrapProbeFailure::RootAbsent)?;
    let mount_root_at = |dest: &str| {
        let mut fds = FdPlan::default();
        let at = fds
            .lend(root.as_fd(), ParcelRole::Bind("/".into()))
            .map_err(BwrapProbeFailure::Lend)?
            .to_string();
        let pieces = [
            "--tmpfs",
            "/tmp",
            "--dir",
            "/tmp/real",
            "--symlink",
            "real",
            "/tmp/link",
            "--ro-bind-fd",
            &at,
            dest,
        ];
        bwrap_builds(bwrap, trampoline, &pieces, fds)
    };
    mount_root_at("/tmp/real")?;
    if built(mount_root_at("/tmp/link"))? {
        return Err(BwrapProbeFailure::RedirectedDestinationAccepted);
    }
    Ok(())
}

/// Probe bwrap with `pieces`, running the pinned trampoline as an anchor.
fn bwrap_builds(
    bwrap: &Pinned,
    trampoline: &Pinned,
    pieces: &[&str],
    mut fds: FdPlan,
) -> Result<(), BwrapProbeFailure> {
    let at = fds
        .lend(trampoline.fd(), ParcelRole::Trampoline)
        .map_err(BwrapProbeFailure::Lend)?;
    let mut cmd = bwrap.command();
    cmd.env_clear()
        .args(["--ro-bind", "/", "/"])
        .args(pieces)
        .arg("--")
        .arg(crate::path::proc_fd_path(at.fd()))
        .arg(Role::PipelineAnchor.flag())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut evidence = crate::process::launch::setup::Evidence::new()
        .map_err(|error| probe_preparation(&error))?;
    fds.install(&mut cmd, &mut evidence);
    let out = site!(Silent::BwrapHostProbe, &mut cmd => output())
        .map_err(|error| probe_spawn_error(&error, evidence))?;
    if out.status.success() {
        return Ok(());
    }
    use std::os::unix::process::ExitStatusExt;
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Err(BwrapProbeFailure::Exited {
        status: match out.status.code() {
            Some(code) => NativeStatus::Exited(code),
            None => {
                NativeStatus::Signaled(out.status.signal().expect("an exited child has a status"))
            }
        },
        stderr: (!stderr.is_empty()).then_some(stderr),
    })
}

fn probe_preparation(error: &std::io::Error) -> BwrapProbeFailure {
    BwrapProbeFailure::Prepare(PrepareFailure {
        step: PrepareStep::ReadinessMark,
        cause: PrepareCause::Io(Box::new(crate::io::failure(error))),
    })
}

fn probe_spawn_error(
    error: &std::io::Error,
    evidence: crate::process::launch::setup::Evidence,
) -> BwrapProbeFailure {
    match evidence.reported_failure() {
        Some(LaunchFailure::Parcel(failure)) => BwrapProbeFailure::Lend(failure),
        None => BwrapProbeFailure::Spawn(OsFailure::from(error)),
        Some(_) => unreachable!("the probe registers only descriptor checks"),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::sync::OnceLock;

    #[test]
    fn probe_preparation_is_not_spawn_or_capability_evidence() {
        let failure = probe_preparation(&std::io::Error::from_raw_os_error(libc::EMFILE));
        assert!(matches!(
            &failure,
            BwrapProbeFailure::Prepare(PrepareFailure {
                step: PrepareStep::ReadinessMark,
                ..
            })
        ));
        assert_eq!(failure.advice(), [] as [String; 0]);
        assert_eq!(built(Err(failure.clone())), Err(failure));
    }

    #[test]
    fn probe_descriptor_evidence_is_neither_spawn_nor_a_redirect_refusal() {
        use crate::fact::{ParcelCause, ParcelFailure, ParcelStep};
        use crate::process::launch::setup::{Context, Evidence};
        let mut evidence = Evidence::new().unwrap();
        let check = evidence.check(Context::Parcel(ParcelRole::Trampoline, ParcelStep::Lend));
        check
            .run::<()>(Err(std::io::Error::from_raw_os_error(libc::EBADF)))
            .unwrap_err();
        let failure = probe_spawn_error(&std::io::Error::from_raw_os_error(libc::EIO), evidence);
        assert_eq!(
            failure,
            BwrapProbeFailure::Lend(ParcelFailure {
                role: ParcelRole::Trampoline,
                step: ParcelStep::Lend,
                cause: ParcelCause::Io(Box::new(crate::io::failure(
                    &std::io::Error::from_raw_os_error(libc::EBADF)
                ))),
            })
        );
        assert_eq!(built(Err(failure.clone())), Err(failure));
        let native = probe_spawn_error(
            &std::io::Error::from_raw_os_error(libc::ENOENT),
            Evidence::new().unwrap(),
        );
        assert!(matches!(
            native,
            BwrapProbeFailure::Spawn(OsFailure {
                raw: Some(libc::ENOENT),
                ..
            })
        ));
    }

    /// A pinned stand-in for bwrap: `script`, a `sh` body that sees bwrap's
    /// argv as `$*`.
    fn fake_bwrap(dir: &std::path::Path, name: &str, script: &str) -> Pinned {
        let path = dir.join(name);
        crate::test_helper::plant_program(&path, format!("#!/bin/sh\n{script}"));
        let bwrap = Pinned::open(path).unwrap();
        // The script interpreter must reopen the pin after exec.
        assert_eq!(
            unsafe { libc::fcntl(bwrap.fd().as_raw_fd(), libc::F_SETFD, 0) },
            0
        );
        bwrap
    }

    fn trampoline() -> Pinned {
        Pinned::open(std::env::current_exe().unwrap()).unwrap()
    }

    #[test]
    fn a_failed_fd_probe_keeps_bwraps_reason_and_versions_only_unknown_options() {
        let dir = tempfile::tempdir().unwrap();
        for (index, reason, outdated) in [
            (0, "bwrap: Unknown option --ro-bind-fd", true),
            (
                1,
                "bwrap: Creating new namespace failed: Operation not permitted",
                false,
            ),
            (2, "bwrap: --ro-bind-fd: Bad file descriptor", false),
        ] {
            let bwrap = fake_bwrap(
                dir.path(),
                &format!("bwrap-{index}"),
                &format!(
                    "case \"$*\" in\n*--ro-bind-fd*) printf '%s\\n' '{reason}' >&2; exit 1;;\nesac\nexit 0\n"
                ),
            );
            let Err(why) = binds_by_fd(&bwrap, &trampoline()) else {
                panic!("a failed descriptor mount must refuse the envelope");
            };
            assert!(
                matches!(&why, BwrapProbeFailure::Exited { stderr, .. } if stderr.as_deref() == Some(reason))
            );
            assert_eq!(
                why.advice()
                    .iter()
                    .any(|hint| hint.contains("bubblewrap older than 0.8.0")),
                outdated
            );
        }
    }

    /// The probe answers for the bwrap it is given, whatever it probed before.
    #[test]
    fn the_probe_answers_for_the_bwrap_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let refuses = "case \"$*\" in\n*'--ro-bind-fd '*' /tmp/link '*) exit 1;;\nesac\n";
        let builds = fake_bwrap(dir.path(), "builds", refuses);
        let no_pid_namespace = fake_bwrap(
            dir.path(),
            "no-pid-namespace",
            &format!("{refuses}case \"$*\" in\n*--unshare-pid*) exit 1;;\nesac\nexit 0\n"),
        );
        let trampoline = trampoline();
        let answer = |bwrap: &Pinned| {
            let probed = SandboxFeatures::probe(bwrap, &trampoline);
            probed.unwrap().private_pids
        };
        assert!(answer(&builds));
        assert!(!answer(&no_pid_namespace));
        assert!(answer(&builds));
    }

    /// A probe that did not run to its end says nothing of the host: it
    /// refuses its launch, naming the bwrap, and the next one asks again.
    #[test]
    fn a_probe_cut_short_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let starved =
            "echo \"bwrap: Can't fork for pid 1: Resource temporarily unavailable\" >&2; exit 1";
        let crowded =
            "echo \"bwrap: Creating new namespace failed: No space left on device\" >&2; exit 1";
        for (i, (piece, cut)) in [
            ("--unshare-pid", "kill -9 $$"),
            ("--unshare-pid", "exit 137"),
            ("--unshare-pid", starved),
            ("--unshare-pid", crowded),
            ("/tmp/real --", "kill -9 $$"),
            ("/tmp/link --", starved),
        ]
        .into_iter()
        .enumerate()
        {
            let once = dir.path().join(format!("{i}.once"));
            let script = format!(
                "case \"$*\" in\n*'{piece}'*) [ -e '{0}' ] || {{ : > '{0}'; {cut}; }};;\n\
                 esac\ncase \"$*\" in\n*'--ro-bind-fd '*' /tmp/link '*) exit 1;;\nesac\nexit 0\n",
                once.display()
            );
            let bwrap = (
                fake_bwrap(dir.path(), &format!("cut{i}"), &script),
                OnceLock::new(),
            );
            let of = || SandboxFeatures::of(&bwrap, &trampoline());
            let refused = of().unwrap_err().to_string();
            assert!(
                refused.contains(&crate::path::shown(bwrap.0.arg0())),
                "{refused}"
            );
            assert!(of().unwrap().private_pids, "{piece}: {cut}");
            assert!(bwrap.1.get().is_some());
        }
    }

    /// Only the refusal of the symlinked destination admits a bwrap.
    #[test]
    fn a_bwrap_that_mounts_through_a_symlinked_destination_builds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let follows = fake_bwrap(dir.path(), "follows", "exit 0\n");
        assert_eq!(
            binds_by_fd(&follows, &trampoline()),
            Err(BwrapProbeFailure::RedirectedDestinationAccepted)
        );
        let refuses = fake_bwrap(
            dir.path(),
            "refuses",
            "case \"$*\" in\n*'--ro-bind-fd '*' /tmp/link '*) exit 1;;\nesac\nexit 0\n",
        );
        assert_eq!(binds_by_fd(&refuses, &trampoline()), Ok(()));
    }
}
