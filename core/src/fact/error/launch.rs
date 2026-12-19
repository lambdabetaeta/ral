//! Portable launch failure facts.

use super::decode::JsonInputFailure;
use super::io::{IoCause, OsFailure, StandardStream};
use super::shared::Count;
use crate::{label, record, variant};
use strum::{IntoStaticStr, VariantArray};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchFailure {
    Unavailable(UnavailableFailure),
    Prepare(PrepareFailure),
    Pin(PinFailure),
    Projection(ProjectionFailure),
    Parcel(ParcelFailure),
    Ruleset(RulesetFailure),
    Filter(FilterFailure),
    Warrant(WarrantFailure),
    Seatbelt(SeatbeltFailure),
    Dacl(DaclFailure),
    Budget(BudgetFailure),
    Jail(JailFailure),
    Domain(DomainFailure),
    DetachInDomain(String),
    Launcher(LauncherFailure),
    BatchImage(String),
    DetachedPid {
        program: String,
        cause: DetachedPidCause,
    },
}
variant!(LaunchFailure {
    Unavailable(UnavailableFailure): "unavailable",
    Prepare(PrepareFailure): "prepare",
    Pin(PinFailure): "pin",
    Projection(ProjectionFailure): "projection",
    Parcel(ParcelFailure): "parcel",
    Ruleset(RulesetFailure): "ruleset",
    Filter(FilterFailure): "filter",
    Warrant(WarrantFailure): "warrant",
    Seatbelt(SeatbeltFailure): "seatbelt",
    Dacl(DaclFailure): "dacl",
    Budget(BudgetFailure): "budget",
    Jail(JailFailure): "jail",
    Domain(DomainFailure): "domain",
    DetachInDomain(String): "detach-in-domain",
    Launcher(LauncherFailure): "launcher",
    BatchImage(String): "batch-image",
    DetachedPid { program: "program", cause: "cause" }: "detached-pid",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum BinaryRole {
    Ral,
    Bwrap,
}
label!(BinaryRole);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeStatus {
    Exited(i32),
    Signaled(i32),
}
variant!(NativeStatus {
    Exited(i32): "exited",
    Signaled(i32): "signaled",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnavailableFailure {
    MissingBootPin(BinaryRole),
    Unsupported(UnsupportedConfinement),
    BwrapProbe {
        binary: String,
        cause: BwrapProbeFailure,
    },
    Kernel(KernelFeatureFailure),
}
variant!(UnavailableFailure {
    MissingBootPin(BinaryRole): "missing-boot-pin",
    Unsupported(UnsupportedConfinement): "unsupported",
    BwrapProbe { binary: "binary", cause: "cause" }: "bwrap-probe",
    Kernel(KernelFeatureFailure): "kernel",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedConfinement {
    WindowsEveryPath { excluding: bool },
    WindowsAllowanceExclusion { granted: String, denied: String },
}
variant!(UnsupportedConfinement {
    WindowsEveryPath { excluding: "excluding" }: "windows-every-path",
    WindowsAllowanceExclusion { granted: "granted", denied: "denied" }: "windows-allowance-exclusion",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BwrapProbeFailure {
    Prepare(PrepareFailure),
    Spawn(OsFailure),
    Exited {
        status: NativeStatus,
        stderr: Option<String>,
    },
    RootOpen(ProjectionOpenFailure),
    RootAbsent,
    Lend(ParcelFailure),
    RedirectedDestinationAccepted,
}
variant!(BwrapProbeFailure {
    Prepare(PrepareFailure): "prepare",
    Spawn(OsFailure): "spawn",
    Exited { status: "status", stderr: "stderr" }: "exited",
    RootOpen(ProjectionOpenFailure): "root-open",
    RootAbsent: "root-absent",
    Lend(ParcelFailure): "lend",
    RedirectedDestinationAccepted: "redirected-destination-accepted",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelFeatureFailure {
    LandlockAbsent,
    LandlockProbe(OsFailure),
    CloseRangeAbsent,
    GroupPidfd(OsFailure),
}
variant!(KernelFeatureFailure {
    LandlockAbsent: "landlock-absent",
    LandlockProbe(OsFailure): "landlock-probe",
    CloseRangeAbsent: "close-range-absent",
    GroupPidfd(OsFailure): "group-pidfd",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareFailure {
    pub step: PrepareStep,
    pub subject: PrepareSubject,
    pub cause: PrepareCause,
}
record!(PrepareFailure {
    step: "step",
    subject: "subject",
    cause: "cause"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum PrepareStep {
    Stdio,
    MergeStderr,
    CapturePayloadStreams,
    Argv,
    Application,
    Environment,
    WorkingDirectory,
    AttributeList,
    HandleList,
    SecurityCapabilities,
    HandleInheritance,
    SessionLimit,
    GrantLimit,
    Group,
    SignalReset,
    ReadinessMark,
    DetachedFork,
    DetachedSession,
    DetachedHandshake,
    Job,
    JobKillOnClose,
    AssignJob,
    ResumeThread,
    TerminalHandover,
    AppContainerProfileCreate,
    NetworkCapabilitySids,
    FilesystemCapabilitySid,
    SidString,
}
label!(PrepareStep);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareSubject {
    Program(String),
    Stream(StandardStream),
    Argument(Count),
    EnvironmentKey(String),
    EnvironmentValue(String),
    Path(String),
    Group(Count),
    SessionLimit(SessionLimit),
    GrantLimit(GrantLimit),
    Capability(String),
    Child,
}
variant!(PrepareSubject {
    Program(String): "program",
    Stream(StandardStream): "stream",
    Argument(Count): "argument",
    EnvironmentKey(String): "environment-key",
    EnvironmentValue(String): "environment-value",
    Path(String): "path",
    Group(Count): "group",
    SessionLimit(SessionLimit): "session-limit",
    GrantLimit(GrantLimit): "grant-limit",
    Capability(String): "capability",
    Child: "child",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum SessionLimit {
    OpenFiles,
    CoreBytes,
    StackBytes,
}
label!(SessionLimit);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum GrantLimit {
    CoreBytes,
    Processes,
}
label!(GrantLimit);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareCause {
    Io(Box<IoCause>),
    Invalid(PrepareInvalid),
    Hresult(i32),
}
variant!(PrepareCause {
    Io(Box<IoCause>): "io",
    Invalid(PrepareInvalid): "invalid",
    Hresult(i32): "hresult",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareInvalid {
    Nul,
    NoCapabilitySid(String),
    ProfileExists,
}
variant!(PrepareInvalid {
    Nul: "nul",
    NoCapabilitySid(String): "no-capability-sid",
    ProfileExists: "profile-exists",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinFailure {
    pub role: BinaryRole,
    pub spelling: Option<String>,
    pub cause: PinCause,
}
record!(PinFailure {
    role: "role",
    spelling: "spelling",
    cause: "cause"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinCause {
    Unavailable,
    VerificationWalk(Box<IoCause>),
    ChangedIdentity,
    CurrentNameRead(Box<IoCause>),
    CurrentExecutableRead(Box<IoCause>),
    RelativePath,
}
variant!(PinCause {
    Unavailable: "unavailable",
    VerificationWalk(Box<IoCause>): "verification-walk",
    ChangedIdentity: "changed-identity",
    CurrentNameRead(Box<IoCause>): "current-name-read",
    CurrentExecutableRead(Box<IoCause>): "current-executable-read",
    RelativePath: "relative-path",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionFailure {
    UnrenderablePath(String),
    PinnedDirectoryRedirected {
        granted: String,
        reached: String,
    },
    Open(ProjectionOpenFailure),
    Resolve {
        path: String,
        cause: Box<IoCause>,
    },
    Carve {
        path: String,
        step: CarveStep,
        cause: Box<IoCause>,
    },
    CopyHandle {
        path: String,
        cause: Box<IoCause>,
    },
    HiddenWorkingDirectory {
        cwd: String,
        exclusion: String,
    },
    ProcExcluded(String),
}
variant!(ProjectionFailure {
    UnrenderablePath(String): "unrenderable-path",
    PinnedDirectoryRedirected { granted: "granted", reached: "reached" }: "pinned-directory-redirected",
    Open(ProjectionOpenFailure): "open",
    Resolve { path: "path", cause: "cause" }: "resolve",
    Carve { path: "path", step: "step", cause: "cause" }: "carve",
    CopyHandle { path: "path", cause: "cause" }: "copy-handle",
    HiddenWorkingDirectory { cwd: "cwd", exclusion: "exclusion" }: "hidden-working-directory",
    ProcExcluded(String): "proc-excluded",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionOpenFailure {
    Linked(String),
    Failed { path: String, cause: Box<IoCause> },
}
variant!(ProjectionOpenFailure {
    Linked(String): "linked",
    Failed { path: "path", cause: "cause" }: "failed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum CarveStep {
    OpenDirectory,
    ListDirectory,
    LocateEntry,
}
label!(CarveStep);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParcelFailure {
    pub role: ParcelRole,
    pub step: ParcelStep,
    pub cause: ParcelCause,
}
record!(ParcelFailure {
    role: "role",
    step: "step",
    cause: "cause"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParcelRole {
    Warrant,
    Seccomp,
    BwrapArgs,
    ReportSocket,
    Trampoline,
    Ruleset,
    Bind(String),
    PayloadStream(StandardStream),
    EnvelopeNullStreams,
    EnvelopeDiagnostics,
}
variant!(ParcelRole {
    Warrant: "warrant",
    Seccomp: "seccomp",
    BwrapArgs: "bwrap-args",
    ReportSocket: "report-socket",
    Trampoline: "trampoline",
    Ruleset: "ruleset",
    Bind(String): "bind",
    PayloadStream(StandardStream): "payload-stream",
    EnvelopeNullStreams: "envelope-null-streams",
    EnvelopeDiagnostics: "envelope-diagnostics",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ParcelStep {
    Create,
    Write,
    Seal,
    Rewind,
    ReadBack,
    Lend,
    Keep,
    Lift,
    SetSendBuffer,
    SetReceiveBuffer,
    SetNonblocking,
}
label!(ParcelStep);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParcelCause {
    Io(Box<IoCause>),
    ChangedBytes,
    SocketTooSmall { bytes: Count, cause: Box<IoCause> },
}
variant!(ParcelCause {
    Io(Box<IoCause>): "io",
    ChangedBytes: "changed-bytes",
    SocketTooSmall { bytes: "bytes", cause: "cause" }: "socket-too-small",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulesetFailure {
    Create(OsFailure),
    Admit { name: String, cause: Box<IoCause> },
    Open(ProjectionOpenFailure),
    Restrict(OsFailure),
    MissingFd(i32),
    MissingRoot,
}
variant!(RulesetFailure {
    Create(OsFailure): "create",
    Admit { name: "name", cause: "cause" }: "admit",
    Open(ProjectionOpenFailure): "open",
    Restrict(OsFailure): "restrict",
    MissingFd(i32): "missing-fd",
    MissingRoot: "missing-root",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterFailure {
    Arch {
        architecture: String,
        detail: String,
    },
    Compile(String),
}
variant!(FilterFailure {
    Arch { architecture: "architecture", detail: "detail" }: "arch",
    Compile(String): "compile",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarrantFailure {
    MissingTerminator,
    Magic,
    MissingField(WarrantField),
    Utf8 {
        field: WarrantField,
        valid_up_to: Count,
        error_len: Option<Count>,
    },
    Confinement(String),
    Ownership(String),
    Slot {
        field: HandoffField,
        spelling: String,
    },
    SlotCount(Count),
    DuplicateSlot(i32),
    MissingDescriptor {
        field: HandoffField,
        fd: i32,
    },
    NotReportSocket(i32),
    UnknownImageKind(String),
    InvalidProgram {
        shown: String,
        cause: Box<IoCause>,
    },
    UnknownBundledTool(String),
    ArgumentCountSyntax(String),
    ArgumentCount {
        declared: Count,
        actual: Count,
    },
    Nul(WarrantField),
    Noncanonical,
    Size {
        actual: Count,
        limit: Count,
    },
    Read(Box<IoCause>),
    SealProbe(OsFailure),
    MissingSeals,
    Rewind(OsFailure),
    NotSocket,
    SocketStat(OsFailure),
    StreamInstall {
        stream: StandardStream,
        source: i32,
        cause: OsFailure,
    },
    DescriptorSweep(DescriptorSweepFailure),
}
variant!(WarrantFailure {
    MissingTerminator: "missing-terminator",
    Magic: "magic",
    MissingField(WarrantField): "missing-field",
    Utf8 { field: "field", valid_up_to: "valid-up-to", error_len: "error-len" }: "utf8",
    Confinement(String): "confinement",
    Ownership(String): "ownership",
    Slot { field: "field", spelling: "spelling" }: "slot",
    SlotCount(Count): "slot-count",
    DuplicateSlot(i32): "duplicate-slot",
    MissingDescriptor { field: "field", fd: "fd" }: "missing-descriptor",
    NotReportSocket(i32): "not-report-socket",
    UnknownImageKind(String): "unknown-image-kind",
    InvalidProgram { shown: "shown", cause: "cause" }: "invalid-program",
    UnknownBundledTool(String): "unknown-bundled-tool",
    ArgumentCountSyntax(String): "argument-count-syntax",
    ArgumentCount { declared: "declared", actual: "actual" }: "argument-count",
    Nul(WarrantField): "nul",
    Noncanonical: "noncanonical",
    Size { actual: "actual", limit: "limit" }: "size",
    Read(Box<IoCause>): "read",
    SealProbe(OsFailure): "seal-probe",
    MissingSeals: "missing-seals",
    Rewind(OsFailure): "rewind",
    NotSocket: "not-socket",
    SocketStat(OsFailure): "socket-stat",
    StreamInstall { stream: "stream", source: "source", cause: "cause" }: "stream-install",
    DescriptorSweep(DescriptorSweepFailure): "descriptor-sweep",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarrantField {
    Confinement,
    ImageKind,
    Program,
    Argv0,
    ArgumentCount,
    Ownership,
    Argument(Count),
    BwrapOption(Count),
}
variant!(WarrantField {
    Confinement: "confinement",
    Ownership: "ownership",
    ImageKind: "image-kind",
    Program: "program",
    Argv0: "argv0",
    ArgumentCount: "argument-count",
    Argument(Count): "argument",
    BwrapOption(Count): "bwrap-option",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffField {
    Warrant,
    Report,
    Stream(StandardStream),
    Ruleset,
}
variant!(HandoffField {
    Warrant: "warrant",
    Report: "report",
    Stream(StandardStream): "stream",
    Ruleset: "ruleset",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescriptorSweepFailure {
    CloseRange {
        first: Count,
        last: Count,
        cause: OsFailure,
    },
    SetReportCloexec {
        fd: i32,
        cause: OsFailure,
    },
    BufferTooLarge(Count),
    ListDescriptors(OsFailure),
    PartialDescriptorRecord {
        bytes: Count,
        width: Count,
    },
    CloseDescriptor {
        fd: i32,
        cause: OsFailure,
    },
}
variant!(DescriptorSweepFailure {
    CloseRange { first: "first", last: "last", cause: "cause" }: "close-range",
    SetReportCloexec { fd: "fd", cause: "cause" }: "set-report-cloexec",
    BufferTooLarge(Count): "buffer-too-large",
    ListDescriptors(OsFailure): "list-descriptors",
    PartialDescriptorRecord { bytes: "bytes", width: "width" }: "partial-descriptor-record",
    CloseDescriptor { fd: "fd", cause: "cause" }: "close-descriptor",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatbeltFailure {
    AlreadyConfined(Option<String>),
    Profile(ProjectionFailure),
    Nul,
    Entry {
        cause: OsFailure,
        detail: Option<String>,
    },
}
variant!(SeatbeltFailure {
    AlreadyConfined(Option<String>): "already-confined",
    Profile(ProjectionFailure): "profile",
    Nul: "nul",
    Entry { cause: "cause", detail: "detail" }: "entry",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaclFailure {
    NotLocal(String),
    NotUnicode(String),
    Redirected {
        granted: String,
        at: String,
        target_kind: RedirectedTargetKind,
    },
    WriteDacDenied {
        path: String,
        operation: DaclOperation,
        cause: OsFailure,
    },
    Reachable {
        denied: String,
        at: String,
    },
    AccessCheck {
        operation: AccessCheckOperation,
        cause: OsFailure,
    },
    Win32 {
        path: String,
        operation: DaclOperation,
        cause: DaclWin32Cause,
    },
    StoreIo(Box<IoCause>),
    InvalidSid(SidFailure),
    MutexTimeout {
        path: String,
        timeout_ms: Count,
    },
}
variant!(DaclFailure {
    NotLocal(String): "not-local",
    NotUnicode(String): "not-unicode",
    Redirected { granted: "granted", at: "at", target_kind: "target-kind" }: "redirected",
    WriteDacDenied { path: "path", operation: "operation", cause: "cause" }: "write-dac-denied",
    Reachable { denied: "denied", at: "at" }: "reachable",
    AccessCheck { operation: "operation", cause: "cause" }: "access-check",
    Win32 { path: "path", operation: "operation", cause: "cause" }: "win32",
    StoreIo(Box<IoCause>): "store-io",
    InvalidSid(SidFailure): "invalid-sid",
    MutexTimeout { path: "path", timeout_ms: "timeout-ms" }: "mutex-timeout",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum RedirectedTargetKind {
    MountedVolume,
    JunctionOrLink,
    ReparsePoint,
}
label!(RedirectedTargetKind);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum AccessCheckOperation {
    InitializeResourceManager,
    OpenProcessToken,
    InitializeContextFromToken,
    SetAppContainerInformation,
    Check,
}
label!(AccessCheckOperation);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DaclOperation {
    OpenFrozenPath,
    ProbeLocalVolume,
    ReopenFrozenPath,
    Metadata,
    GetSecurityInfo,
    SetSecurityInfo,
    SetSecurityInfoLabel,
    SetEntriesInAcl,
    InitializeAcl,
    AddMandatoryAce,
    GetAce,
    WalkExclusion,
    AccessCheck,
    CreateMutex,
    WaitMutex,
}
label!(DaclOperation);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaclWin32Cause {
    Io(Box<IoCause>),
    UnexpectedWaitResult(u32),
}
variant!(DaclWin32Cause {
    Io(Box<IoCause>): "io",
    UnexpectedWaitResult(u32): "unexpected-wait-result",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidFailure {
    Empty,
    TooLong { bytes: Count, limit: Count },
    Parse { text: String, cause: OsFailure },
    Invalid(String),
}
variant!(SidFailure {
    Empty: "empty",
    TooLong { bytes: "bytes", limit: "limit" }: "too-long",
    Parse { text: "text", cause: "cause" }: "parse",
    Invalid(String): "invalid",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetFailure {
    CountProcesses(BudgetCountFailure),
    SetBudget {
        limit: Count,
        cause: BudgetSetFailure,
    },
}
variant!(BudgetFailure {
    CountProcesses(BudgetCountFailure): "count-processes",
    SetBudget { limit: "limit", cause: "cause" }: "set-budget",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetCountFailure {
    Kernel {
        operation: BudgetProbeOperation,
        cause: OsFailure,
    },
    InvalidCeiling(i32),
    CapacityUnaddressable(Count),
    BufferTooLarge(Count),
}
variant!(BudgetCountFailure {
    Kernel { operation: "operation", cause: "cause" }: "kernel",
    InvalidCeiling(i32): "invalid-ceiling",
    CapacityUnaddressable(Count): "capacity-unaddressable",
    BufferTooLarge(Count): "buffer-too-large",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum BudgetProbeOperation {
    PerUserCeiling,
    LiveProcesses,
}
label!(BudgetProbeOperation);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetSetFailure {
    CreateJob(OsFailure),
    SetJobLimit(OsFailure),
}
variant!(BudgetSetFailure {
    CreateJob(OsFailure): "create-job",
    SetJobLimit(OsFailure): "set-job-limit",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JailFailure {
    Limit {
        cgroup: String,
        file: CgroupLimitFile,
        cause: Box<IoCause>,
    },
    Membership {
        cgroup: String,
        step: MembershipStep,
        cause: OsFailure,
    },
}
variant!(JailFailure {
    Limit { cgroup: "cgroup", file: "file", cause: "cause" }: "limit",
    Membership { cgroup: "cgroup", step: "step", cause: "cause" }: "membership",
});

/// Failure to manage a guest command's process domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainFailure {
    Os {
        domain: String,
        step: DomainStep,
        cause: OsFailure,
    },
    Outlived {
        domain: String,
        grace_ms: Count,
        pids: Vec<u32>,
    },
}
variant!(DomainFailure {
    Os { domain: "domain", step: "step", cause: "cause" }: "os",
    Outlived { domain: "domain", grace_ms: "grace-ms", pids: "pids" }: "outlived",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum DomainStep {
    Create,
    Open,
    Kill,
    Observe,
    Remove,
}
label!(DomainStep);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
#[allow(
    clippy::enum_variant_names,
    reason = "names match cgroupfs control files memory.max, pids.max, cpu.max"
)]
pub enum CgroupLimitFile {
    MemoryMax,
    PidsMax,
    CpuMax,
}
label!(CgroupLimitFile);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum MembershipStep {
    OpenProcs,
    WritePid,
    UnshareNetwork,
    LoopbackSocket,
    EnableLoopback,
    DropGroups,
    SetGid,
    SetUid,
    NoNewPrivileges,
    EnterScope,
    MarkDescriptors,
    InstallFilter,
}
label!(MembershipStep);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherFailure {
    Exec {
        launcher: LauncherRole,
        cause: OsFailure,
    },
    DiedBeforeReport {
        launcher: LauncherRole,
        stderr: Option<String>,
    },
    ReportRead(Box<IoCause>),
    ReportUnknownTag(u8),
    ReportEndedBeforeStarted,
    ReportDecode(JsonInputFailure),
    ReportEncodingTooLarge {
        actual: Count,
        limit: Count,
    },
    ChildPipe {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    ChildFork {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    ChildSetup {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    ChildDiedBeforeSetup(LaunchImageSubject),
    SpawnBeforeSetup {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    NonNativeExecError {
        subject: LaunchImageSubject,
        cause: Box<IoCause>,
    },
    AnchorReadiness(AnchorReadinessFailure),
    GroupHandshake(GroupHandshakeFailure),
}
variant!(LauncherFailure {
    Exec { launcher: "launcher", cause: "cause" }: "exec",
    DiedBeforeReport { launcher: "launcher", stderr: "stderr" }: "died-before-report",
    ReportRead(Box<IoCause>): "report-read",
    ReportUnknownTag(u8): "report-unknown-tag",
    ReportEndedBeforeStarted: "report-ended-before-started",
    ReportDecode(JsonInputFailure): "report-decode",
    ReportEncodingTooLarge { actual: "actual", limit: "limit" }: "report-encoding-too-large",
    ChildPipe { subject: "subject", cause: "cause" }: "child-pipe",
    ChildFork { subject: "subject", cause: "cause" }: "child-fork",
    ChildSetup { subject: "subject", cause: "cause" }: "child-setup",
    ChildDiedBeforeSetup(LaunchImageSubject): "child-died-before-setup",
    SpawnBeforeSetup { subject: "subject", cause: "cause" }: "spawn-before-setup",
    NonNativeExecError { subject: "subject", cause: "cause" }: "non-native-exec-error",
    AnchorReadiness(AnchorReadinessFailure): "anchor-readiness",
    GroupHandshake(GroupHandshakeFailure): "group-handshake",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum LauncherRole {
    RalTrampoline,
    Bwrap,
}
label!(LauncherRole);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchImageSubject {
    File(String),
    Bundled(String),
}
variant!(LaunchImageSubject {
    File(String): "file",
    Bundled(String): "bundled",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnchorReadinessFailure {
    Read(Box<IoCause>),
    UnexpectedByte(u8),
}
variant!(AnchorReadinessFailure {
    Read(Box<IoCause>): "read",
    UnexpectedByte(u8): "unexpected-byte",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupHandshakeFailure {
    MissingDescriptor,
    ExcessDescriptors,
    Truncated,
    DescriptorOnRecord(u8),
    NotAGroup(OsFailure),
    StartedBeforeGroup,
    Receive(Box<IoCause>),
    Acknowledge(Box<IoCause>),
    Acquire(OsFailure),
    Send(OsFailure),
    Unacknowledged,
    Unawaited,
}
variant!(GroupHandshakeFailure {
    MissingDescriptor: "missing-descriptor",
    ExcessDescriptors: "excess-descriptors",
    Truncated: "truncated",
    DescriptorOnRecord(u8): "descriptor-on-record",
    NotAGroup(OsFailure): "not-a-group",
    StartedBeforeGroup: "started-before-group",
    Receive(Box<IoCause>): "receive",
    Acknowledge(Box<IoCause>): "acknowledge",
    Acquire(OsFailure): "acquire",
    Send(OsFailure): "send",
    Unacknowledged: "unacknowledged",
    Unawaited: "unawaited",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetachedPidCause {
    ReaperSilent,
    Reap(Box<IoCause>),
    IntermediateEnded(NativeStatus),
    ReceiptRead(Box<IoCause>),
    InvalidPid(i32),
}
variant!(DetachedPidCause {
    ReaperSilent: "reaper-silent",
    Reap(Box<IoCause>): "reap",
    IntermediateEnded(NativeStatus): "intermediate-ended",
    ReceiptRead(Box<IoCause>): "receipt-read",
    InvalidPid(i32): "invalid-pid",
});

const PIN_UNAVAILABLE: &str = "ral could not pin its own program at startup, so it cannot vouch that the sandboxed copy is itself; refusing to launch it";

impl LaunchFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Unavailable(cause) => {
                format!("sandbox confinement unavailable: {}", cause.describe())
            }
            Self::Prepare(cause) => cause.describe(),
            Self::Pin(cause) => cause.describe(),
            Self::Projection(cause) => cause.describe(),
            Self::Parcel(cause) => cause.describe(),
            Self::Ruleset(cause) => cause.describe(),
            Self::Filter(cause) => cause.describe(),
            Self::Warrant(cause) => cause.describe(),
            Self::Seatbelt(cause) => cause.describe(),
            Self::Dacl(cause @ DaclFailure::Reachable { .. }) => cause.describe(),
            Self::Dacl(cause) => format!("AppContainer confinement failed: {}", cause.describe()),
            Self::Budget(cause) => cause.describe(),
            Self::Jail(cause) => format!("guest jail: {}", cause.describe()),
            Self::Domain(cause) => cause.describe(),
            Self::DetachInDomain(domain) => format!(
                "this ral runs inside guest command domain `{domain}`, which ends when that \
                 command is cancelled or its session ends, so nothing started here can outlive it"
            ),
            Self::Launcher(cause) => cause.describe(),
            Self::BatchImage(program) => format!("refused Windows batch program {program:?}"),
            Self::DetachedPid { program, cause } => format!(
                "program {program:?} started, but its survivor PID is unavailable: {}",
                cause.describe()
            ),
        }
    }
}

impl BinaryRole {
    fn describe(self) -> &'static str {
        <&str>::from(self)
    }
}

impl UnavailableFailure {
    fn describe(&self) -> String {
        match self {
            Self::MissingBootPin(BinaryRole::Bwrap) => "ral could not find and pin bwrap at startup; a grant confines every external command under bubblewrap, so nothing can start under this grant without it".into(),
            Self::MissingBootPin(BinaryRole::Ral) => PIN_UNAVAILABLE.into(),
            Self::Unsupported(value) => value.describe(),
            Self::BwrapProbe { binary, cause } => format!(
                "bwrap at '{binary}' cannot build an envelope on this host: {}",
                cause.describe()
            ),
            Self::Kernel(value) => value.describe(),
        }
    }
}

impl UnsupportedConfinement {
    fn describe(&self) -> String {
        match self {
            Self::WindowsEveryPath { excluding } => format!(
                "{}, which Windows cannot enforce: a sandboxed program reaches only folders stamped for it, and ral will not stamp every drive",
                if *excluding {
                    "every path except some exclusions"
                } else {
                    "every path"
                }
            ),
            Self::WindowsAllowanceExclusion { granted, denied } => format!(
                "this command is allowed '{granted}' and '{denied}' is excluded, which Windows cannot enforce together: a sandbox can be kept out of what lies beneath an allowance, but not out of the allowance itself or what holds it"
            ),
        }
    }
}

impl BwrapProbeFailure {
    fn describe(&self) -> String {
        match self {
            Self::Prepare(failure) => {
                format!("ral could not prepare the bwrap probe: {}", failure.describe())
            }
            Self::Spawn(value) => format!("it did not start: {}", value.describe()),
            Self::Exited { status, stderr } => {
                let status = match status {
                    NativeStatus::Exited(code) => format!("it exited with status {code}"),
                    NativeStatus::Signaled(signal) => {
                        format!("it was terminated by signal {signal}")
                    }
                };
                match stderr {
                    Some(stderr) => format!("{status}: {stderr}"),
                    None => status,
                }
            }
            Self::RootOpen(value) => {
                format!("ral cannot open / to lend bwrap a descriptor: {}", value.describe())
            }
            Self::RootAbsent => {
                "ral cannot open / to lend bwrap a descriptor: no root object was found".into()
            }
            Self::Lend(value) => value.describe(),
            Self::RedirectedDestinationAccepted => {
                "it mounts a lent descriptor wherever a symlink at its destination points, rather than refusing it".into()
            }
        }
    }
}

impl KernelFeatureFailure {
    fn describe(&self) -> String {
        match self {
            Self::LandlockAbsent => "Landlock is unavailable, so this kernel cannot enforce the grant's limits on which programs may run; ral refuses rather than run them unchecked".into(),
            Self::LandlockProbe(value) => format!("the Landlock version probe failed: {}; this does not establish that Landlock is absent, so ral refuses to launch confined", value.describe()),
            Self::CloseRangeAbsent => "this kernel has no close_range(2) (Linux 5.9); the handoff cannot be swept, so the program would inherit it; refusing to run".into(),
            Self::GroupPidfd(value) => format!("confined commands need Linux 6.9 or later, whose pidfds can signal a process group (`PIDFD_SIGNAL_PROCESS_GROUP`); this kernel refused it: {}", value.describe()),
        }
    }
}

impl PrepareFailure {
    fn describe(&self) -> String {
        let operation = match self.step {
            PrepareStep::Stdio => match &self.subject {
                PrepareSubject::Program(program) => {
                    format!("connect standard streams for program '{program}'")
                }
                PrepareSubject::Stream(stream) => {
                    format!("prepare the child's {}", stream.describe())
                }
                _ => "prepare the child's standard streams".into(),
            },
            PrepareStep::MergeStderr => "connect the child's stderr to stdout".into(),
            PrepareStep::CapturePayloadStreams => {
                "preserve the payload's standard streams before starting its envelope".into()
            }
            PrepareStep::Argv => match &self.subject {
                PrepareSubject::Argument(index) => format!("prepare argv[{index}]"),
                _ => "prepare the child's argv".into(),
            },
            PrepareStep::Application => format!("prepare {} for launch", self.subject.describe()),
            PrepareStep::Environment => match &self.subject {
                PrepareSubject::EnvironmentKey(key) => format!("prepare environment key {key}"),
                PrepareSubject::EnvironmentValue(key) => {
                    format!("prepare the value of environment key {key}")
                }
                _ => "prepare the child's environment".into(),
            },
            PrepareStep::WorkingDirectory => match &self.subject {
                PrepareSubject::Path(path) => format!("prepare working directory '{path}'"),
                _ => "prepare the child's working directory".into(),
            },
            PrepareStep::AttributeList => "initialize the Windows process attribute list".into(),
            PrepareStep::HandleList => "install the child's inherited-handle list".into(),
            PrepareStep::SecurityCapabilities => {
                "install the child's AppContainer security capabilities".into()
            }
            PrepareStep::HandleInheritance => {
                "make the admitted handles inheritable by the child".into()
            }
            PrepareStep::SessionLimit => match &self.subject {
                PrepareSubject::SessionLimit(limit) => {
                    format!("apply the session's {} limit", limit.describe())
                }
                _ => "apply the session's resource limit".into(),
            },
            PrepareStep::GrantLimit => match &self.subject {
                PrepareSubject::GrantLimit(limit) => {
                    format!("apply the grant's {} limit", limit.describe())
                }
                _ => "apply the grant's resource limit".into(),
            },
            PrepareStep::Group => match &self.subject {
                PrepareSubject::Group(group) => format!("place the child in process group {group}"),
                _ => "establish the child's process-group placement".into(),
            },
            PrepareStep::SignalReset => "reset the child's signals".into(),
            PrepareStep::ReadinessMark => "establish the child's exec-readiness evidence".into(),
            PrepareStep::DetachedFork => "fork the detached survivor".into(),
            PrepareStep::DetachedSession => "create the detached survivor's session".into(),
            PrepareStep::DetachedHandshake => {
                "establish the detached launch's PID handshake".into()
            }
            PrepareStep::Job => "prepare the child's Windows Job Object".into(),
            PrepareStep::JobKillOnClose => {
                "set JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE on the child's Windows Job Object".into()
            }
            PrepareStep::AssignJob => "place the suspended child in its Windows Job Object".into(),
            PrepareStep::ResumeThread => {
                "resume the child after assigning its Windows Job Object".into()
            }
            PrepareStep::TerminalHandover => {
                format!("hand the terminal to {}", self.subject.describe())
            }
            PrepareStep::AppContainerProfileCreate => match &self.subject {
                PrepareSubject::Child => "name the child's AppContainer profile".into(),
                subject => format!("create AppContainer profile {}", subject.describe()),
            },
            PrepareStep::NetworkCapabilitySids => "derive the network capability SIDs".into(),
            PrepareStep::FilesystemCapabilitySid => format!(
                "derive filesystem capability SID {}",
                self.subject.describe()
            ),
            PrepareStep::SidString => {
                format!("render the SID for capability {}", self.subject.describe())
            }
        };
        format!("ral could not {operation}: {}", self.cause.describe())
    }
}

impl PrepareSubject {
    fn describe(&self) -> String {
        match self {
            Self::Program(value) => format!("program '{value}'"),
            Self::Stream(value) => value.describe().into(),
            Self::Argument(value) => format!("argv[{value}]"),
            Self::EnvironmentKey(value) => format!("environment key {value}"),
            Self::EnvironmentValue(value) => format!("the value of environment key {value}"),
            Self::Path(value) | Self::Capability(value) => format!("'{value}'"),
            Self::Group(value) => format!("process group {value}"),
            Self::SessionLimit(value) => format!("the session's {} limit", value.describe()),
            Self::GrantLimit(value) => format!("the grant's {} limit", value.describe()),
            Self::Child => "the child".into(),
        }
    }
}

impl SessionLimit {
    fn describe(self) -> &'static str {
        match self {
            Self::OpenFiles => "open-file",
            Self::CoreBytes => "core-file byte",
            Self::StackBytes => "stack-byte",
        }
    }
}

impl GrantLimit {
    fn describe(self) -> &'static str {
        match self {
            Self::CoreBytes => "core-file byte",
            Self::Processes => "process",
        }
    }
}

impl PrepareCause {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Io(value) => value.describe(),
            Self::Invalid(value) => value.describe(),
            Self::Hresult(code) => {
                format!("Windows returned HRESULT 0x{:08x}", code.cast_unsigned())
            }
        }
    }
}

impl PrepareInvalid {
    fn describe(&self) -> String {
        match self {
            Self::Nul => {
                "it contains a NUL byte, which cannot cross the process-launch boundary".into()
            }
            Self::NoCapabilitySid(name) => {
                format!("Windows returned no capability SID for '{name}'")
            }
            Self::ProfileExists => {
                "ral never mints a profile name twice, so another program registered it".into()
            }
        }
    }
}

impl PinFailure {
    fn describe(&self) -> String {
        let binary = format!(
            "{} binary{}",
            self.role.describe(),
            self.spelling
                .as_ref()
                .map_or_else(String::new, |spelling| format!(" at '{spelling}'"))
        );
        match &self.cause {
            PinCause::Unavailable => PIN_UNAVAILABLE.into(),
            PinCause::VerificationWalk(cause) => {
                format!("cannot verify the pinned {binary}: {}", cause.describe())
            }
            PinCause::ChangedIdentity => format!("{binary} changed since startup"),
            PinCause::CurrentNameRead(cause) => {
                let spelling = self
                    .spelling
                    .as_ref()
                    .map_or_else(String::new, |spelling| format!(" '{spelling}'"));
                format!(
                    "cannot find where the pinned {} binary{spelling} lives now: {}",
                    self.role.describe(),
                    cause.describe()
                )
            }
            PinCause::CurrentExecutableRead(cause) => {
                format!("cannot resolve ral's own program: {}", cause.describe())
            }
            PinCause::RelativePath => self.spelling.as_ref().map_or_else(
                || "a pin must name an absolute path".into(),
                |spelling| {
                    format!("a pin must name an absolute path, but '{spelling}' is relative")
                },
            ),
        }
    }
}

impl ProjectionFailure {
    fn describe(&self) -> String {
        match self {
            Self::UnrenderablePath(path) => format!(
                "sandbox grant path {path} is not valid Unicode; refusing to render a sandbox rule that could name the wrong path"
            ),
            Self::PinnedDirectoryRedirected { granted, reached } => format!(
                "the directory '{granted}' is pinned for this launch, but now reaches '{reached}' through a symbolic link, which would be shown at its name"
            ),
            Self::Open(value) => value.describe(),
            Self::Resolve { path, cause } => {
                format!("cannot resolve '{path}': {}", cause.describe())
            }
            Self::Carve { path, step, cause } => format!(
                "cannot {} '{path}' to grant around an exclusion: {}",
                step.describe(),
                cause.describe()
            ),
            Self::CopyHandle { path, cause } => {
                format!("cannot copy the handle on '{path}': {}", cause.describe())
            }
            Self::HiddenWorkingDirectory { cwd, exclusion } => format!(
                "the working directory '{cwd}' is excluded by '{exclusion}', and no confined command can start inside an exclusion"
            ),
            Self::ProcExcluded(exclusion) => format!(
                "the grant denies '{exclusion}', which hides /proc; the envelope needs /proc to start its program"
            ),
        }
    }
}

impl ProjectionOpenFailure {
    fn describe(&self) -> String {
        match self {
            Self::Linked(granted) => format!(
                "'{granted}' was granted by its real path, but it now goes through a symbolic link"
            ),
            Self::Failed { path, cause } => format!("cannot open '{path}': {}", cause.describe()),
        }
    }
}

impl CarveStep {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl ParcelFailure {
    fn describe(&self) -> String {
        match &self.cause {
            ParcelCause::ChangedBytes | ParcelCause::SocketTooSmall { .. } => self.cause.describe(),
            ParcelCause::Io(cause) => {
                let operation = match self.step {
                    ParcelStep::Lend | ParcelStep::Keep => format!(
                        "prepare a descriptor for {} to hand to the confined child",
                        self.role.describe()
                    ),
                    ParcelStep::Lift => format!(
                        "copy a descriptor for {} to fd 98 or above for the confined child",
                        self.role.describe()
                    ),
                    ParcelStep::SetSendBuffer => {
                        format!("set the send buffer for {}", self.role.describe())
                    }
                    ParcelStep::SetReceiveBuffer => {
                        format!("set the receive buffer for {}", self.role.describe())
                    }
                    ParcelStep::SetNonblocking => {
                        format!("make {} nonblocking", self.role.describe())
                    }
                    _ => format!("{} {}", self.step.describe(), self.role.describe()),
                };
                format!("cannot {operation}: {}", cause.describe())
            }
        }
    }
}

impl ParcelRole {
    fn describe(&self) -> String {
        match self {
            Self::Warrant => "the warrant parcel".into(),
            Self::Seccomp => "the seccomp filter parcel".into(),
            Self::BwrapArgs => "the bwrap arguments parcel".into(),
            Self::ReportSocket => "the confined launch's report socket".into(),
            Self::Trampoline => "the trampoline program".into(),
            Self::Ruleset => "the Landlock ruleset descriptor".into(),
            Self::Bind(value) => format!("the bind mount at '{value}'"),
            Self::PayloadStream(value) => format!("payload {}", value.describe()),
            Self::EnvelopeNullStreams => "the envelope's null streams".into(),
            Self::EnvelopeDiagnostics => "the envelope's diagnostic stream".into(),
        }
    }
}

impl ParcelStep {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl ParcelCause {
    fn describe(&self) -> String {
        match self {
            Self::Io(value) => value.describe(),
            Self::ChangedBytes => "the parcel changed before it was sealed".into(),
            Self::SocketTooSmall { bytes, cause } => {
                format!(
                    "a {bytes}-byte parcel does not fit a socket: {}",
                    cause.describe()
                )
            }
        }
    }
}

impl RulesetFailure {
    fn describe(&self) -> String {
        match self {
            Self::Create(cause) => {
                format!("this kernel refused the Landlock ruleset: {}", cause.describe())
            }
            Self::Admit { name, cause } => {
                format!("cannot admit '{name}' to the Landlock ruleset: {}", cause.describe())
            }
            Self::Open(value) => value.describe(),
            Self::Restrict(cause) => format!(
                "cannot enter the Landlock ruleset: {}; refusing to run unconfined",
                cause.describe()
            ),
            Self::MissingFd(fd) => format!(
                "the launch promised a Landlock ruleset at fd {fd} and none arrived; refusing to run unconfined"
            ),
            Self::MissingRoot => {
                "the envelope has no root to admit to the Landlock ruleset; refusing to run unconfined"
                    .into()
            }
        }
    }
}

impl FilterFailure {
    fn describe(&self) -> String {
        match self {
            Self::Arch {
                architecture,
                detail,
            } => format!("seccomp does not support architecture '{architecture}': {detail}"),
            Self::Compile(detail) => format!("the seccomp deny-set failed to compile: {detail}"),
        }
    }
}

impl WarrantFailure {
    fn describe(&self) -> String {
        match self {
            Self::MissingTerminator => "the warrant does not end in NUL: it was cut short".into(),
            Self::Magic => "not a ral-warrant/6 warrant".into(),
            Self::MissingField(field) => {
                format!("the warrant ends before its {}", field.describe())
            }
            Self::Utf8 {
                field,
                valid_up_to,
                error_len,
            } => {
                let sequence = match error_len {
                    Some(length) => format!("invalid {length}-byte sequence"),
                    None => "the sequence is incomplete".into(),
                };
                format!(
                    "the warrant's {} is not UTF-8 at byte {valid_up_to}: {sequence}",
                    field.describe()
                )
            }
            Self::Confinement(spelling) => format!(
                "the warrant's confinement {spelling:?} is not unconfined, landlock@<fd>, or landlock+refer@<fd>"
            ),
            Self::Ownership(spelling) => {
                format!("the warrant's ownership {spelling:?} is not kept or surrendered")
            }
            Self::Slot { field, spelling } => format!(
                "{spelling:?} names no {} handoff descriptor; expected plain digits naming fd 98 or above",
                field.describe()
            ),
            Self::SlotCount(actual) => format!(
                "--warrant descriptor-argument count is {actual}; expected 2 (warrant and report), or 5 under a Linux envelope"
            ),
            Self::DuplicateSlot(fd) => {
                format!("two handoff owners name fd {fd}; one would be closed twice")
            }
            Self::MissingDescriptor { field, fd } => {
                format!("no {} descriptor at fd {fd}", field.describe())
            }
            Self::NotReportSocket(fd) => format!("fd {fd} is not ral's report socket"),
            Self::UnknownImageKind(kind) => {
                format!("the warrant names an unknown kind of program, {kind:?}")
            }
            Self::InvalidProgram { shown, cause } => format!(
                "the warrant's file program '{shown}' is not a canonical absolute real path: {}; refusing PATH lookup",
                cause.describe()
            ),
            Self::UnknownBundledTool(tool) => {
                format!("the warrant names an unknown bundled tool, {tool:?}")
            }
            Self::ArgumentCountSyntax(text) => format!(
                "the warrant's argument count {text:?} is not an addressable unsigned integer"
            ),
            Self::ArgumentCount { declared, actual } => format!(
                "the warrant declares {} but carries {actual}",
                crate::text::plural(declared.to_u64(), "argument")
            ),
            Self::Nul(field) => format!(
                "the warrant's {} holds a NUL byte, which would end it early",
                field.describe()
            ),
            Self::Noncanonical => "the warrant is not in canonical form".into(),
            Self::Size { actual, limit } => {
                format!("the warrant is {actual} bytes, over its {limit}-byte cap")
            }
            Self::Read(cause) => format!("cannot read the warrant: {}", cause.describe()),
            Self::SealProbe(cause) => {
                format!(
                    "cannot inspect the warrant's memfd seals: {}",
                    cause.describe()
                )
            }
            Self::MissingSeals => "the warrant's memfd lacks required seals; refusing it".into(),
            Self::Rewind(cause) => format!("cannot rewind the warrant: {}", cause.describe()),
            Self::NotSocket => "the warrant is not a socket; refusing it".into(),
            Self::SocketStat(cause) => format!("cannot stat the warrant: {}", cause.describe()),
            Self::StreamInstall {
                stream,
                source,
                cause,
            } => format!(
                "cannot install payload {} from fd {source}: {}",
                stream.describe(),
                cause.describe()
            ),
            Self::DescriptorSweep(value) => value.describe(),
        }
    }
}

impl WarrantField {
    fn describe(&self) -> String {
        match self {
            Self::Confinement => "confinement".to_owned(),
            Self::Ownership => "ownership".to_owned(),
            Self::ImageKind => "image kind".to_owned(),
            Self::Program => "program".to_owned(),
            Self::Argv0 => "argv0".to_owned(),
            Self::ArgumentCount => "argument count".to_owned(),
            Self::Argument(value) => format!("argument {value}"),
            Self::BwrapOption(value) => format!("bwrap option {value}"),
        }
    }
}

impl HandoffField {
    fn describe(&self) -> String {
        match self {
            Self::Warrant => "warrant".to_owned(),
            Self::Report => "report".to_owned(),
            Self::Stream(value) => format!("{} stream", value.describe()),
            Self::Ruleset => "ruleset".to_owned(),
        }
    }
}

impl DescriptorSweepFailure {
    fn describe(&self) -> String {
        match self {
            Self::CloseRange { first, last, cause } => format!(
                "cannot close inherited descriptors {first} through {last} with close_range(2): {}; refusing to run",
                cause.describe()
            ),
            Self::SetReportCloexec { fd, cause } => format!(
                "cannot set the report socket at fd {fd} close-on-exec: {}; refusing to run",
                cause.describe()
            ),
            Self::BufferTooLarge(bytes) => {
                let unit = if bytes.to_u64() == 1 {
                    "byte is"
                } else {
                    "bytes are"
                };
                format!(
                    "cannot size the proc_pidinfo(PROC_PIDLISTFDS) buffer: {bytes} {unit} not addressable by that API; refusing to run"
                )
            }
            Self::ListDescriptors(cause) => format!(
                "proc_pidinfo(PROC_PIDLISTFDS) failed: {}; refusing to run",
                cause.describe()
            ),
            Self::PartialDescriptorRecord { bytes, width } => format!(
                "proc_pidinfo(PROC_PIDLISTFDS) returned {}, not a whole number of {width}-byte descriptor records; refusing to run",
                crate::text::plural(bytes.to_u64(), "byte")
            ),
            Self::CloseDescriptor { fd, cause } => format!(
                "cannot close inherited fd {fd}: {}; refusing to run",
                cause.describe()
            ),
        }
    }
}

impl SeatbeltFailure {
    fn describe(&self) -> String {
        match self {
            Self::AlreadyConfined(detail) => {
                let explanation = "this process is already inside a macOS sandbox profile and macOS will not let it enter a second, so the launch is refused rather than run under that wider profile";
                match detail {
                    Some(detail) => format!("{explanation}: {detail}"),
                    None => explanation.into(),
                }
            }
            Self::Profile(value) => {
                format!("cannot build the Seatbelt profile: {}", value.describe())
            }
            Self::Nul => "the Seatbelt profile contains a NUL byte".into(),
            Self::Entry { cause, detail } => {
                let explanation =
                    format!("cannot enter the Seatbelt sandbox: {}", cause.describe());
                match detail {
                    Some(detail) => format!("{explanation}: {detail}"),
                    None => explanation,
                }
            }
        }
    }
}

impl DaclFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::NotLocal(path) => format!(
                "'{path}' is not on a local fixed volume; network shares, removable drives, and unnamed volumes cannot be granted"
            ),
            Self::NotUnicode(path) => format!(
                "Windows grants name their objects by text, but {path} is not valid Unicode; refusing an unfaithful spelling rather than approximating it"
            ),
            Self::Redirected {
                granted,
                at,
                target_kind,
            } => {
                let opening = format!("'{granted}' was granted by its real path, but '{at}'");
                match target_kind {
                    RedirectedTargetKind::MountedVolume => format!(
                        "{opening} is where a volume is mounted; a volume mounted in a folder cannot be granted on Windows because it cannot be told from a junction"
                    ),
                    RedirectedTargetKind::JunctionOrLink => {
                        format!("{opening} is now a junction or symbolic link")
                    }
                    RedirectedTargetKind::ReparsePoint => {
                        format!("{opening} is now a reparse point")
                    }
                }
            }
            Self::WriteDacDenied {
                path,
                operation,
                cause,
            } => format!(
                "WRITE_DAC denied on '{path}' during {}: {}",
                operation.describe(),
                cause.describe()
            ),
            Self::Reachable { denied, at } => {
                let inside = if at == denied {
                    String::new()
                } else {
                    format!(" (it lies inside the excluded '{denied}')")
                };
                format!(
                    "sandbox confinement unavailable: '{at}' is excluded{inside}, but a sandboxed program could still open it: its permissions may admit every Windows sandbox (as ALL APPLICATION PACKAGES does), or it may retain access inherited from an allowed folder (for example, through a hard-linked file), and Windows cannot take such access away"
                )
            }
            Self::AccessCheck { operation, cause } => {
                format!("cannot {}: {}", operation.describe(), cause.describe())
            }
            Self::Win32 {
                path,
                operation,
                cause,
            } => format!(
                "{} failed on '{path}': {}",
                operation.describe(),
                cause.describe()
            ),
            Self::StoreIo(value) => {
                format!(
                    "the DACL stamp store could not be read or written: {}",
                    value.describe()
                )
            }
            Self::InvalidSid(value) => value.describe(),
            Self::MutexTimeout { path, timeout_ms } => {
                format!("timed out acquiring DACL mutex on '{path}' after {timeout_ms} ms")
            }
        }
    }
}

impl AccessCheckOperation {
    fn describe(self) -> &'static str {
        match self {
            Self::InitializeResourceManager => {
                "initialize the Authz resource manager with AuthzInitializeResourceManager"
            }
            Self::OpenProcessToken => {
                "open the process token for the Authz exclusion check with OpenProcessToken"
            }
            Self::InitializeContextFromToken => {
                "initialize the Authz client context with AuthzInitializeContextFromToken"
            }
            Self::SetAppContainerInformation => {
                "set the Authz context's AppContainer information with AuthzSetAppContainerInformation"
            }
            Self::Check => "verify the sandbox exclusion with AuthzAccessCheck",
        }
    }
}

impl DaclOperation {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl DaclWin32Cause {
    fn describe(&self) -> String {
        match self {
            Self::Io(value) => value.describe(),
            Self::UnexpectedWaitResult(value) => {
                format!("unexpected wait result: {value}")
            }
        }
    }
}

impl SidFailure {
    fn describe(&self) -> String {
        match self {
            Self::Empty => "the DACL SID is empty".into(),
            Self::TooLong { bytes, limit } => {
                format!("the DACL SID is {bytes} bytes, over its {limit}-byte limit")
            }
            Self::Parse { text, cause } => {
                format!("cannot parse Windows SID {text:?}: {}", cause.describe())
            }
            Self::Invalid(text) => {
                format!("the Windows SID parser returned an invalid SID for {text:?}")
            }
        }
    }
}

impl BudgetFailure {
    fn describe(&self) -> String {
        match self {
            Self::CountProcesses(cause) => format!(
                "cannot count your processes: {}; refusing to start the command without a process budget",
                cause.describe()
            ),
            Self::SetBudget { limit, cause } => format!(
                "cannot set the child's Windows Job Object budget to {limit}: {}; refusing to start the command without that budget",
                cause.describe()
            ),
        }
    }
}

impl BudgetCountFailure {
    fn describe(&self) -> String {
        match self {
            Self::Kernel { operation, cause } => {
                format!("cannot {}: {}", operation.describe(), cause.describe())
            }
            Self::InvalidCeiling(value) => {
                format!("kern.maxprocperuid returned invalid process ceiling {value}")
            }
            Self::CapacityUnaddressable(value) => {
                format!("a process-list capacity of {value} cannot be addressed")
            }
            Self::BufferTooLarge(value) => format!(
                "the process-list buffer requires {value} bytes, beyond proc_listpids' buffer-size range"
            ),
        }
    }
}

impl BudgetProbeOperation {
    fn describe(self) -> &'static str {
        match self {
            Self::PerUserCeiling => "read kern.maxprocperuid",
            Self::LiveProcesses => "list the current user's processes",
        }
    }
}

impl BudgetSetFailure {
    fn describe(&self) -> String {
        match self {
            Self::CreateJob(cause) => format!(
                "cannot create the budget's Windows Job Object: {}",
                cause.describe()
            ),
            Self::SetJobLimit(cause) => format!(
                "cannot set the Windows Job Object's active-process limit: {}",
                cause.describe()
            ),
        }
    }
}

impl JailFailure {
    fn describe(&self) -> String {
        match self {
            Self::Limit {
                cgroup,
                file,
                cause,
            } => format!(
                "cannot write {} in cgroup '{cgroup}': {}; refusing to run the command without this limit",
                file.describe(),
                cause.describe()
            ),
            Self::Membership {
                cgroup,
                step,
                cause,
            } => format!(
                "cannot {} for guest cgroup '{cgroup}': {}",
                step.describe(),
                cause.describe()
            ),
        }
    }
}

impl DomainFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Os {
                domain,
                step,
                cause,
            } => format!(
                "could not {} guest command domain `{domain}`: {}",
                step.describe(),
                cause.describe()
            ),
            Self::Outlived {
                domain,
                grace_ms,
                pids,
            } => {
                let held = match pids.as_slice() {
                    [] => "was still populated".to_owned(),
                    pids => format!(
                        "still held processes {}",
                        pids.iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                };
                format!(
                    "guest command domain `{domain}` {held} {} ms after ral killed it",
                    grace_ms.to_u64()
                )
            }
        }
    }
}

impl DomainStep {
    fn describe(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Open => "open",
            Self::Kill => "kill the processes in",
            Self::Observe => "read whether processes remain in",
            Self::Remove => "remove",
        }
    }
}

impl CgroupLimitFile {
    fn describe(self) -> &'static str {
        match self {
            Self::MemoryMax => "memory.max",
            Self::PidsMax => "pids.max",
            Self::CpuMax => "cpu.max",
        }
    }
}

impl MembershipStep {
    fn describe(self) -> &'static str {
        match self {
            Self::OpenProcs => "open cgroup.procs",
            Self::WritePid => "write the child PID to cgroup.procs",
            Self::UnshareNetwork => "create an isolated network namespace",
            Self::LoopbackSocket => "open the loopback configuration socket",
            Self::EnableLoopback => "enable loopback",
            Self::DropGroups => "drop supplementary groups",
            Self::SetGid => "set the jail GID",
            Self::SetUid => "set the jail UID",
            Self::NoNewPrivileges => "enable no_new_privs",
            Self::EnterScope => "enter the Landlock scope",
            Self::MarkDescriptors => "mark inherited descriptors close-on-exec",
            Self::InstallFilter => "install the seccomp filter",
        }
    }
}

impl LauncherFailure {
    fn describe(&self) -> String {
        match self {
            Self::Exec { launcher, cause } => format!(
                "cannot start {}: {}; the command never ran",
                launcher.describe(),
                cause.describe()
            ),
            Self::DiedBeforeReport { launcher, stderr } => {
                let message = format!(
                    "{} ended before reporting whether the program started",
                    launcher.describe()
                );
                match stderr {
                    Some(stderr) => format!("{message}: {stderr}"),
                    None => format!("{message}; no startup diagnostic was captured"),
                }
            }
            Self::ReportRead(cause) => format!(
                "cannot read the trampoline's launch report: {}",
                cause.describe()
            ),
            Self::ReportUnknownTag(tag) => {
                format!("the trampoline's launch report contains unknown tag {tag}")
            }
            Self::ReportEndedBeforeStarted => {
                "the trampoline reported the program's end before reporting its start".into()
            }
            Self::ReportDecode(cause) => format!(
                "cannot decode the trampoline's launch refusal: {}",
                cause.describe()
            ),
            Self::ReportEncodingTooLarge { actual, limit } => format!(
                "the encoded launch refusal is {actual} bytes, exceeding the report's {limit}-byte limit; the original refusal could not be transmitted"
            ),
            Self::ChildPipe { subject, cause } => format!(
                "cannot create the child-setup channel for {}: {}",
                subject.describe(),
                cause.describe()
            ),
            Self::ChildFork { subject, cause } => {
                format!("cannot fork {}: {}", subject.describe(), cause.describe())
            }
            Self::ChildSetup { subject, cause } => format!(
                "ral's child setup failed before starting {}: {}",
                subject.describe(),
                cause.describe()
            ),
            Self::ChildDiedBeforeSetup(image) => format!(
                "the child for {} died without reporting completion of its setup",
                image.describe()
            ),
            Self::SpawnBeforeSetup { subject, cause } => format!(
                "ral could not spawn {} before setup completion was established: {}",
                subject.describe(),
                cause.describe()
            ),
            Self::NonNativeExecError { subject, cause } => format!(
                "ral could not construct the execution request for {}: {}",
                subject.describe(),
                cause.describe()
            ),
            Self::AnchorReadiness(value) => value.describe(),
            Self::GroupHandshake(value) => value.describe(),
        }
    }
}

impl LauncherRole {
    fn describe(self) -> &'static str {
        match self {
            Self::Bwrap => "bwrap",
            Self::RalTrampoline => "ral's sandbox trampoline",
        }
    }
}

impl LaunchImageSubject {
    fn describe(&self) -> String {
        match self {
            Self::File(path) => format!("program '{path}'"),
            Self::Bundled(name) => format!("bundled tool '{name}'"),
        }
    }
}

impl AnchorReadinessFailure {
    fn describe(&self) -> String {
        match self {
            Self::Read(cause) => format!(
                "cannot read the pipeline anchor's readiness report: {}",
                cause.describe()
            ),
            Self::UnexpectedByte(byte) => {
                format!("the pipeline anchor reported readiness byte {byte}, expected 0")
            }
        }
    }
}

impl GroupHandshakeFailure {
    fn describe(&self) -> String {
        let cause = match self {
            Self::StartedBeforeGroup => {
                "the trampoline reported the program's start before handing over the payload's process group".into()
            }
            Self::MissingDescriptor => "the trampoline's group record carried no descriptor".into(),
            Self::ExcessDescriptors => {
                "the trampoline's group record carried more than one descriptor".into()
            }
            Self::Truncated => {
                "the kernel truncated the descriptors attached to the trampoline's report (MSG_CTRUNC)"
                    .into()
            }
            Self::DescriptorOnRecord(tag) => format!(
                "a descriptor arrived on the trampoline's report record {tag}, but only the group record carries one"
            ),
            Self::NotAGroup(cause) => format!(
                "the descriptor on the trampoline's group record cannot signal a process group: {}",
                cause.describe()
            ),
            Self::Receive(cause) => format!(
                "cannot receive the trampoline's group record: {}",
                cause.describe()
            ),
            Self::Acknowledge(cause) => format!(
                "cannot acknowledge the trampoline's group record: {}",
                cause.describe()
            ),
            Self::Acquire(cause) => format!(
                "the trampoline cannot open a pidfd on its own process group: {}",
                cause.describe()
            ),
            Self::Send(cause) => format!(
                "the trampoline cannot send its group record: {}",
                cause.describe()
            ),
            Self::Unawaited => {
                "the trampoline handed over a process group where ral awaited none: a detached launch's, or a second".into()
            }
            Self::Unacknowledged => "ral closed the report socket, or answered with a byte other than its acknowledgement, instead of acknowledging the trampoline's group record".into(),
        };
        let consequence = match self {
            Self::StartedBeforeGroup => {
                "the program started, but ral holds no pidfd through which to signal its process group by identity rather than by number"
            }
            _ => {
                "the program was not started, because ral starts a confined command it keeps (any but `detach`) only once its trampoline has handed ral a pidfd on the payload's process group, through which ral signals that group by identity rather than by number"
            }
        };
        format!("the group handshake failed: {cause}; {consequence}")
    }
}

impl DetachedPidCause {
    fn describe(&self) -> String {
        match self {
            Self::ReaperSilent => {
                "the reaper never reported the intermediate process's exit".into()
            }
            Self::Reap(cause) => {
                format!("cannot reap the intermediate process: {}", cause.describe())
            }
            Self::IntermediateEnded(status) => {
                let status = match status {
                    NativeStatus::Exited(code) => format!("exited with status {code}"),
                    NativeStatus::Signaled(signal) => format!("was terminated by signal {signal}"),
                };
                format!("the intermediate process {status}, instead of exiting with status 0")
            }
            Self::ReceiptRead(cause) => format!(
                "cannot read the survivor's PID receipt: {}",
                cause.describe()
            ),
            Self::InvalidPid(pid) => {
                format!("the receipt contained {pid}, which is not a process ID")
            }
        }
    }
}

const FROZEN_ALLOWANCE_ADVICE: &str = "an allowance names what it named when granted. To allow the new target, grant it where the ceiling is set";

impl LaunchFailure {
    pub(crate) fn advice(&self) -> Vec<String> {
        match self {
            Self::Unavailable(cause) => cause.advice(),
            Self::Prepare(cause) => cause.advice(),
            Self::Jail(JailFailure::Membership {
                step: MembershipStep::EnterScope,
                ..
            }) => vec!["Check that the guest kernel has Landlock built in (`CONFIG_SECURITY_LANDLOCK=y`), enables the Landlock LSM at boot, and provides Landlock ABI 6 or later.".into()],
            Self::Domain(cause) => cause.advice(),
            Self::DetachInDomain(_) => vec!["Run `detach` from the session's own shell; a program that daemonises here is adopted by the session.".into()],
            Self::Pin(cause) => cause.advice(),
            Self::Projection(cause) => cause.advice(),
            Self::Parcel(cause) => cause.advice(),
            Self::Ruleset(cause) => cause.advice(),
            Self::Warrant(cause) => cause.advice(),
            Self::Seatbelt(cause) => cause.advice(),
            Self::Dacl(cause) => cause.advice(),
            Self::Launcher(cause) => cause.advice(),
            Self::BatchImage(_) => vec!["ral will not synthesize a `cmd /c` wrapper: batch-file argument quoting has no safe general encoding (CVE-2024-24576). Invoke cmd.exe explicitly only if you accept that risk, or run the underlying program directly".into()],
            _ => Vec::new(),
        }
    }
}

impl PrepareFailure {
    fn advice(&self) -> Vec<String> {
        match (self.step, &self.cause) {
            (PrepareStep::AssignJob, _) => {
                vec!["Is ral already running in a restrictive Windows Job Object?".into()]
            }
            (PrepareStep::JobKillOnClose, _) => vec!["Without this limit the child's processes could outlive ral, so ral did not create the child.".into()],
            (PrepareStep::AppContainerProfileCreate, PrepareCause::Invalid(PrepareInvalid::ProfileExists)) => vec!["Retry the launch; ral will use a fresh AppContainer profile name. If the collision recurs, investigate which programs are registering those names.".into()],
            _ => Vec::new(),
        }
    }
}

impl DomainFailure {
    pub(crate) fn advice(&self) -> Vec<String> {
        match self {
            Self::Os {
                step: DomainStep::Create | DomainStep::Open,
                ..
            } => vec!["The command did not run.".into()],
            Self::Os {
                step: DomainStep::Kill | DomainStep::Observe,
                ..
            } => vec![
                "Its processes may still be running; the session kills them when it ends.".into(),
            ],
            Self::Os {
                step: DomainStep::Remove,
                ..
            } => vec!["Nothing runs in it; the empty directory goes when the session ends.".into()],
            Self::Outlived { .. } => vec![
                "The session keeps it, listed as unkilled among its remnants, and kills it again when the session ends.".into(),
            ],
        }
    }
}

impl UnavailableFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::MissingBootPin(BinaryRole::Bwrap) => vec![
                "Is bubblewrap installed on this host and on the PATH ral was started with?".into(),
            ],
            Self::MissingBootPin(BinaryRole::Ral) => PinCause::Unavailable.advice(),
            Self::Unsupported(cause) => cause.advice(),
            Self::BwrapProbe { cause, .. } => cause.advice(),
            Self::Kernel(cause) => cause.advice(),
        }
    }
}

impl UnsupportedConfinement {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::WindowsEveryPath { .. } => {
                vec!["Grant the folders the program needs instead.".into()]
            }
            Self::WindowsAllowanceExclusion { denied, .. } => vec![format!(
                "Allow paths outside '{denied}', run a program outside it, or drop the exclusion."
            )],
        }
    }
}

impl BwrapProbeFailure {
    pub(crate) fn advice(&self) -> Vec<String> {
        match self {
            Self::Exited { stderr, .. }
                if stderr.as_ref().is_some_and(|stderr| {
                    stderr.contains("--ro-bind-fd")
                        && ["Unknown option", "unknown option", "unrecognized option"]
                            .iter()
                            .any(|phrase| stderr.contains(phrase))
                }) =>
            {
                vec!["Is bubblewrap older than 0.8.0?".into()]
            }
            Self::RootOpen(cause) => cause.advice(),
            Self::Lend(cause) => cause.advice(),
            Self::RedirectedDestinationAccepted => vec!["Is bubblewrap older than 0.10.0?".into()],
            _ => Vec::new(),
        }
    }
}

impl KernelFeatureFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::LandlockAbsent => {
                vec!["Is the kernel older than 5.13, or does it have Landlock disabled?".into()]
            }
            Self::GroupPidfd(_) => vec!["Is the kernel older than 6.9, or does a seccomp filter around ral (a container's, say) refuse `pidfd_send_signal`? Only `detach` launches, which ral does not keep, run confined without it.".into()],
            Self::LandlockProbe(_) | Self::CloseRangeAbsent => Vec::new(),
        }
    }
}

impl LauncherFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::GroupHandshake(cause) => cause.advice(),
            _ => Vec::new(),
        }
    }
}

impl GroupHandshakeFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::MissingDescriptor
            | Self::ExcessDescriptors
            | Self::DescriptorOnRecord(_)
            | Self::StartedBeforeGroup
            | Self::Unawaited => vec!["Only ral's own trampoline writes the launch report, so this is a fault in ral rather than in your command: please report it.".into()],
            Self::Truncated => vec!["Has ral reached its open-file limit (`ulimit -n`)? The kernel drops a passed descriptor it cannot install.".into()],
            _ => Vec::new(),
        }
    }
}

impl PinFailure {
    fn advice(&self) -> Vec<String> {
        self.cause.advice()
    }
}

impl PinCause {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::Unavailable => vec!["Is its executable missing or unreadable?".into()],
            Self::ChangedIdentity => vec!["Restart to pick up the new build.".into()],
            _ => Vec::new(),
        }
    }
}

impl ProjectionFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::PinnedDirectoryRedirected { .. } => {
                vec!["Make it a directory again, or retry once nothing is relinking it.".into()]
            }
            Self::Open(cause) => cause.advice(),
            Self::HiddenWorkingDirectory { .. } => {
                vec!["Run it from another directory (`cd` or `within [dir: …]`).".into()]
            }
            Self::ProcExcluded(_) => vec!["Did you mean a path inside /proc?".into()],
            _ => Vec::new(),
        }
    }
}

impl ProjectionOpenFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::Linked(_) => vec![FROZEN_ALLOWANCE_ADVICE.into()],
            Self::Failed { .. } => Vec::new(),
        }
    }
}

impl ParcelFailure {
    fn advice(&self) -> Vec<String> {
        match (&self.step, &self.cause) {
            (ParcelStep::Lend | ParcelStep::Keep, ParcelCause::Io(_)) => {
                vec!["If descriptor allocation failed, check the open-file limit with `sh -c 'ulimit -n'`, and raise it for the session with the rc's `limits: [open-files: N]`".into()]
            }
            (ParcelStep::Lift, ParcelCause::Io(_)) => {
                vec!["is the open-file limit too low to lend descriptors to the confined child? Check it with `sh -c 'ulimit -n'`, and raise it for the session with the rc's `limits: [open-files: N]`".into()]
            }
            (_, ParcelCause::ChangedBytes) => {
                vec!["Did another process open ral's descriptors through /proc?".into()]
            }
            _ => Vec::new(),
        }
    }
}

impl RulesetFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::Open(cause) => cause.advice(),
            _ => Vec::new(),
        }
    }
}

impl WarrantFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::Size { .. } => vec!["Is the command line that long?".into()],
            Self::Slot { .. }
            | Self::SlotCount(_)
            | Self::DuplicateSlot(_)
            | Self::MissingDescriptor { .. }
            | Self::NotReportSocket(_) => vec!["--warrant is how ral starts its own confined children, never a command to run by hand.".into()],
            _ => Vec::new(),
        }
    }
}

impl SeatbeltFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::AlreadyConfined(_) => vec!["Is ral itself running confined?".into()],
            Self::Profile(cause) => cause.advice(),
            _ => Vec::new(),
        }
    }
}

impl DaclFailure {
    pub(crate) fn advice(&self) -> Vec<String> {
        match self {
            Self::NotLocal(_) => vec!["Grant a folder on a local disk.".into()],
            Self::Redirected { target_kind, .. } => match target_kind {
                RedirectedTargetKind::MountedVolume => {
                    vec!["Would giving the volume a drive letter and granting that do?".into()]
                }
                RedirectedTargetKind::JunctionOrLink | RedirectedTargetKind::ReparsePoint => {
                    vec![FROZEN_ALLOWANCE_ADVICE.into()]
                }
            },
            Self::Reachable { .. } => {
                vec!["Remove that access from it, or drop the exclusion.".into()]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::{Datum, tag};

    #[test]
    fn prepare_app_container_profile_create_has_a_portable_label_and_hresult_bits() {
        let step = PrepareStep::AppContainerProfileCreate;
        let label = tag("app-container-profile-create", None);
        assert_eq!(step.encode(), label);
        assert_eq!(PrepareStep::decode(&label).unwrap(), step);
        for hresult in [i32::MIN, -2_147_024_891, -1, 0, i32::MAX] {
            let failure = PrepareFailure {
                step,
                subject: PrepareSubject::Capability("ral-profile".into()),
                cause: PrepareCause::Hresult(hresult),
            };
            let decoded = PrepareFailure::decode(&failure.clone().encode()).unwrap();
            assert_eq!(decoded, failure);
            assert_eq!(decoded.describe(), failure.describe());
        }
        assert!(PrepareStep::decode(&tag("app-container-profile", None)).is_err());
    }

    fn os() -> OsFailure {
        OsFailure {
            kind: super::super::io::IoKind::PermissionDenied,
            raw: Some(13),
            detail: None,
        }
    }

    fn observers(failure: &LaunchFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.describe(), description);
        assert_eq!(failure.advice(), advice);
        let decoded = LaunchFailure::decode(&failure.clone().encode()).unwrap();
        assert_eq!(&decoded, failure);
        assert_eq!(decoded.describe(), description);
        assert_eq!(decoded.advice(), advice);
        let error = crate::error::Error::new(super::super::Reason::Launch(Box::new(decoded)));
        assert_eq!(error.to_string(), description);
        assert!(
            error.hints().is_empty(),
            "intrinsic advice must not be stored"
        );
        let report = error.plain();
        assert!(report.contains(description), "{report}");
        let mut rest = report.as_str();
        for entry in advice {
            let (_, remaining) = rest
                .split_once(&format!("hint: {entry}"))
                .expect("ordered advice");
            assert!(!remaining.contains(entry), "advice is printed once");
            rest = remaining;
        }
    }

    #[test]
    fn preparation_causes_explain_invalid_inputs_without_schema_labels_or_secret_values() {
        for (cause, description) in [
            (
                PrepareCause::Invalid(PrepareInvalid::Nul),
                "it contains a NUL byte, which cannot cross the process-launch boundary",
            ),
            (
                PrepareCause::Invalid(PrepareInvalid::NoCapabilitySid("files".into())),
                "Windows returned no capability SID for 'files'",
            ),
            (
                PrepareCause::Invalid(PrepareInvalid::ProfileExists),
                "ral never mints a profile name twice, so another program registered it",
            ),
            (
                PrepareCause::Hresult(-2_147_024_891),
                "Windows returned HRESULT 0x80070005",
            ),
            (
                PrepareCause::Hresult(i32::MIN),
                "Windows returned HRESULT 0x80000000",
            ),
            (
                PrepareCause::Hresult(-1),
                "Windows returned HRESULT 0xffffffff",
            ),
        ] {
            observers(
                &LaunchFailure::Prepare(PrepareFailure {
                    step: PrepareStep::Environment,
                    subject: PrepareSubject::EnvironmentValue("\"TOKEN\"".into()),
                    cause,
                }),
                &format!(
                    "ral could not prepare the value of environment key \"TOKEN\": {description}"
                ),
                &[],
            );
        }
    }

    #[test]
    fn app_container_profile_collision_advises_retry_with_a_fresh_name() {
        observers(
            &LaunchFailure::Prepare(PrepareFailure {
                step: PrepareStep::AppContainerProfileCreate,
                subject: PrepareSubject::Capability("ral-profile".into()),
                cause: PrepareCause::Invalid(PrepareInvalid::ProfileExists),
            }),
            "ral could not create AppContainer profile 'ral-profile': ral never mints a profile name twice, so another program registered it",
            &[
                "Retry the launch; ral will use a fresh AppContainer profile name. If the collision recurs, investigate which programs are registering those names.",
            ],
        );
    }

    #[test]
    fn guest_scope_entry_failure_advises_checking_the_guest_kernel() {
        observers(
            &LaunchFailure::Jail(JailFailure::Membership {
                cgroup: "/guest/command".into(),
                step: MembershipStep::EnterScope,
                cause: os(),
            }),
            "guest jail: cannot enter the Landlock scope for guest cgroup '/guest/command': permission denied",
            &[
                "Check that the guest kernel has Landlock built in (`CONFIG_SECURITY_LANDLOCK=y`), enables the Landlock LSM at boot, and provides Landlock ABI 6 or later.",
            ],
        );
    }

    #[test]
    fn probe_preparation_has_its_own_tag_and_never_suggests_a_bwrap_version() {
        let mut cause = os();
        cause.detail = Some("Unknown option --ro-bind-fd".into());
        let failure = PrepareFailure {
            step: PrepareStep::ReadinessMark,
            subject: PrepareSubject::Child,
            cause: PrepareCause::Io(Box::new(IoCause {
                context: Vec::new(),
                leaf: Box::new(super::super::io::IoLeaf::Os(cause)),
            })),
        };
        let probe = BwrapProbeFailure::Prepare(failure.clone());
        assert_eq!(
            probe.clone().encode(),
            tag("prepare", Some(failure.encode()))
        );
        assert_eq!(
            BwrapProbeFailure::decode(&probe.clone().encode()).unwrap(),
            probe
        );
        observers(
            &LaunchFailure::Unavailable(UnavailableFailure::BwrapProbe {
                binary: "/bwrap".into(),
                cause: probe,
            }),
            "sandbox confinement unavailable: bwrap at '/bwrap' cannot build an envelope on this host: ral could not prepare the bwrap probe: ral could not establish the child's exec-readiness evidence: permission denied",
            &[],
        );
    }

    #[test]
    fn bwrap_version_advice_inspects_only_exited_foreign_stderr() {
        for (stderr, outdated) in [
            (None, false),
            (Some("Unknown option --ro-bind-fd"), true),
            (Some("unknown option --ro-bind-fd"), true),
            (Some("unrecognized option --ro-bind-fd"), true),
            (Some("Unknown option --something-else"), false),
            (Some("--ro-bind-fd: permission denied"), false),
            (Some("--ro-bind-fd: Bad file descriptor"), false),
        ] {
            for status in [
                NativeStatus::Exited(0),
                NativeStatus::Exited(1),
                NativeStatus::Signaled(9),
            ] {
                let cause = BwrapProbeFailure::Exited {
                    status,
                    stderr: stderr.map(str::to_owned),
                };
                let expected = if outdated {
                    vec!["Is bubblewrap older than 0.8.0?".to_owned()]
                } else {
                    vec![]
                };
                assert_eq!(cause.advice(), expected);
            }
        }
        observers(
            &LaunchFailure::Unavailable(UnavailableFailure::BwrapProbe {
                binary: "/bwrap".into(),
                cause: BwrapProbeFailure::Exited {
                    status: NativeStatus::Exited(1),
                    stderr: Some("Unknown option --ro-bind-fd".into()),
                },
            }),
            "sandbox confinement unavailable: bwrap at '/bwrap' cannot build an envelope on this host: it exited with status 1: Unknown option --ro-bind-fd",
            &["Is bubblewrap older than 0.8.0?"],
        );
        let detail = OsFailure {
            kind: super::super::io::IoKind::Other,
            raw: None,
            detail: Some("Unknown option --ro-bind-fd".into()),
        };
        let local = IoCause {
            context: vec![],
            leaf: Box::new(super::super::io::IoLeaf::Os(detail.clone())),
        };
        for cause in [
            BwrapProbeFailure::Spawn(detail),
            BwrapProbeFailure::RootOpen(ProjectionOpenFailure::Failed {
                path: "/".into(),
                cause: Box::new(local.clone()),
            }),
            BwrapProbeFailure::Lend(ParcelFailure {
                role: ParcelRole::Trampoline,
                step: ParcelStep::Lend,
                cause: ParcelCause::Io(Box::new(local)),
            }),
        ] {
            assert!(
                cause
                    .advice()
                    .iter()
                    .all(|advice| advice != "Is bubblewrap older than 0.8.0?"),
                "local/OS descriptions cannot imply a bwrap version"
            );
        }
    }

    #[test]
    fn linked_open_advice_survives_each_launch_composition() {
        let open = || ProjectionOpenFailure::Linked("/grant".into());
        let description =
            "'/grant' was granted by its real path, but it now goes through a symbolic link";
        for (failure, description) in [
            (
                LaunchFailure::Projection(ProjectionFailure::Open(open())),
                description.to_owned(),
            ),
            (
                LaunchFailure::Ruleset(RulesetFailure::Open(open())),
                description.to_owned(),
            ),
            (
                LaunchFailure::Seatbelt(SeatbeltFailure::Profile(ProjectionFailure::Open(open()))),
                format!("cannot build the Seatbelt profile: {description}"),
            ),
            (
                LaunchFailure::Unavailable(UnavailableFailure::BwrapProbe {
                    binary: "/bwrap".into(),
                    cause: BwrapProbeFailure::RootOpen(open()),
                }),
                format!(
                    "sandbox confinement unavailable: bwrap at '/bwrap' cannot build an envelope on this host: ral cannot open / to lend bwrap a descriptor: {description}"
                ),
            ),
        ] {
            observers(&failure, &description, &[FROZEN_ALLOWANCE_ADVICE]);
        }
        observers(
            &LaunchFailure::Projection(ProjectionFailure::PinnedDirectoryRedirected {
                granted: "/grant".into(),
                reached: "/new".into(),
            }),
            "the directory '/grant' is pinned for this launch, but now reaches '/new' through a symbolic link, which would be shown at its name",
            &["Make it a directory again, or retry once nothing is relinking it."],
        );
    }

    #[test]
    fn launch_report_context_is_not_intrinsic_description_or_stored_advice() {
        let failure = LaunchFailure::Pin(PinFailure {
            role: BinaryRole::Ral,
            spelling: Some("/bin/ral".into()),
            cause: PinCause::ChangedIdentity,
        });
        let reason = super::super::Reason::Launch(Box::new(failure));
        let error = crate::error::Error::new(reason.clone()).with_context("bundled tool 'cat'");
        assert_eq!(error.reason, reason);
        assert_eq!(
            error.describe(),
            "ral binary at '/bin/ral' changed since startup"
        );
        assert_eq!(
            error.to_string(),
            "bundled tool 'cat': ral binary at '/bin/ral' changed since startup"
        );
        assert_eq!(error.hints(), []);
        assert_eq!(error.reason.advice(), ["Restart to pick up the new build."]);
        assert!(
            error
                .plain()
                .contains("hint: Restart to pick up the new build.")
        );
        assert!(!format!("{:?}", reason.encode()).contains("bundled tool"));
    }
}
