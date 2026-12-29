//! From a projection to the sandbox that a launch is created in.

use super::hold::hold;
use super::policy::Policy;
use crate::authority::policy::{FsAllow, FsOp};
use crate::authority::sandbox::launch::refused;
use crate::authority::sandbox::{FsLists, SandboxProjection};
use crate::fact::{LaunchFailure, UnavailableFailure, UnsupportedConfinement};
use crate::path::{RealPath, shown};
use crate::process::Unstarted;
use crate::process::cancel::Scope;
use crate::process::launch::PathSandbox;

/// What `projection` gives a program whose image is at `image`, in force and
/// held. Where it does not restrict files, the image alone is given: a
/// program in this sandbox has nothing that it is not given.
pub(in crate::authority::sandbox) fn confine(
    projection: &SandboxProjection,
    image: Option<&RealPath>,
    cancel: &Scope,
) -> Result<PathSandbox, Unstarted> {
    let nothing = FsLists::default();
    let lists = projection.fs.lists().unwrap_or(&nothing);
    let places = |allowed: &[FsAllow]| -> Option<Vec<RealPath>> {
        allowed.iter().map(|allow| allow.real().cloned()).collect()
    };
    let (Some(mut read), Some(write)) = (places(&lists.read), places(&lists.write)) else {
        return Err(unsupported(UnsupportedConfinement::WindowsEveryPath));
    };
    // What is written is read too, and need not be held twice.
    read.retain(|place| !write.contains(place));
    read.extend(image.cloned());
    let denied = lists.deny.iter().flat_map(|(from, deny)| {
        let evidence = deny.real.evidence();
        evidence.map(|at| (*from, at.trace().real().clone()))
    });
    let held = hold(read, write, denied.collect(), cancel)?;
    if let Some(image) = image
        && let Some((_, denied)) =
            (held.denied.iter()).find(|(from, at)| *from == FsOp::Read && at.contains_folded(image))
    {
        return Err(unsupported(UnsupportedConfinement::WindowsDeniedProgram {
            program: shown(image.as_path()),
            denied: shown(denied.as_path()),
        }));
    }
    let policy = Policy::new(&held.read, &held.write, &held.denied, !projection.offline)?;
    Ok(PathSandbox::new(&policy.encode(), held.pins).map_err(refused)?)
}

fn unsupported(why: UnsupportedConfinement) -> Unstarted {
    let why = LaunchFailure::Unavailable(UnavailableFailure::Unsupported(why));
    refused(why).into()
}
