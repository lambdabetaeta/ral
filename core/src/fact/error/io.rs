//! Portable I/O failure facts.

use super::decode::DecodeFailure;
use super::shared::{Count, EntryNameFailure, JsonSyntaxFailure, words};
use crate::data::datum::Datum;
use crate::path::XdgKind;
use crate::sync::PoisonedLock;
use crate::text::plural;
use strum::IntoStaticStr;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("could not {}: {cause}", action(*.operation, .subject))]
pub struct IoFailure {
    pub operation: IoOperation,
    pub subject: IoSubject,
    pub cause: IoCause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
#[strum(serialize_all = "kebab-case")]
pub enum IoOperation {
    Open,
    Read,
    Write,
    Stage,
    List,
    Walk,
    Stat,
    ReadLink,
    Duplicate,
    CreateFile,
    CreateDirectory,
    Chdir,
    StartThread,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum IoSubject {
    #[error("{0}")]
    Path(String),
    #[error("{0}")]
    Stream(StandardStream),
    #[error("the terminal")]
    Terminal,
    #[error("a pipe")]
    Pipe,
    #[error("the pipeline anchor")]
    PipelineAnchor,
    #[error("thread {0:?}")]
    Thread(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum StandardStream {
    Stdin,
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("{}", os(*.kind, .detail.as_deref()))]
pub struct OsFailure {
    pub kind: IoKind,
    pub raw: Option<i32>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
#[strum(serialize_all = "kebab-case")]
pub enum IoKind {
    NotFound,
    PermissionDenied,
    ConnectionRefused,
    ConnectionReset,
    HostUnreachable,
    NetworkUnreachable,
    ConnectionAborted,
    NotConnected,
    AddrInUse,
    AddrNotAvailable,
    NetworkDown,
    BrokenPipe,
    AlreadyExists,
    WouldBlock,
    NotADirectory,
    IsADirectory,
    DirectoryNotEmpty,
    ReadOnlyFilesystem,
    StaleNetworkFileHandle,
    InvalidInput,
    InvalidData,
    TimedOut,
    WriteZero,
    StorageFull,
    NotSeekable,
    QuotaExceeded,
    FileTooLarge,
    ResourceBusy,
    ExecutableFileBusy,
    Deadlock,
    CrossesDevices,
    TooManyLinks,
    InvalidFilename,
    ArgumentListTooLong,
    Interrupted,
    Unsupported,
    UnexpectedEof,
    OutOfMemory,
    Other,
    /// Not publicly matchable on the selected stable toolchain, or a future kind.
    Unclassified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum OwnAct {
    Open,
    Make,
    Read,
    Write,
    Sync,
    Rename,
    Remove,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
#[strum(serialize_all = "kebab-case")]
pub enum KernelReply {
    MacosAttributes,
    WindowsInformation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
#[strum(serialize_all = "kebab-case")]
pub enum WindowsPathOperation {
    StoredName,
    Rename,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
#[allow(
    clippy::enum_variant_names,
    reason = "names match Win32 FILE_INFORMATION_CLASS identifiers and their encoded labels"
)]
#[strum(serialize_all = "kebab-case")]
pub enum WindowsInformationClass {
    FileNormalizedNameInfo,
    FileRenameInformationEx,
    FileDispositionInformationEx,
}

/// Context is outermost first; rendering folds it right-to-left around the leaf.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct IoCause {
    pub context: Vec<IoContext>,
    pub leaf: Box<IoLeaf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum IoContext {
    Path(PathIoContext),
    Owned {
        act: OwnAct,
        at: String,
        to: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum PathIoContext {
    StoredNameRead(String),
    UnsafeScopedInheritance,
    Dangling(String),
    Unsynced(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum IoLeaf {
    #[error("{0}")]
    Os(OsFailure),
    #[error("{0}")]
    Path(PathIoLeaf),
    #[error("{0}")]
    Owned(OwnLeaf),
    #[error("write aborted; the committed prefix is unknown: {0}")]
    WriteAbortedUnknownPrefix(OsFailure),
    #[error("state was left torn by a failed mutation")]
    Torn,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum OwnLeaf {
    #[datum("no-base")]
    #[error("no {} directory: {} is not an absolute path, and this process has no home directory; set HOME (or {}) and run it again", <&str>::from(*.0), .0.env_var(), .0.env_var())]
    NoXdgBaseDir(XdgKind),
    #[error(
        "{0} is a relative path, and this process has no working directory to read it against: give an absolute path"
    )]
    NoCwd(String),
    #[error(
        "{0} is a link, and a program's own files are written through no link: remove the link, and it will be made again"
    )]
    Linked(String),
    #[error(
        "{at} is a link to {to}, which is not there: restore it (is the dotfiles checkout present?) or remove the link"
    )]
    Dangling { at: String, to: String },
    #[error("{at} is not under {root}, where this program keeps its own: move it there to use it")]
    Outside { at: String, root: String },
    #[error("could not {act} {at} as JSON: {cause}")]
    Json {
        act: OwnAct,
        at: String,
        cause: OwnJsonCause,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum OwnJsonCause {
    #[error("syntax: {0}")]
    Syntax(JsonSyntaxFailure),
    #[error("decode: {0}")]
    Decode(DecodeFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum PathIoLeaf {
    #[error("its directory is not writable")]
    DirectoryNotWritable,
    #[error("you may not give the file that would replace it the same owner (uid {0})")]
    OwnerNotKept(u32),
    #[error("the file is not held open")]
    NotHeld,
    #[error("not a regular file")]
    NotRegular,
    #[error("it is larger than 64 MiB, the most that ral reads whole")]
    TooLarge,
    #[error("a symbolic link has no file data of its own")]
    LinkHasNoData,
    #[error("a filesystem root is not an entry in a parent directory")]
    RootHasNoEntry,
    #[error("updating requires a held regular file")]
    UpdateNeedsHeldFile,
    #[error("a special file must be written in place, not replaced")]
    SpecialFileNotReplaceable,
    #[error("the file changed while it was being edited; read it again and retry")]
    ChangedSinceRead,
    #[error("{0} is not a directory")]
    NotDirectory(String),
    #[error("{0} is not a symbolic link")]
    NotLink(String),
    #[error("a path walk requires an absolute path")]
    RelativeWalk,
    #[error("the path's root could not be parsed")]
    MalformedRoot,
    #[error("the symbolic link has an empty target")]
    EmptyLinkTarget,
    #[error("the path walk's vetting policy refused this step")]
    VettingRefused,
    #[error("{0} must be an absolute path")]
    AbsoluteRequired(String),
    #[error("entry name: name: {name}, cause: {cause}")]
    EntryName {
        name: String,
        cause: EntryNameFailure,
    },
    #[error("the path must name a file entry in a parent directory")]
    NoFileEntry,
    #[error("the directory changed during resolution; the replacement was refused; retry")]
    DirectoryChanged,
    #[error("entry {0} changed during resolution; retry")]
    EntryMoved(String),
    #[error(
        "requested {requested}, but the filesystem answered {answered} and no held identity can verify its stored name"
    )]
    StoredNameUnheld { requested: String, answered: String },
    #[error("cannot determine the stored name for {name}: {} reach the same object", plural(.spellings.to_u64(), "spelling"))]
    StoredNameAmbiguous { name: String, spellings: Count },
    #[error("permission to traverse directory {0} was denied")]
    Untraversable(String),
    #[error(
        "private workspace ancestors must be owned by the current user or root, with no group/other write permission unless sticky"
    )]
    PrivateAncestorOwnerOrMode,
    #[error(
        "the private workspace must be owned by the current user with no group/other permissions"
    )]
    PrivateDirectoryOwnerOrMode,
    #[error("the private workspace and its ancestors must have no extended ACL entries")]
    ExtendedAcl,
    #[error("no protected ACL inheritance boundary was found within {}", plural(.0.to_u64(), "ancestor"))]
    NoProtectedBoundary(Count),
    #[error("the private workspace and its ancestors must be directories, not reparse points")]
    ScopedDirectoryReparse,
    #[error(
        "the private workspace must be owned by the current user with a protected DACL granting only that user full control, inheritable by files and directories"
    )]
    OwnerOnlyDaclMismatch,
    #[error(
        "private workspace ancestors must be owned by the current user, SYSTEM or Administrators and have a non-null DACL; only those principals may be granted DELETE, FILE_DELETE_CHILD, WRITE_DAC, WRITE_OWNER or GENERIC_ALL; effective ACEs must be ordinary allow or deny entries"
    )]
    UnsafeAncestorDacl,
    #[error("kernel reply short: {0}")]
    KernelReplyShort(KernelReply),
    #[error("volume attributes unsupported: required: {required}, returned: {returned}")]
    VolumeAttributesUnsupported { required: u32, returned: u32 },
    #[error("missing path terminator")]
    MissingPathTerminator,
    #[error("unsupported reparse tag: {0}")]
    UnsupportedReparseTag(u32),
    #[error("required information class: operation: {operation}, class: {class}, cause: {cause}")]
    RequiredInformationClass {
        operation: WindowsPathOperation,
        class: WindowsInformationClass,
        cause: OsFailure,
    },
    #[error(
        "too many levels of symbolic links{}",
        .0.as_ref().map_or_else(String::new, |at| format!(" at {at}"))
    )]
    Loop(Option<String>),
}

fn action(operation: IoOperation, subject: &IoSubject) -> String {
    match (operation, subject) {
        (IoOperation::StartThread, IoSubject::Thread(name)) => format!("start thread {name:?}"),
        _ => format!("{operation} {subject}"),
    }
}

impl IoFailure {
    /// A `~` or `xdg:` met as a name, and not found, was likely quoted. A file
    /// that cannot be replaced can still be written in place.
    pub(super) fn advice(&self) -> Vec<String> {
        let IoSubject::Path(path) = &self.subject else {
            return Vec::new();
        };
        if let IoLeaf::Path(PathIoLeaf::OwnerNotKept(_)) = self.cause.leaf.as_ref() {
            return vec![
                "`>` and the edit tools replace a file by a new one; `>~` writes into the old one, \
                 which keeps its owner"
                    .into(),
            ];
        }
        let abbreviated = path
            .trim_matches(['"', '\'', '#'])
            .split(['/', '\\'])
            .any(|name| name == "~" || name.starts_with("xdg:"));
        let absent =
            matches!(self.cause.leaf.as_ref(), IoLeaf::Os(os) if os.kind == IoKind::NotFound);
        if !(abbreviated && absent) {
            return Vec::new();
        }
        vec![
            "a `~` or `xdg:` in a string is text: write the path bare, as `~/notes.txt`, or, where it \
             needs quotes, as `\"!{home}/my notes.txt\"` (`xdg:` names are config, data, cache, \
             state, bin)"
                .into(),
        ]
    }
}

fn os(kind: IoKind, detail: Option<&str>) -> String {
    match kind {
        IoKind::NotFound => "no such file or directory".into(),
        IoKind::PermissionDenied => "permission denied".into(),
        _ => detail.map_or_else(|| kind.to_string(), Into::into),
    }
}

impl std::fmt::Display for IoCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let said = self
            .context
            .iter()
            .enumerate()
            .rev()
            .fold(self.leaf.to_string(), |inner, (index, context)| match context {
                IoContext::Path(context) => match context {
                    PathIoContext::StoredNameRead(name) => {
                        format!("could not read stored name {name}: {inner}")
                    }
                    PathIoContext::UnsafeScopedInheritance => {
                        format!("unsafe scoped inheritance: {inner}")
                    }
                    PathIoContext::Dangling(target) => {
                        format!("dangling link to {target}: {inner}")
                    }
                    PathIoContext::Unsynced(at) => {
                        format!("change at {at} was not synced: {inner}")
                    }
                },
                IoContext::Owned { act, at, to } => {
                    let os = match self.leaf.as_ref() {
                        IoLeaf::Os(cause) if index + 1 == self.context.len() => Some(cause.kind),
                        _ => None,
                    };
                    match (act, to, os) {
                        (OwnAct::Make, _, Some(IoKind::AlreadyExists)) => format!(
                            "{at} already exists, and is never overwritten: choose another name"
                        ),
                        (
                            OwnAct::Write,
                            Some(to),
                            Some(IoKind::PermissionDenied | IoKind::ReadOnlyFilesystem),
                        ) => format!(
                            "could not write {at}: it is a link to {to}, which cannot be changed ({inner}); change it where it is generated (home-manager, for one), or replace the link with a file"
                        ),
                        _ => format!("could not {act} {at}: {inner}"),
                    }
                }
            });
        f.write_str(&said)
    }
}

impl std::error::Error for IoCause {}

impl IoCause {
    pub fn new(leaf: IoLeaf) -> Self {
        Self {
            context: Vec::new(),
            leaf: Box::new(leaf),
        }
    }

    pub fn at(mut self, context: IoContext) -> Self {
        self.context.insert(0, context);
        self
    }
}

impl From<PoisonedLock> for IoCause {
    fn from(_: PoisonedLock) -> Self {
        Self::new(IoLeaf::Torn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_context_is_kept_outermost_first() {
        let inner = IoContext::Path(PathIoContext::UnsafeScopedInheritance);
        let outer = IoContext::Owned {
            act: OwnAct::Read,
            at: r#""/owned""#.into(),
            to: None,
        };
        let cause = IoCause::new(IoLeaf::Torn);
        let cause = cause.at(inner.clone()).at(outer.clone());
        assert_eq!(cause.context, [outer, inner]);
    }
}
