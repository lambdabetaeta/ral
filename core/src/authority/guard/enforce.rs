//! In-process guards intersect authority across the active [`GrantStack`].
//! Exec and filesystem refusals produce a [`Denial`] for the shell to record.

use crate::authority::policy::{
    Admitted, Baseline, ExecDenial, Flag, FsLayer, FsOp, GrantPath, GrantStack, LocateError,
    Privilege, Program, Refused, Withheld,
};
use crate::path::{Excluded, LexicalPath, MatchedBy, Trace};
use std::fmt::{self, Display};
use std::path::Path;

pub(crate) use crate::fact::Denial;
use crate::fact::{FsExclusion, SingleOrNested, Withholding};

fn layers(layers: impl Iterator) -> SingleOrNested {
    if layers.count() > 1 {
        SingleOrNested::Nested
    } else {
        SingleOrNested::Single
    }
}

fn withholding<T, U>(
    why: Withheld<T>,
    nested: impl FnOnce() -> SingleOrNested,
    scope: impl FnOnce(T) -> U,
) -> Withholding<U> {
    match why {
        Withheld::MissingAllowance => Withholding::MissingAllowance(nested()),
        Withheld::Excluded {
            scope: denied,
            matched_by,
        } => Withholding::Excluded {
            scope: scope(*denied),
            matched_by,
        },
    }
}

/// The domain carrier remains printable outside a computation.
fn excluded(subject: impl Display, scope: impl Display, matched_by: MatchedBy) -> String {
    match matched_by {
        MatchedBy::Name => format!("{subject} is excluded by {scope}"),
        MatchedBy::FoldedName => format!(
            "{subject} is excluded by {scope} after case or Unicode folding; \
             a deny holds under every spelling"
        ),
        MatchedBy::Identity => {
            format!(
                "{subject} is excluded by {scope} through a filesystem object reached under another name"
            )
        }
    }
}

fn says(refused: &Refused, subject: impl Display) -> String {
    match refused {
        Refused::Guarded(pinned) => format!(
            "{subject} is the {} binary ral pinned at startup, which confines every \
             command run under a grant",
            <&str>::from(*pinned)
        ),
        Refused::Withheld(Withheld::MissingAllowance) => {
            format!("the grant does not allow {subject}")
        }
        Refused::Withheld(Withheld::Excluded { scope, matched_by }) => {
            excluded(subject, format!("{:?}", scope.to_string()), *matched_by)
        }
        Refused::Memory => format!(
            "{subject} is a process's memory, which ral does not open where commands are confined"
        ),
    }
}

/// What a refusal says of its object, which the caller names ahead of it.
impl Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&says(self, "it"))
    }
}

impl Display for LocateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Refused(refused) => refused.fmt(f),
        }
    }
}

pub(crate) fn check_exec(
    grants: &GrantStack,
    baseline: &Baseline,
    shown: &str,
    program: Program,
) -> Result<Admitted, Box<Denial>> {
    let tool = match program {
        Program::Tool(name) => Some(name),
        Program::File { .. } => None,
    };
    grants
        .admit(baseline, program)
        .map_err(|why| Box::new(exec_denial(grants, baseline, shown, tool, why)))
}

/// Judge a name a head's walk reached no object at, as running it would be.
pub(crate) fn check_exec_name(
    grants: &GrantStack,
    baseline: &Baseline,
    shown: &str,
    called: &Path,
    trace: &Trace,
) -> Result<(), Box<Denial>> {
    grants
        .admit_name(baseline, called, trace)
        .map_err(|why| Box::new(exec_denial(grants, baseline, shown, None, why)))
}

fn exec_denial(
    grants: &GrantStack,
    baseline: &Baseline,
    shown: &str,
    tool: Option<&str>,
    why: ExecDenial,
) -> Denial {
    match why {
        ExecDenial::Run(why) => Denial::exec_run(
            shown.into(),
            tool.is_some(),
            withholding(why, || layers(grants.exec()), |scope| scope.target()),
        ),
        ExecDenial::Read(why) => {
            let cause = withholding(why, || layers(grants.fs()), |scope| scope.to_string());
            match (tool, cause) {
                (Some(tool), Withholding::Excluded { scope, matched_by }) => Denial::bundled_read(
                    shown.into(),
                    tool.into(),
                    baseline.image().map(|image| image.real().to_string()),
                    scope,
                    matched_by,
                ),
                (_, cause) => Denial::exec_read(shown.into(), cause),
            }
        }
    }
}

/// Refuse Windows DOS device names regardless of the grant.
pub(crate) fn check_device_name(path: &LexicalPath) -> Result<(), Denial> {
    path.reserved_device_refusal()
        .map_or(Ok(()), |device| Err(Denial::device(path.shown(), device)))
}

/// Use the requested name to avoid disclosing a withheld link's target.
pub(crate) fn fs_denial(
    grants: &GrantStack,
    refused: Refused,
    op: FsOp,
    path: &LexicalPath,
) -> Denial {
    match refused {
        Refused::Withheld(why) => {
            let excluded = |scope: GrantPath<Excluded>| {
                let mut lists = grants.fs().flat_map(FsLayer::denies);
                let unread = lists.any(|(list, at)| list == FsOp::Read && *at == scope);
                FsExclusion {
                    list: if unread { FsOp::Read } else { FsOp::Write },
                    place: scope.to_string(),
                }
            };
            let why = withholding(why, || layers(grants.fs()), excluded);
            Denial::fs_withheld(path.shown(), op, why)
        }
        Refused::Guarded(pinned) => Denial::pinned_write(path.shown(), pinned),
        Refused::Memory => Denial::process_memory(path.shown(), op),
    }
}

/// Flags do not introduce an audit observation.
pub(crate) fn check_flag(grants: &GrantStack, flag: Flag, who: &str) -> Result<(), Denial> {
    let withheld = grants.withheld(&Privilege::Verb(flag.clone()));
    withheld.map_or(Ok(()), |why| {
        let denied = matches!(why, Withheld::Excluded { .. });
        Err(Denial::flag(who.into(), flag, denied))
    })
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
