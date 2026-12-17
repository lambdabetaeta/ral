//! Portable I/O failure facts.

use super::decode::{DecodeFailure, JsonEncodeFailure};
use super::shared::{Count, EntryNameFailure, JsonSyntaxFailure};
use crate::path::XdgKind;
use crate::sync::Torn;
use crate::{label, record, variant};
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoFailure {
    pub operation: IoOperation,
    pub subject: IoSubject,
    pub cause: IoCause,
}
record!(IoFailure {
    operation: "operation",
    subject: "subject",
    cause: "cause"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum IoOperation {
    Open,
    Read,
    Write,
    Append,
    Stage,
    Sync,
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
label!(IoOperation);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IoSubject {
    Path(String),
    Stream(StandardStream),
    Terminal,
    Pipe,
    PipelineAnchor,
    Thread(String),
    HostFile(String),
    Unspecified,
}
variant!(IoSubject {
    Path(String): "path",
    Stream(StandardStream): "stream",
    Terminal: "terminal",
    Pipe: "pipe",
    PipelineAnchor: "pipeline-anchor",
    Thread(String): "thread",
    HostFile(String): "host-file",
    Unspecified: "unspecified",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum StandardStream {
    Stdin,
    Stdout,
    Stderr,
}
label!(StandardStream);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsFailure {
    pub kind: IoKind,
    pub raw: Option<i32>,
    pub detail: Option<String>,
}
record!(OsFailure {
    kind: "kind",
    raw: "raw",
    detail: "detail"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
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
label!(IoKind);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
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
label!(OwnAct);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum KernelReply {
    MacosAttributes,
    WindowsInformation,
}
label!(KernelReply);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum WindowsPathOperation {
    StoredName,
    Rename,
    Remove,
}
label!(WindowsPathOperation);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
#[allow(
    clippy::enum_variant_names,
    reason = "names match Win32 FILE_INFORMATION_CLASS identifiers and their wire labels"
)]
pub enum WindowsInformationClass {
    FileNormalizedNameInfo,
    FileRenameInformationEx,
    FileDispositionInformationEx,
}
label!(WindowsInformationClass);

/// Context is outermost first; rendering folds it right-to-left around the leaf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoCause {
    pub context: Vec<IoContext>,
    pub leaf: Box<IoLeaf>,
}
record!(IoCause {
    context: "context",
    leaf: "leaf"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IoContext {
    Path(PathIoContext),
    Owned {
        act: OwnAct,
        at: String,
        to: Option<String>,
    },
}
variant!(IoContext {
    Path(PathIoContext): "path",
    Owned { act: "act", at: "at", to: "to" }: "owned",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathIoContext {
    StoredNameRead(String),
    UnsafeScopedInheritance,
    Dangling(String),
    Unsynced(String),
}
variant!(PathIoContext {
    StoredNameRead(String): "stored-name-read",
    UnsafeScopedInheritance: "unsafe-scoped-inheritance",
    Dangling(String): "dangling",
    Unsynced(String): "unsynced",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IoLeaf {
    Os(OsFailure),
    Path(PathIoLeaf),
    Owned(OwnLeaf),
    WriteAbortedUnknownPrefix(OsFailure),
    Torn,
    JsonEncoding(JsonEncodeFailure),
}
variant!(IoLeaf {
    Os(OsFailure): "os",
    Path(PathIoLeaf): "path",
    Owned(OwnLeaf): "owned",
    WriteAbortedUnknownPrefix(OsFailure): "write-aborted-unknown-prefix",
    Torn: "torn",
    JsonEncoding(JsonEncodeFailure): "json-encoding",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnLeaf {
    NoBase(XdgKind),
    NoCwd(String),
    Linked(String),
    Dangling {
        at: String,
        to: String,
    },
    Outside {
        at: String,
        root: String,
    },
    Json {
        act: OwnAct,
        at: String,
        cause: OwnJsonCause,
    },
}
variant!(OwnLeaf {
    NoBase(XdgKind): "no-base",
    NoCwd(String): "no-cwd",
    Linked(String): "linked",
    Dangling { at: "at", to: "to" }: "dangling",
    Outside { at: "at", root: "root" }: "outside",
    Json { act: "act", at: "at", cause: "cause" }: "json",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnJsonCause {
    Syntax(JsonSyntaxFailure),
    Decode(DecodeFailure),
    Encode(JsonEncodeFailure),
}
variant!(OwnJsonCause {
    Syntax(JsonSyntaxFailure): "syntax",
    Decode(DecodeFailure): "decode",
    Encode(JsonEncodeFailure): "encode",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathIoLeaf {
    DirectoryNotWritable,
    NotHeld,
    LinkHasNoData,
    RootHasNoEntry,
    UpdateNeedsHeldFile,
    SpecialFileNotReplaceable,
    NotDirectory(String),
    NotLink(String),
    RelativeWalk,
    MalformedRoot,
    MoreThanRoot(String),
    ParentInPosition(String),
    NonCanonicalPosition(String),
    EmptyLinkTarget,
    VettingRefused,
    AbsoluteRequired(String),
    EntryName {
        name: String,
        cause: EntryNameFailure,
    },
    NoFileEntry,
    DirectoryChanged,
    EntryMoved(String),
    StoredNameUnheld {
        requested: String,
        answered: String,
    },
    StoredNameAmbiguous {
        name: String,
        spellings: Count,
    },
    Untraversable(String),
    PrivateAncestorOwnerOrMode,
    PrivateDirectoryOwnerOrMode,
    ExtendedAcl,
    NoProtectedBoundary(Count),
    ScopedDirectoryReparse,
    OwnerOnlyDaclMismatch,
    UnsafeAncestorDacl,
    KernelReplyShort(KernelReply),
    VolumeAttributesUnsupported {
        required: u32,
        returned: u32,
    },
    MissingPathTerminator,
    UnsupportedReparseTag(u32),
    RequiredInformationClass {
        operation: WindowsPathOperation,
        class: WindowsInformationClass,
        cause: OsFailure,
    },
    Loop(Option<String>),
}
variant!(PathIoLeaf {
    DirectoryNotWritable: "directory-not-writable",
    NotHeld: "not-held",
    LinkHasNoData: "link-has-no-data",
    RootHasNoEntry: "root-has-no-entry",
    UpdateNeedsHeldFile: "update-needs-held-file",
    SpecialFileNotReplaceable: "special-file-not-replaceable",
    NotDirectory(String): "not-directory",
    NotLink(String): "not-link",
    RelativeWalk: "relative-walk",
    MalformedRoot: "malformed-root",
    MoreThanRoot(String): "more-than-root",
    ParentInPosition(String): "parent-in-position",
    NonCanonicalPosition(String): "non-canonical-position",
    EmptyLinkTarget: "empty-link-target",
    VettingRefused: "vetting-refused",
    AbsoluteRequired(String): "absolute-required",
    EntryName { name: "name", cause: "cause" }: "entry-name",
    NoFileEntry: "no-file-entry",
    DirectoryChanged: "directory-changed",
    EntryMoved(String): "entry-moved",
    StoredNameUnheld { requested: "requested", answered: "answered" }: "stored-name-unheld",
    StoredNameAmbiguous { name: "name", spellings: "spellings" }: "stored-name-ambiguous",
    Untraversable(String): "untraversable",
    PrivateAncestorOwnerOrMode: "private-ancestor-owner-or-mode",
    PrivateDirectoryOwnerOrMode: "private-directory-owner-or-mode",
    ExtendedAcl: "extended-acl",
    NoProtectedBoundary(Count): "no-protected-boundary",
    ScopedDirectoryReparse: "scoped-directory-reparse",
    OwnerOnlyDaclMismatch: "owner-only-dacl-mismatch",
    UnsafeAncestorDacl: "unsafe-ancestor-dacl",
    KernelReplyShort(KernelReply): "kernel-reply-short",
    VolumeAttributesUnsupported { required: "required", returned: "returned" }: "volume-attributes-unsupported",
    MissingPathTerminator: "missing-path-terminator",
    UnsupportedReparseTag(u32): "unsupported-reparse-tag",
    RequiredInformationClass {
        operation: "operation",
        class: "class",
        cause: "cause",
    }: "required-information-class",
    Loop(Option<String>): "loop",
});

impl IoFailure {
    pub(super) fn describe(&self) -> String {
        let action = match (&self.operation, &self.subject) {
            (IoOperation::StartThread, IoSubject::Thread(name)) => format!("start thread {name:?}"),
            (operation, subject) => format!("{} {}", operation.describe(), subject.describe()),
        };
        format!("could not {action}: {}", self.cause.describe())
    }
}

impl IoOperation {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl IoSubject {
    fn describe(&self) -> String {
        match self {
            Self::Path(path) => path.clone(),
            Self::HostFile(path) => format!("{path:?}"),
            Self::Stream(stream) => stream.describe(),
            Self::Terminal => "the terminal".into(),
            Self::Pipe => "a pipe".into(),
            Self::PipelineAnchor => "the pipeline anchor".into(),
            Self::Thread(name) => format!("thread {name:?}"),
            Self::Unspecified => "I/O".into(),
        }
    }
}

impl StandardStream {
    pub(super) fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl OsFailure {
    pub(super) fn describe(&self) -> String {
        match self.kind {
            IoKind::NotFound => "no such file or directory".into(),
            IoKind::PermissionDenied => "permission denied".into(),
            _ => self.detail.clone().unwrap_or_else(|| self.kind.describe()),
        }
    }
}

impl IoKind {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl OwnAct {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl KernelReply {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl WindowsPathOperation {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl WindowsInformationClass {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl IoCause {
    pub fn describe(&self) -> String {
        self.context
            .iter()
            .enumerate()
            .rev()
            .fold(self.leaf.describe(), |inner, (index, context)| match context {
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
                        _ => format!("could not {} {at}: {inner}", act.describe()),
                    }
                }
            })
    }
}

impl IoLeaf {
    fn describe(&self) -> String {
        match self {
            Self::Os(cause) => cause.describe(),
            Self::Path(cause) => cause.describe(),
            Self::Owned(cause) => cause.describe(),
            Self::WriteAbortedUnknownPrefix(cause) => format!(
                "write aborted; the committed prefix is unknown: {}",
                cause.describe()
            ),
            Self::Torn => "state was left torn by a failed mutation".into(),
            Self::JsonEncoding(cause) => cause.describe(),
        }
    }
}

impl OwnLeaf {
    fn describe(&self) -> String {
        match self {
            Self::NoBase(kind) => format!(
                "no {} directory: {} is not an absolute path, and this process has no home directory; set HOME (or {}) and run it again",
                <&str>::from(*kind),
                kind.env_var(),
                kind.env_var()
            ),
            Self::NoCwd(at) => format!(
                "{at} is a relative path, and this process has no working directory to read it against: give an absolute path"
            ),
            Self::Linked(at) => format!(
                "{at} is a link, and a program's own files are written through no link: remove the link, and it will be made again"
            ),
            Self::Dangling { at, to } => format!(
                "{at} is a link to {to}, which is not there: restore it (is the dotfiles checkout present?) or remove the link"
            ),
            Self::Outside { at, root } => format!(
                "{at} is not under {root}, where this program keeps its own: move it there to use it"
            ),
            Self::Json { act, at, cause } => format!(
                "could not {} {at} as JSON: {}",
                act.describe(),
                cause.describe()
            ),
        }
    }
}

impl OwnJsonCause {
    fn describe(&self) -> String {
        match self {
            Self::Syntax(value) => format!("syntax: {}", value.describe()),
            Self::Decode(value) => format!("decode: {}", value.describe()),
            Self::Encode(value) => format!("encode: {}", value.describe()),
        }
    }
}

impl PathIoLeaf {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::DirectoryNotWritable => "its directory is not writable".to_owned(),
            Self::NotHeld => "the file is not held open".to_owned(),
            Self::LinkHasNoData => "a symbolic link has no file data of its own".to_owned(),
            Self::RootHasNoEntry => "a filesystem root is not an entry in a parent directory".to_owned(),
            Self::UpdateNeedsHeldFile => "updating requires a held regular file".to_owned(),
            Self::SpecialFileNotReplaceable => "a special file must be written in place, not replaced".to_owned(),
            Self::NotDirectory(value) => format!("{value} is not a directory"),
            Self::NotLink(value) => format!("{value} is not a symbolic link"),
            Self::RelativeWalk => "a path walk requires an absolute path".to_owned(),
            Self::MalformedRoot => "the path's root could not be parsed".to_owned(),
            Self::MoreThanRoot(value) => format!("{value} contains path components after its root; only a root is allowed"),
            Self::ParentInPosition(value) => format!("{value} contains '..' where a canonical position is required"),
            Self::NonCanonicalPosition(value) => {
                format!("{value} is not a canonical position")
            }
            Self::EmptyLinkTarget => "the symbolic link has an empty target".to_owned(),
            Self::VettingRefused => "the path walk's vetting policy refused this step".to_owned(),
            Self::AbsoluteRequired(value) => format!("{value} must be an absolute path"),
            Self::EntryName { name, cause } => {
                format!("entry name: name: {name}, cause: {}", cause.describe())
            }
            Self::NoFileEntry => "the path must name a file entry in a parent directory".to_owned(),
            Self::DirectoryChanged => "the directory changed during resolution; the replacement was refused; retry".to_owned(),
            Self::EntryMoved(value) => format!("entry {value} changed during resolution; retry"),
            Self::StoredNameUnheld {
                requested,
                answered,
            } => format!(
                "requested {requested}, but the filesystem answered {answered} and no held identity can verify its stored name"
            ),
            Self::StoredNameAmbiguous { name, spellings } => format!(
                "cannot determine the stored name for {name}: {} reach the same object",
                crate::text::plural(spellings.to_u64(), "spelling")
            ),
            Self::Untraversable(value) => format!("permission to traverse directory {value} was denied"),
            Self::PrivateAncestorOwnerOrMode => "private workspace ancestors must be owned by the current user or root, with no group/other write permission unless sticky".to_owned(),
            Self::PrivateDirectoryOwnerOrMode => "the private workspace must be owned by the current user with no group/other permissions".to_owned(),
            Self::ExtendedAcl => "the private workspace and its ancestors must have no extended ACL entries".to_owned(),
            Self::NoProtectedBoundary(limit) => format!(
                "no protected ACL inheritance boundary was found within {}",
                crate::text::plural(limit.to_u64(), "ancestor")
            ),
            Self::ScopedDirectoryReparse => "the private workspace and its ancestors must be directories, not reparse points".to_owned(),
            Self::OwnerOnlyDaclMismatch => "the private workspace must be owned by the current user with a protected DACL granting only that user full control, inheritable by files and directories".to_owned(),
            Self::UnsafeAncestorDacl => "private workspace ancestors must be owned by the current user, SYSTEM or Administrators and have a non-null DACL; only those principals may be granted DELETE, FILE_DELETE_CHILD, WRITE_DAC, WRITE_OWNER or GENERIC_ALL; effective ACEs must be ordinary allow or deny entries".to_owned(),
            Self::KernelReplyShort(value) => format!("kernel reply short: {}", value.describe()),
            Self::VolumeAttributesUnsupported { required, returned } => {
                format!("volume attributes unsupported: required: {required}, returned: {returned}")
            }
            Self::MissingPathTerminator => "missing path terminator".to_owned(),
            Self::UnsupportedReparseTag(value) => {
                format!("unsupported reparse tag: {value}")
            }
            Self::RequiredInformationClass {
                operation,
                class,
                cause,
            } => format!(
                "required information class: operation: {}, class: {}, cause: {}",
                operation.describe(),
                class.describe(),
                cause.describe()
            ),
            Self::Loop(at) => at.as_ref().map_or_else(
                || "too many levels of symbolic links".to_owned(),
                |at| format!("too many levels of symbolic links at {at}"),
            ),
        }
    }
}

label!(XdgKind);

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

impl From<Torn> for IoCause {
    fn from(_: Torn) -> Self {
        Self::new(IoLeaf::Torn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::Datum;

    #[test]
    fn boxed_io_leaf_preserves_datum_context_order_and_json_equality() {
        let leaf = IoLeaf::Path(PathIoLeaf::NotHeld);
        let inner = IoContext::Path(PathIoContext::UnsafeScopedInheritance);
        let outer = IoContext::Owned {
            act: OwnAct::Read,
            at: r#""/owned""#.into(),
            to: None,
        };
        let cause = IoCause::new(leaf.clone())
            .at(inner.clone())
            .at(outer.clone());
        assert_eq!(cause.context, [outer, inner]);
        assert_eq!(*cause.leaf, leaf);
        let expected = crate::data::FOValue::Map {
            entries: vec![
                ("context".into(), cause.context.clone().encode()),
                ("leaf".into(), leaf.encode()),
            ]
            .into(),
        };
        assert_eq!(cause.clone().encode(), expected);
        assert_eq!(IoCause::decode(&expected), Ok(cause.clone()));
        let bytes = crate::data::json::to_datum_vec(&cause);
        assert_eq!(
            crate::data::json::from_datum_slice::<IoCause>(&bytes),
            Ok(cause.clone())
        );
        assert_eq!(
            IoCause::decode(&expected).unwrap().describe(),
            cause.describe()
        );
    }
}
