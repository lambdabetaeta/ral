//! Authority refusals contain requests and causes, never runtime errors.

use super::shared::PinnedBinary;
use crate::authority::grant::value::Server;
use crate::authority::policy::FsOp;
use crate::data::datum::Datum;
use crate::fact::{Check, Resource};
use thiserror::Error;

pub use crate::authority::grant::value::Target as ExecExclusion;
pub use crate::authority::policy::{Flag, ShellVerb};
pub use crate::path::MatchedBy;

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum Denial {
    #[error("command {requested:?} denied by active grant: {}", unrun(.requested, .cause))]
    ExecRun {
        requested: String,
        /// `requested` names a tool built into ral, which no file or directory admits.
        bundled: bool,
        cause: Withholding<ExecExclusion>,
    },
    #[error("command {requested:?} denied by active grant: {}", unread(.requested, .subject, .cause))]
    ExecRead {
        requested: String,
        subject: ExecReadSubject,
        cause: Withholding<String>,
    },
    #[error("{}", unreached(.requested, *.op, .cause))]
    Fs {
        requested: String,
        op: FsOp,
        cause: FsRefusal,
    },
    #[error("{}", withheld(.who, .flag, *.denied))]
    Flag {
        who: String,
        flag: Flag,
        /// Some layer's `deny` lists it.
        denied: bool,
    },
    #[error(
        "command {requested:?} denied by active grant: installing needs the network, which the grant's {} withholds",
        crate::text::code("net")
    )]
    Offline { requested: String },
    #[error("path {requested:?} names the reserved DOS device {device:?}, not a filesystem object")]
    Device { requested: String, device: String },
    #[error("'{name}' is set outside, and the grants here do not give it")]
    Env {
        name: String,
        /// Some layer's `deny` lists it.
        denied: bool,
    },
}

fn unrun(requested: &str, cause: &Withholding<ExecExclusion>) -> String {
    match cause {
        Withholding::MissingAllowance(SingleOrNested::Single) => {
            "nothing in the grant's `allow: [run: …]` lets it run".into()
        }
        Withholding::MissingAllowance(SingleOrNested::Nested) => {
            "some layer's `allow: [run: …]` does not let it run".into()
        }
        Withholding::Excluded { scope, matched_by } => describe_exclusion(
            *matched_by,
            &format!("{requested:?}"),
            &crate::text::code(&scope.to_string()),
        ),
    }
}

fn unread(requested: &str, subject: &ExecReadSubject, cause: &Withholding<String>) -> String {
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
        Withholding::Excluded { scope, matched_by } => describe_exclusion(
            *matched_by,
            &subject,
            &format!("`deny: [read: …]` of {scope:?}"),
        ),
    };
    format!("{lead}{cause}")
}

fn unreached(requested: &str, op: FsOp, cause: &FsRefusal) -> String {
    let op = <&str>::from(op);
    match cause {
        FsRefusal::Withheld(Withholding::MissingAllowance(_)) => {
            format!("grant does not allow {op} access to {requested:?}")
        }
        FsRefusal::Withheld(Withholding::Excluded { scope, matched_by }) => format!(
            "fs {op} denied by grant: {}",
            describe_exclusion(
                *matched_by,
                &format!("{requested:?}"),
                &format!(
                    "`deny: [{}: …]` of {:?}",
                    <&str>::from(scope.list),
                    scope.place
                ),
            )
        ),
        FsRefusal::Pinned(binary) => format!(
            "fs {op} refused: {requested:?} is the {binary} binary ral pinned at startup, which confines every command run under a grant"
        ),
        FsRefusal::ProcessMemory => format!(
            "fs {op} refused: {requested:?} is a process's memory, which ral does not open where commands are confined"
        ),
    }
}

fn withheld(who: &str, flag: &Flag, denied: bool) -> String {
    let key = flag.key();
    match flag {
        Flag::Shell(ShellVerb::Detach) => {
            format!("{who}: an active grant withholds it, so nothing here may outlive this session")
        }
        Flag::Server(server) if denied => {
            format!("denied: a grant's `deny: [net: [`any]]` withholds {who} at {server}")
        }
        _ if denied => format!("denied: a grant's `deny: [{key}]` withholds {who}"),
        _ => format!("denied: {who} requires `allow: [{key}]`"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum Withholding<T> {
    MissingAllowance(SingleOrNested),
    Excluded { scope: T, matched_by: MatchedBy },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum SingleOrNested {
    Single,
    Nested,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum FsRefusal {
    Withheld(Withholding<FsExclusion>),
    Pinned(PinnedBinary),
    ProcessMemory,
}

/// A place that a grant's `deny` names, and the list that names it.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct FsExclusion {
    pub list: FsOp,
    pub place: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum ExecReadSubject {
    Executable,
    Bundled {
        tool: String,
        binary: Option<String>,
    },
}

impl Denial {
    pub(crate) fn exec_run(
        requested: String,
        bundled: bool,
        cause: Withholding<ExecExclusion>,
    ) -> Self {
        Self::ExecRun {
            requested,
            bundled,
            cause,
        }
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

    pub(crate) fn fs_withheld(
        requested: String,
        op: FsOp,
        cause: Withholding<FsExclusion>,
    ) -> Self {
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

    pub(crate) fn process_memory(requested: String, op: FsOp) -> Self {
        Self::Fs {
            requested,
            op,
            cause: FsRefusal::ProcessMemory,
        }
    }

    pub(crate) fn flag(who: String, flag: Flag, denied: bool) -> Self {
        Self::Flag { who, flag, denied }
    }

    #[cfg(seccomp)]
    pub(crate) fn offline(requested: String) -> Self {
        Self::Offline { requested }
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
            Self::Env { denied, .. } => !denied,
            Self::Flag { .. } | Self::Offline { .. } | Self::Device { .. } => false,
        }
    }

    pub fn audit_check(&self) -> Option<Check> {
        let (resource, fields) = match self {
            Self::ExecRun {
                requested, cause, ..
            } => {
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
                        fields.insert("deny".into(), scope.place.clone());
                    }
                    FsRefusal::Pinned(binary) => {
                        fields.insert("pinned".into(), <&str>::from(*binary).to_owned());
                    }
                    FsRefusal::Withheld(Withholding::MissingAllowance(_))
                    | FsRefusal::ProcessMemory => {}
                }
                (Resource::Fs, fields)
            }
            Self::Flag { flag, .. } => {
                let (resource, key, named) = match flag {
                    Flag::Shell(verb) => (Resource::Shell, "verb", <&str>::from(*verb)),
                    Flag::Editor(verb) => (Resource::Editor, "verb", <&str>::from(*verb)),
                    Flag::Server(Server::Mcp(address)) => (Resource::Net, "server", &**address),
                };
                let fields = std::collections::BTreeMap::from([(key.into(), named.into())]);
                (resource, fields)
            }
            Self::Offline { requested } => {
                let fields = std::collections::BTreeMap::from([
                    ("name".into(), requested.clone()),
                    ("net".into(), "offline".into()),
                ]);
                (Resource::Exec, fields)
            }
            // Nothing was asked and refused.
            Self::Device { .. } | Self::Env { .. } => return None,
        };
        Some(Check::new(resource, fields))
    }

    pub(crate) fn advice(&self) -> Vec<String> {
        const NESTED: &str = "an enclosing grant may be the one that withholds it, and a nested grant cannot add authority its caller withholds";
        const EXCLUSION: &str = "an allowance cannot override an exclusion; remove the exclusion from the policy that imposes it";
        let advice = match self {
            Self::ExecRun {
                requested,
                bundled: true,
                cause: Withholding::MissingAllowance(SingleOrNested::Single),
            } => {
                return vec![format!(
                    "`{requested}` is built into ral, so no file or directory admits it: add \
                     `` `name {requested} ``, or `` `bundled `` for every built-in tool, to the \
                     grant's `allow: [run: …]`"
                )];
            }
            Self::ExecRun { cause, .. } => match cause {
                Withholding::MissingAllowance(SingleOrNested::Single) => {
                    "add it to the grant's `allow: [run: …]`: `` `name git `` for a command name, `` `absolute /path/to/it `` for a file, or `` `dir `absolute /path `` for its directory"
                }
                Withholding::MissingAllowance(SingleOrNested::Nested) => NESTED,
                Withholding::Excluded { .. } => EXCLUSION,
            },
            Self::ExecRead { cause, .. } => match cause {
                Withholding::MissingAllowance(SingleOrNested::Single) => {
                    "running a program reads it: add it to the grant's `allow: [read: …]`"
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
                        FsOp::Read => {
                            "add it to the grant's `allow: [read: …]` or `allow: [write: …]`"
                        }
                        FsOp::Write => "add it to the grant's `allow: [write: …]`",
                    }
                }
                FsRefusal::Withheld(Withholding::Excluded { .. }) => EXCLUSION,
                FsRefusal::Pinned(_) => {
                    "ral never writes into the binary that enforces its grants, whatever the grant allows. Install a new one by replacing the file rather than rewriting it: a rename leaves this session's pinned copy intact"
                }
                FsRefusal::ProcessMemory => return Vec::new(),
            },
            Self::Flag { flag, denied, .. } => match flag {
                Flag::Shell(ShellVerb::Detach) => {
                    "Would `spawn` do, since it ends when the session does?"
                }
                _ if *denied => EXCLUSION,
                Flag::Shell(ShellVerb::Chdir) | Flag::Editor(_) | Flag::Server(_) => {
                    return Vec::new();
                }
            },
            Self::Env { name, denied } => {
                return vec![if *denied {
                    format!(
                        "a `deny: [env: [{name}]]` takes it away, and no allowance gives it back"
                    )
                } else {
                    format!(
                        "the grant that an agent is begun with gives it, by `allow: [env: [{name}]]`: no grant within can"
                    )
                }];
            }
            Self::Offline { .. } => {
                "nothing inside can lift it: install outside the grant that withholds `net`, or ask whoever wrote it"
            }
            Self::Device { device, .. } if crate::path::is_dos_nul(device) => {
                r"use \\.\NUL to name the Windows null device explicitly"
            }
            Self::Device { .. } => return Vec::new(),
        };
        vec![advice.to_owned()]
    }
}

pub(crate) fn describe_exclusion(matched_by: MatchedBy, subject: &str, scope: &str) -> String {
    match matched_by {
        MatchedBy::Name => format!("{subject} is excluded by {scope}"),
        MatchedBy::FoldedName => format!(
            "{subject} is excluded by {scope}, a name that some filesystem takes for the same; a deny holds under every spelling"
        ),
        MatchedBy::Identity => format!(
            "{subject} is excluded by {scope} through a filesystem object reached under another name"
        ),
    }
}
