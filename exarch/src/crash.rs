//! Opt-in crash cuts for the subprocess harness.

use ral_core::own::OwnDir;
use std::io::Write as _;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const AT: &str = "EXARCH_CRASH_AT";
pub(crate) const POWER_LOSS: &str = "EXARCH_POWER_LOSS";
pub(crate) const SIDECAR: &str = ".test-certified";

#[cfg(unix)]
pub(crate) const WAIT: std::time::Duration = std::time::Duration::from_secs(15);
#[cfg(unix)]
pub(crate) const RELEASE: u8 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::AsRefStr, strum::EnumString)]
#[repr(u8)]
pub(crate) enum Point {
    #[strum(serialize = "found.staged")]
    FoundStaged = 1,
    #[strum(serialize = "found.published")]
    FoundPublished,
    #[strum(serialize = "scratch.bound")]
    ScratchBound,
    #[strum(serialize = "post.committed")]
    PostCommitted,
    #[strum(serialize = "take.lent")]
    TakeLent,
    #[strum(serialize = "dispatch.synced")]
    DispatchSynced,
    #[strum(serialize = "batch.result_1")]
    BatchResult1,
    #[strum(serialize = "batch.call_2_started")]
    BatchCall2Started,
    #[strum(serialize = "birth.committed")]
    BirthCommitted,
    #[strum(serialize = "birth.bound")]
    BirthBound,
    #[strum(serialize = "message.committed")]
    MessageCommitted,
    #[strum(serialize = "dismiss.committed")]
    DismissCommitted,
    #[strum(serialize = "report.committed")]
    ReportCommitted,
    #[strum(serialize = "close.committed")]
    CloseCommitted,
    #[strum(serialize = "root.cut")]
    RootCut,
    #[strum(serialize = "clear.committed")]
    ClearCommitted,
    #[strum(serialize = "rebind.committed")]
    RebindCommitted,
    #[strum(serialize = "fire.committed")]
    FireCommitted,
    #[strum(serialize = "resume.archived")]
    ResumeArchived,
    #[strum(serialize = "resume.truncated")]
    ResumeTruncated,
    #[strum(serialize = "resume.opened_one")]
    ResumeOpenedOne,
    #[strum(serialize = "resume.staged")]
    ResumeStaged,
    #[strum(serialize = "scratch.retired")]
    ScratchRetired,
    #[strum(serialize = "scratch.made")]
    ScratchMade,
}

fn selected() -> Option<Point> {
    static POINT: OnceLock<Option<Point>> = OnceLock::new();
    *POINT.get_or_init(|| {
        ral_core::host::var_os(AT).map(|name| {
            let name = name
                .into_string()
                .unwrap_or_else(|_| panic!("{AT} must be UTF-8"));
            name.parse()
                .unwrap_or_else(|_| panic!("unknown {AT} point {name}"))
        })
    })
}

#[cfg(all(test, unix))]
pub(crate) fn validate() {
    let _ = selected();
}

pub(crate) fn hit(point: Point) {
    static HIT: AtomicBool = AtomicBool::new(false);
    if selected() != Some(point) || HIT.swap(true, Ordering::Relaxed) {
        return;
    }
    #[cfg(unix)]
    rendezvous(point).unwrap_or_else(|error| panic!("crash cut {}: {error}", point.as_ref()));
    #[cfg(not(unix))]
    panic!("crash cut {} requires Unix", point.as_ref());
}

#[cfg(unix)]
fn rendezvous(point: Point) -> std::io::Result<()> {
    use std::io::Read as _;

    let mut stream = control()?;
    stream.set_read_timeout(Some(WAIT))?;
    stream.set_write_timeout(Some(WAIT))?;
    stream.write_all(&[point as u8])?;
    stream.flush()?;
    let mut reply = [0];
    stream.read_exact(&mut reply)?;
    if reply != [RELEASE] {
        return Err(std::io::Error::other(format!("invalid release {reply:?}")));
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn control() -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::os::fd::AsFd as _;

    Ok(std::io::stdin().as_fd().try_clone_to_owned()?.into())
}

pub(crate) fn certified(run: &OwnDir, commit: u64, end: u64) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !ENABLED.get_or_init(|| ral_core::host::var_os(POWER_LOSS).is_some_and(|value| value == "1"))
    {
        return;
    }
    let write = || -> std::io::Result<()> {
        let mut entry = [0; 16];
        entry[..8].copy_from_slice(&commit.to_le_bytes());
        entry[8..].copy_from_slice(&end.to_le_bytes());
        run.append(SIDECAR)?.write_all(&entry)
    };
    write().unwrap_or_else(|error| panic!("{run}/{SIDECAR}: capture {commit} at {end}: {error}"));
}
