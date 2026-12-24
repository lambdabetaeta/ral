//! Authority refusals contain requests and causes, never runtime errors.

use super::shared::PinnedBinary;
use crate::authority::policy::FsOp;
use crate::fact::{Check, Resource};
use crate::{label, variant};
use strum::{IntoStaticStr, VariantArray};

pub use crate::authority::grant::value::Target as ExecExclusion;
pub use crate::authority::policy::{EditorVerb, Flag, ShellVerb};
pub use crate::path::MatchedBy;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denial {
    ExecRun {
        requested: String,
        cause: Withholding<ExecExclusion>,
    },
    ExecRead {
        requested: String,
        subject: ExecReadSubject,
        cause: Withholding<String>,
    },
    Fs {
        requested: String,
        op: FsOp,
        cause: FsRefusal,
    },
    Flag {
        who: String,
        flag: Flag,
    },
    Device {
        requested: String,
        device: String,
    },
}
variant!(Denial {
    ExecRun { requested: "requested", cause: "cause" }: "exec-run",
    ExecRead { requested: "requested", subject: "subject", cause: "cause" }: "exec-read",
    Fs { requested: "requested", op: "op", cause: "cause" }: "fs",
    Flag { who: "who", flag: "flag" }: "flag",
    Device { requested: "requested", device: "device" }: "device",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Withholding<T> {
    MissingAllowance(SingleOrNested),
    Excluded { scope: T, matched_by: MatchedBy },
}

variant!(Withholding<ExecExclusion> {
    MissingAllowance(SingleOrNested): "missing-allowance",
    Excluded { scope: "scope", matched_by: "matched-by" }: "excluded",
});
variant!(Withholding<String> {
    MissingAllowance(SingleOrNested): "missing-allowance",
    Excluded { scope: "scope", matched_by: "matched-by" }: "excluded",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum SingleOrNested {
    Single,
    Nested,
}
label!(SingleOrNested);

label!(MatchedBy);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsRefusal {
    Withheld(Withholding<String>),
    Pinned(PinnedBinary),
}
variant!(FsRefusal {
    Withheld(Withholding<String>): "withheld",
    Pinned(PinnedBinary): "pinned",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecReadSubject {
    Executable,
    Bundled {
        tool: String,
        binary: Option<String>,
    },
}
variant!(ExecReadSubject {
    Executable: "executable",
    Bundled { tool: "tool", binary: "binary" }: "bundled",
});

variant!(Flag {
    Editor(EditorVerb): "editor",
    Shell(ShellVerb): "shell",
});
label!(EditorVerb);
label!(ShellVerb);

impl Denial {
    pub(crate) fn exec_run(requested: String, cause: Withholding<ExecExclusion>) -> Self {
        Self::ExecRun { requested, cause }
    }

    pub(crate) fn exec_read(requested: String, cause: Withholding<String>) -> Self {
        Self::ExecRead {
            requested,
            subject: ExecReadSubject::Executable,
            cause,
        }
    }

    pub(crate) fn bundled_read(
        requested: String,
        tool: String,
        binary: Option<String>,
        scope: String,
        matched_by: MatchedBy,
    ) -> Self {
        Self::ExecRead {
            requested,
            subject: ExecReadSubject::Bundled { tool, binary },
            cause: Withholding::Excluded { scope, matched_by },
        }
    }

    pub(crate) fn fs_withheld(requested: String, op: FsOp, cause: Withholding<String>) -> Self {
        Self::Fs {
            requested,
            op,
            cause: FsRefusal::Withheld(cause),
        }
    }

    pub(crate) fn pinned_write(requested: String, binary: PinnedBinary) -> Self {
        Self::Fs {
            requested,
            op: FsOp::Write,
            cause: FsRefusal::Pinned(binary),
        }
    }

    pub(crate) fn flag(who: String, flag: Flag) -> Self {
        Self::Flag { who, flag }
    }

    pub(crate) fn device(requested: String, device: String) -> Self {
        Self::Device { requested, device }
    }

    pub fn missing_allowance(&self) -> bool {
        match self {
            Self::ExecRun { cause, .. } => matches!(cause, Withholding::MissingAllowance(_)),
            Self::ExecRead { cause, .. } => matches!(cause, Withholding::MissingAllowance(_)),
            Self::Fs { cause, .. } => {
                matches!(cause, FsRefusal::Withheld(Withholding::MissingAllowance(_)))
            }
            Self::Flag { .. } | Self::Device { .. } => false,
        }
    }

    pub fn audit_check(&self) -> Option<Check> {
        let (resource, fields) = match self {
            Self::ExecRun { requested, cause } => {
                let mut fields =
                    std::collections::BTreeMap::from([("name".into(), requested.clone())]);
                if let Withholding::Excluded { scope, .. } = cause {
                    fields.insert("deny".into(), scope.to_string());
                }
                (Resource::Exec, fields)
            }
            Self::ExecRead {
                requested, cause, ..
            } => {
                let mut fields =
                    std::collections::BTreeMap::from([("name".into(), requested.clone())]);
                if let Withholding::Excluded { scope, .. } = cause {
                    fields.insert("deny".into(), scope.clone());
                }
                (Resource::Exec, fields)
            }
            Self::Fs {
                requested,
                op,
                cause,
            } => {
                let mut fields = std::collections::BTreeMap::from([
                    ("op".into(), <&str>::from(*op).to_owned()),
                    ("path".into(), requested.clone()),
                ]);
                match cause {
                    FsRefusal::Withheld(Withholding::Excluded { scope, .. }) => {
                        fields.insert("deny".into(), scope.clone());
                    }
                    FsRefusal::Pinned(binary) => {
                        fields.insert("pinned".into(), <&str>::from(*binary).to_owned());
                    }
                    FsRefusal::Withheld(Withholding::MissingAllowance(_)) => {}
                }
                (Resource::Fs, fields)
            }
            Self::Flag { flag, .. } => {
                let (resource, verb) = match flag {
                    Flag::Shell(verb) => (Resource::Shell, <&str>::from(*verb)),
                    Flag::Editor(verb) => (Resource::Editor, <&str>::from(*verb)),
                };
                let fields = std::collections::BTreeMap::from([("verb".into(), verb.into())]);
                (resource, fields)
            }
            Self::Device { .. } => return None,
        };
        Some(Check::new(resource, fields))
    }

    pub(crate) fn describe(&self) -> String {
        match self {
            Self::ExecRun { requested, cause } => {
                let cause = match cause {
                    Withholding::MissingAllowance(SingleOrNested::Single) => {
                        "nothing in the grant's exec `allow` list lets it run".into()
                    }
                    Withholding::MissingAllowance(SingleOrNested::Nested) => {
                        "some layer's exec `allow` list does not let it run".into()
                    }
                    Withholding::Excluded { scope, matched_by } => describe_exclusion(
                        *matched_by,
                        &format!("{requested:?}"),
                        &crate::text::code(&scope.to_string()),
                    ),
                };
                format!("command {requested:?} denied by active grant: {cause}")
            }
            Self::ExecRead {
                requested,
                subject,
                cause,
            } => {
                let (lead, subject) = match subject {
                    ExecReadSubject::Executable => (String::new(), format!("{requested:?}")),
                    ExecReadSubject::Bundled { tool, binary } => (
                        format!("{tool:?} is built into ral, and "),
                        binary.as_ref().map_or_else(
                            || "ral's binary".into(),
                            |binary| format!("ral's binary {binary:?}"),
                        ),
                    ),
                };
                let cause = match cause {
                    Withholding::MissingAllowance(_) => {
                        format!("{subject} may run, but it is not readable under the active grant")
                    }
                    Withholding::Excluded { scope, matched_by } => {
                        describe_exclusion(*matched_by, &subject, &format!("the fs deny {scope:?}"))
                    }
                };
                format!("command {requested:?} denied by active grant: {lead}{cause}")
            }
            Self::Fs {
                requested,
                op,
                cause,
            } => {
                let op = <&str>::from(*op);
                match cause {
                    FsRefusal::Withheld(Withholding::MissingAllowance(_)) => {
                        format!("grant does not allow {op} access to {requested:?}")
                    }
                    FsRefusal::Withheld(Withholding::Excluded { scope, matched_by }) => format!(
                        "fs {op} denied by grant: {}",
                        describe_exclusion(
                            *matched_by,
                            &format!("{requested:?}"),
                            &format!("{scope:?}"),
                        )
                    ),
                    FsRefusal::Pinned(binary) => format!(
                        "fs {op} refused: {requested:?} is the {} binary ral pinned at startup, which confines every command run under a grant",
                        binary.describe()
                    ),
                }
            }
            Self::Flag { who, flag } => match flag {
                Flag::Shell(ShellVerb::Detach) => format!(
                    "{who}: an active grant withholds it, so nothing here may outlive this session"
                ),
                flag => format!("denied: {who} requires {}", flag.key()),
            },
            Self::Device { requested, device } => format!(
                "path {requested:?} names the reserved DOS device {device:?}, not a filesystem object"
            ),
        }
    }

    pub(crate) fn advice(&self) -> Vec<String> {
        const NESTED: &str = "an enclosing grant may be the one that withholds it, and a nested grant cannot add authority its caller withholds";
        const EXCLUSION: &str = "an allowance cannot override an exclusion; remove the exclusion from the policy that imposes it";
        let advice = match self {
            Self::ExecRun { cause, .. } => match cause {
                Withholding::MissingAllowance(SingleOrNested::Single) => {
                    "add it to the grant's exec `allow` list: `` `name git `` for a command name, `` `absolute /path/to/it `` for a file, or `` `dir `absolute /path `` for its directory"
                }
                Withholding::MissingAllowance(SingleOrNested::Nested) => NESTED,
                Withholding::Excluded { .. } => EXCLUSION,
            },
            Self::ExecRead { cause, .. } => match cause {
                Withholding::MissingAllowance(SingleOrNested::Single) => {
                    "running a program reads it: add it to the grant's fs `read` list"
                }
                Withholding::MissingAllowance(SingleOrNested::Nested) => NESTED,
                Withholding::Excluded { .. } => EXCLUSION,
            },
            Self::Fs { op, cause, .. } => match cause {
                FsRefusal::Withheld(Withholding::MissingAllowance(SingleOrNested::Nested)) => {
                    NESTED
                }
                FsRefusal::Withheld(Withholding::MissingAllowance(SingleOrNested::Single)) => {
                    match op {
                        FsOp::Read => "add it to the grant's fs `read` or `write` list",
                        FsOp::Write => "add it to the grant's fs `write` list",
                    }
                }
                FsRefusal::Withheld(Withholding::Excluded { .. }) => EXCLUSION,
                FsRefusal::Pinned(_) => {
                    "ral never writes into the binary that enforces its grants, whatever the grant allows. Install a new one by replacing the file rather than rewriting it: a rename leaves this session's pinned copy intact"
                }
            },
            Self::Flag { flag, .. } => match flag {
                Flag::Shell(ShellVerb::Detach) => {
                    "Would `spawn` do, since it ends when the session does?"
                }
                Flag::Shell(ShellVerb::Chdir) | Flag::Editor(_) => return Vec::new(),
            },
            Self::Device { device, .. } if is_null_device(device) => {
                r"use \\.\NUL to name the Windows null device explicitly"
            }
            Self::Device { .. } => return Vec::new(),
        };
        vec![advice.to_owned()]
    }
}

fn describe_exclusion(matched_by: MatchedBy, subject: &str, scope: &str) -> String {
    match matched_by {
        MatchedBy::Name => format!("{subject} is excluded by {scope}"),
        MatchedBy::FoldedName => format!(
            "{subject} is excluded by {scope} after case or Unicode folding; a deny holds under every spelling"
        ),
        MatchedBy::Identity => format!(
            "{subject} is excluded by {scope} through a filesystem object reached under another name"
        ),
    }
}

fn is_null_device(device: &str) -> bool {
    let component = device.trim_end_matches([' ', '.']);
    let stem = component
        .split_once('.')
        .map_or(component, |(stem, _)| stem);
    stem.trim_end_matches([' ', '.'])
        .eq_ignore_ascii_case("NUL")
}
