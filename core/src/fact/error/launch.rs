//! Portable launch failure facts.

use super::decode::JsonInputFailure;
use super::io::{IoCause, OsFailure, StandardStream};
use super::shared::{Count, PinnedBinary, words};
use crate::authority::policy::FsOp;
use crate::data::datum::Datum;
use crate::text::plural;
use strum::IntoStaticStr;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum LaunchFailure {
    #[error("sandbox confinement unavailable: {0}")]
    Unavailable(UnavailableFailure),
    #[error("{0}")]
    Prepare(PrepareFailure),
    #[error("{0}")]
    Pin(PinFailure),
    #[error("{0}")]
    Projection(ProjectionFailure),
    #[error("{0}")]
    Parcel(ParcelFailure),
    #[error("{0}")]
    Ruleset(RulesetFailure),
    #[error("{0}")]
    Filter(FilterFailure),
    #[error("{0}")]
    Warrant(WarrantFailure),
    #[error("{0}")]
    Seatbelt(SeatbeltFailure),
    #[error("{}", dacl(.0))]
    Dacl(DaclFailure),
    #[error("{0}")]
    Place(PlaceFailure),
    #[error("{0}")]
    Budget(BudgetFailure),
    #[error("guest jail: {0}")]
    Jail(JailFailure),
    #[error("{0}")]
    Domain(DomainFailure),
    #[error(
        "this ral runs inside guest command domain `{0}`, which ends when that \
                 command is cancelled or its session ends, so nothing started here can outlive it"
    )]
    DetachInDomain(String),
    #[error("{0}")]
    Launcher(LauncherFailure),
    #[error("refused Windows batch program {0:?}")]
    BatchImage(String),
    #[error("program {program:?} started, but its survivor PID is unavailable: {cause}")]
    DetachedPid {
        program: String,
        cause: DetachedPidCause,
    },
}

/// How a helper of ral's own ended, as a predicate of it.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum NativeStatus {
    #[error("exited with status {0}")]
    Exited(i32),
    #[error("was terminated by signal {0}")]
    Signaled(i32),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum UnavailableFailure {
    #[error("{}", missing_pin(*.0))]
    MissingBootPin(PinnedBinary),
    #[error(
        "this grant's programs may write every bwrap on PATH, or a link that leads to it, so none was run: {}",
        .0.join(", ")
    )]
    WritableBwrap(Vec<String>),
    #[error("{0}")]
    Unsupported(UnsupportedConfinement),
    #[error("bwrap at '{binary}' cannot build an envelope on this host: {cause}")]
    BwrapProbe {
        binary: String,
        cause: BwrapProbeFailure,
    },
    #[error("{0}")]
    Kernel(KernelFeatureFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum UnsupportedConfinement {
    #[error(
        "every path{}, which Windows cannot enforce: a sandboxed program reaches only folders stamped for it, and ral will not stamp every drive",
        if *.excluding { " except some exclusions" } else { "" }
    )]
    WindowsEveryPath { excluding: bool },
    #[error(
        "this command is allowed '{granted}' and '{denied}' is excluded, which Windows cannot enforce together: a sandbox can be kept out of what lies beneath an allowance, but not out of the allowance itself or what holds it"
    )]
    WindowsAllowanceExclusion { granted: String, denied: String },
    #[error(
        "this Windows has no sandbox that ral can use: it needs Windows 11 24H2 or later with the updates of August 2026 (build 26100.9278, 26200.9278, 28000.2804 or later); Windows Server has none"
    )]
    PathSandboxMissing,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum BwrapProbeFailure {
    #[error("ral could not prepare the bwrap probe: {0}")]
    Prepare(PrepareFailure),
    #[error("it did not start: {0}")]
    Spawn(OsFailure),
    #[error("it {status}{}", colon(.stderr.as_deref()))]
    Exited {
        status: NativeStatus,
        stderr: Option<String>,
    },
    #[error("ral cannot open / to lend bwrap a descriptor: {0}")]
    RootOpen(ProjectionOpenFailure),
    #[error("ral cannot open / to lend bwrap a descriptor: no root object was found")]
    RootAbsent,
    #[error("{0}")]
    Lend(ParcelFailure),
    #[error(
        "it mounts a lent descriptor wherever a symlink at its destination points, rather than refusing it"
    )]
    RedirectedDestinationAccepted,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum KernelFeatureFailure {
    #[error(
        "Landlock is unavailable, so this kernel cannot enforce the grant's limits on which programs may run; ral refuses rather than run them unchecked"
    )]
    LandlockAbsent,
    #[error(
        "the Landlock version probe failed: {0}; this does not establish that Landlock is absent, so ral refuses to launch confined"
    )]
    LandlockProbe(OsFailure),
    #[error(
        "this kernel has no close_range(2) (Linux 5.9); the handoff cannot be swept, so the program would inherit it; refusing to run"
    )]
    CloseRangeAbsent,
    #[error(
        "confined commands need Linux 6.9 or later, whose pidfds can signal a process group (`PIDFD_SIGNAL_PROCESS_GROUP`); this kernel refused it: {0}"
    )]
    GroupPidfd(OsFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("ral could not {step}: {cause}")]
pub struct PrepareFailure {
    pub step: PrepareStep,
    pub cause: PrepareCause,
}

/// A step of a launch, with what it was done to.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum PrepareStep {
    #[error("connect standard streams for program '{0}'")]
    ProgramStreams(String),
    #[error("prepare the child's {0}")]
    Stream(StandardStream),
    #[error("connect the child's stderr to stdout")]
    MergeStderr,
    #[error("preserve the payload's standard streams before starting its envelope")]
    CapturePayloadStreams,
    #[error("prepare argv[{0}]")]
    Argument(Count),
    #[error("prepare program '{0}' for launch")]
    Application(String),
    #[error("prepare environment key {0}")]
    EnvironmentKey(String),
    #[error("prepare the value of environment key {0}")]
    EnvironmentValue(String),
    #[error("prepare working directory '{0}'")]
    WorkingDirectory(String),
    #[error("initialize the Windows process attribute list")]
    AttributeList,
    #[error("install the child's inherited-handle list")]
    HandleList,
    #[error("install the child's AppContainer security capabilities")]
    SecurityCapabilities,
    #[error("have Windows confine the program to the grant's paths")]
    SecurityEnvironment,
    #[error("make the admitted handles inheritable by the child")]
    HandleInheritance,
    #[error("apply the session's {0} limit")]
    SessionLimit(SessionLimit),
    #[error("apply the grant's {0} limit")]
    GrantLimit(GrantLimit),
    #[error("establish the child's process-group placement")]
    Group,
    #[error("place the child in process group {0}")]
    JoinGroup(Count),
    #[error("establish the child's exec-readiness evidence")]
    ReadinessMark,
    #[error("fork the detached survivor")]
    DetachedFork,
    #[error("create the detached survivor's session")]
    DetachedSession,
    #[error("establish the detached launch's PID handshake")]
    DetachedHandshake,
    #[error("prepare the child's Windows Job Object")]
    Job,
    #[error("set JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE on the child's Windows Job Object")]
    JobKillOnClose,
    #[error("place the suspended child in its Windows Job Object")]
    AssignJob,
    #[error("resume the child after assigning its Windows Job Object")]
    ResumeThread,
    #[error("hand the terminal to the child")]
    TerminalToChild,
    #[error("hand the terminal to process group {0}")]
    TerminalToGroup(Count),
    #[error("name the child's AppContainer profile")]
    AppContainerProfileName,
    #[error("create AppContainer profile '{0}'")]
    AppContainerProfileCreate(String),
    #[error("derive the network capability SIDs")]
    NetworkCapabilitySids,
    #[error("derive filesystem capability SID '{0}'")]
    FilesystemCapabilitySid(String),
    #[error("render the SID for capability '{0}'")]
    SidString(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum SessionLimit {
    #[error("open-file")]
    OpenFiles,
    #[error("core-file byte")]
    CoreBytes,
    #[error("stack-byte")]
    StackBytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum GrantLimit {
    #[error("core-file byte")]
    CoreBytes,
    #[error("process")]
    Processes,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum PrepareCause {
    #[error("{0}")]
    Io(Box<IoCause>),
    #[error("{0}")]
    Invalid(PrepareInvalid),
    #[error("Windows returned HRESULT 0x{:08x}", .0.cast_unsigned())]
    Hresult(i32),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum PrepareInvalid {
    #[error("it contains a NUL byte, which cannot cross the process-launch boundary")]
    Nul,
    #[error("the name of a variable cannot be empty or contain `=`")]
    VariableName,
    #[error(
        "the name a program is run under on Windows cannot be empty or contain `\"`, which has no escape there"
    )]
    ArgumentZero,
    #[error("Windows returned no capability SID for '{0}'")]
    NoCapabilitySid(String),
    #[error("ral never mints a profile name twice, so another program registered it")]
    ProfileExists,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum PinFailure {
    #[error("{PIN_UNAVAILABLE}")]
    Unavailable,
    #[error("cannot verify the pinned ral binary at '{path}': {cause}")]
    VerificationWalk { path: String, cause: Box<IoCause> },
    #[error("ral binary at '{0}' changed since startup")]
    ChangedIdentity(String),
    #[error("cannot find where the pinned {role} binary '{path}' lives now: {cause}")]
    CurrentNameRead {
        role: PinnedBinary,
        path: String,
        cause: Box<IoCause>,
    },
    #[error("cannot resolve ral's own program: {0}")]
    CurrentExecutableRead(Box<IoCause>),
    #[error("a pin must name an absolute path, but '{0}' is relative")]
    RelativePath(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ProjectionFailure {
    #[error(
        "sandbox grant path {0} is not valid Unicode; refusing to render a sandbox rule that could name the wrong path"
    )]
    UnrenderablePath(String),
    #[error(
        "the directory '{granted}' is pinned for this launch, but now reaches '{reached}' through a symbolic link, which would be shown at its name"
    )]
    PinnedDirectoryRedirected { granted: String, reached: String },
    #[error(
        "the folder '{folder}' is closed, so what the grant denies at '{exclusion}' cannot be seen, and a command could open the folder"
    )]
    ClosedFolder { folder: String, exclusion: String },
    #[error("{0}")]
    Open(ProjectionOpenFailure),
    #[error("cannot resolve '{path}': {cause}")]
    Resolve { path: String, cause: Box<IoCause> },
    #[error("cannot {step} '{path}' to grant around an exclusion: {cause}")]
    Carve {
        path: String,
        step: CarveStep,
        cause: Box<IoCause>,
    },
    #[error("cannot copy the handle on '{path}': {cause}")]
    CopyHandle { path: String, cause: Box<IoCause> },
    #[error(
        "the working directory '{cwd}' is excluded by '{exclusion}', and no confined command can start inside an exclusion"
    )]
    HiddenWorkingDirectory { cwd: String, exclusion: String },
    #[error(
        "the grant denies '{0}', which hides /proc; the envelope needs /proc to start its program"
    )]
    ProcExcluded(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ProjectionOpenFailure {
    #[error("'{0}' was granted by its real path, but it now goes through a symbolic link")]
    Linked(String),
    #[error("cannot open '{path}': {cause}")]
    Failed { path: String, cause: Box<IoCause> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
#[strum(serialize_all = "kebab-case")]
pub enum CarveStep {
    OpenDirectory,
    ListDirectory,
    LocateEntry,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
#[error("{}", parcel(.role, *.step, .cause))]
pub struct ParcelFailure {
    pub role: ParcelRole,
    pub step: ParcelStep,
    pub cause: ParcelCause,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ParcelRole {
    #[error("the warrant parcel")]
    Warrant,
    #[error("the seccomp filter parcel")]
    Seccomp,
    #[error("the bwrap arguments parcel")]
    BwrapArgs,
    #[error("the confined launch's report socket")]
    ReportSocket,
    #[error("the trampoline program")]
    Trampoline,
    #[error("the Landlock ruleset descriptor")]
    Ruleset,
    #[error("the bind mount at '{0}'")]
    Bind(String),
    #[error("payload {0}")]
    PayloadStream(StandardStream),
    #[error("the envelope's null streams")]
    EnvelopeNullStreams,
    #[error("the envelope's diagnostic stream")]
    EnvelopeDiagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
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

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum ParcelCause {
    #[error("{0}")]
    Io(Box<IoCause>),
    #[error("the parcel changed before it was sealed")]
    ChangedBytes,
    #[error("a {bytes}-byte parcel does not fit a socket: {cause}")]
    SocketTooSmall { bytes: Count, cause: Box<IoCause> },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum RulesetFailure {
    #[error("this kernel refused the Landlock ruleset: {0}")]
    Create(OsFailure),
    #[error("cannot admit '{name}' to the Landlock ruleset: {cause}")]
    Admit { name: String, cause: Box<IoCause> },
    #[error("{0}")]
    Open(ProjectionOpenFailure),
    #[error("cannot enter the Landlock ruleset: {0}; refusing to run unconfined")]
    Restrict(OsFailure),
    #[error(
        "the launch promised a Landlock ruleset at fd {0} and none arrived; refusing to run unconfined"
    )]
    MissingFd(i32),
    #[error(
        "the envelope has no root to admit to the Landlock ruleset; refusing to run unconfined"
    )]
    MissingRoot,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum FilterFailure {
    #[error("seccomp does not support architecture '{architecture}': {detail}")]
    Arch {
        architecture: String,
        detail: String,
    },
    #[error("the seccomp deny-set failed to compile: {0}")]
    Compile(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum WarrantFailure {
    #[error(
        "{spelling:?} names no {field} handoff descriptor; expected plain digits naming fd 98 or above"
    )]
    Slot {
        field: HandoffField,
        spelling: String,
    },
    #[error(
        "--warrant descriptor-argument count is {0}; expected 2 (warrant and report), or 5 under a Linux envelope"
    )]
    SlotCount(Count),
    #[error("two handoff owners name fd {0}; one would be closed twice")]
    DuplicateSlot(i32),
    #[error("no {field} descriptor at fd {fd}")]
    MissingDescriptor { field: HandoffField, fd: i32 },
    #[error("fd {0} is not ral's report socket")]
    NotReportSocket(i32),
    #[error("cannot decode the warrant: {0}")]
    Decode(JsonInputFailure),
    #[error("the warrant names an unknown bundled tool, {0:?}")]
    UnknownBundledTool(String),
    #[error("the warrant's bwrap option {0} holds a NUL byte, which would end it early")]
    BwrapOptionNul(Count),
    #[error("the warrant is {actual} bytes, over its {limit}-byte cap")]
    Size { actual: Count, limit: Count },
    #[error("cannot read the warrant: {0}")]
    Read(Box<IoCause>),
    #[error("cannot inspect the warrant's memfd seals: {0}")]
    SealProbe(OsFailure),
    #[error("the warrant's memfd lacks required seals; refusing it")]
    MissingSeals,
    #[error("cannot rewind the warrant: {0}")]
    Rewind(OsFailure),
    #[error("the warrant is not a socket; refusing it")]
    NotSocket,
    #[error("cannot stat the warrant: {0}")]
    SocketStat(OsFailure),
    #[error("cannot install payload {stream} from fd {slot}: {cause}")]
    StreamInstall {
        stream: StandardStream,
        // Not `source`, which `thiserror` takes for the cause.
        #[datum("source")]
        slot: i32,
        cause: OsFailure,
    },
    #[error("{0}")]
    DescriptorSweep(DescriptorSweepFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum HandoffField {
    #[error("warrant")]
    Warrant,
    #[error("report")]
    Report,
    #[error("{0} stream")]
    Stream(StandardStream),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum DescriptorSweepFailure {
    #[error(
        "cannot close inherited descriptors {first} through {last} with close_range(2): {cause}; refusing to run"
    )]
    CloseRange {
        first: Count,
        last: Count,
        cause: OsFailure,
    },
    #[error("cannot set the report socket at fd {fd} close-on-exec: {cause}; refusing to run")]
    SetReportCloexec { fd: i32, cause: OsFailure },
    #[error(
        "cannot size the proc_pidinfo(PROC_PIDLISTFDS) buffer: {} {} not addressable by that API; refusing to run",
        .0, if .0.to_u64() == 1 { "byte is" } else { "bytes are" }
    )]
    BufferTooLarge(Count),
    #[error("proc_pidinfo(PROC_PIDLISTFDS) failed: {0}; refusing to run")]
    ListDescriptors(OsFailure),
    #[error("proc_pidinfo(PROC_PIDLISTFDS) returned {}, not a whole number of {width}-byte descriptor records; refusing to run", plural(.bytes.to_u64(), "byte"))]
    PartialDescriptorRecord { bytes: Count, width: Count },
    #[error("cannot close inherited fd {fd}: {cause}; refusing to run")]
    CloseDescriptor { fd: i32, cause: OsFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum SeatbeltFailure {
    #[error(
        "this process is already inside a macOS sandbox profile and macOS will not let it enter a second, so the launch is refused rather than run under that wider profile{}",
        colon(.0.as_deref())
    )]
    AlreadyConfined(Option<String>),
    #[error("cannot build the Seatbelt profile: {0}")]
    Profile(ProjectionFailure),
    #[error("the Seatbelt profile contains a NUL byte")]
    Nul,
    #[error("cannot enter the Seatbelt sandbox: {cause}{}", colon(.detail.as_deref()))]
    Entry {
        cause: OsFailure,
        detail: Option<String>,
    },
}

/// Why Windows cannot be told of a place, or ral cannot hold it, for a launch.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum PlaceFailure {
    #[error(
        "'{0}' is not on a local fixed volume; Windows confines no program by a path on a network share, a removable drive or an unnamed volume"
    )]
    NotLocal(String),
    #[error("Windows is told of places by text, but {0} is not valid Unicode")]
    NotUnicode(String),
    #[error(
        "the grant names '{named}', but '{at}' is now a junction, a symbolic link or a mounted volume"
    )]
    Redirected { named: String, at: String },
    #[error(
        "the grant names '{named}', which Windows calls '{found}'; ral cannot compare the two names"
    )]
    Renamed { named: String, found: String },
    #[error(
        "'{0}' must stay where it is while the program runs, since the grant denies something there, but another program is moving it, or holds it open so that it can"
    )]
    Moving(String),
    #[error("cannot tell what lies at '{at}', which the grant names: {cause}")]
    Unseen { at: String, cause: Box<IoCause> },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum DaclFailure {
    #[error(
        "'{0}' is not on a local fixed volume; network shares, removable drives, and unnamed volumes cannot be granted"
    )]
    NotLocal(String),
    #[error(
        "Windows grants name their objects by text, but {0} is not valid Unicode; refusing an unfaithful spelling rather than approximating it"
    )]
    NotUnicode(String),
    #[error("'{granted}' was granted by its real path, but '{at}' {target_kind}")]
    Redirected {
        granted: String,
        at: String,
        target_kind: RedirectedTargetKind,
    },
    #[error(
        "'{0}' has no permission list, so Windows lets everyone do everything with it; adding the sandbox's entry would make a list of that entry alone and shut everyone else out, you included"
    )]
    NoPermissionList(String),
    #[error("WRITE_DAC denied on '{path}' during {operation}: {cause}")]
    WriteDacDenied {
        path: String,
        operation: DaclOperation,
        cause: OsFailure,
    },
    #[error(
        "sandbox confinement unavailable: '{at}' is excluded{}, but a sandboxed program could still {} it: its permissions may admit every Windows sandbox (as ALL APPLICATION PACKAGES does), or it may retain access inherited from an allowed folder (for example, through a hard-linked file), and Windows cannot take such access away",
        if at == denied { String::new() } else { format!(" (it lies inside the excluded '{denied}')") },
        match from { FsOp::Read => "open", FsOp::Write => "write" }
    )]
    /// `from` is the least op that the exclusion takes away.
    Reachable {
        denied: String,
        at: String,
        from: FsOp,
    },
    #[error("cannot {operation}: {cause}")]
    AccessCheck {
        operation: AccessCheckOperation,
        cause: OsFailure,
    },
    #[error("{operation} failed on '{path}': {cause}")]
    Win32 {
        path: String,
        operation: DaclOperation,
        cause: DaclWin32Cause,
    },
    #[error("the DACL stamp store could not be read or written: {0}")]
    StoreIo(Box<IoCause>),
    #[error("{0}")]
    InvalidSid(SidFailure),
    #[error("timed out acquiring DACL mutex on '{path}' after {timeout_ms} ms")]
    MutexTimeout { path: String, timeout_ms: Count },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum RedirectedTargetKind {
    #[error(
        "is where a volume is mounted; a volume mounted in a folder cannot be granted on Windows because it cannot be told from a junction"
    )]
    MountedVolume,
    #[error("is now a junction or symbolic link")]
    JunctionOrLink,
    #[error("is now a reparse point")]
    ReparsePoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum AccessCheckOperation {
    #[error("initialize the Authz resource manager with AuthzInitializeResourceManager")]
    InitializeResourceManager,
    #[error("open the process token for the Authz exclusion check with OpenProcessToken")]
    OpenProcessToken,
    #[error("initialize the Authz client context with AuthzInitializeContextFromToken")]
    InitializeContextFromToken,
    #[error(
        "set the Authz context's AppContainer information with AuthzSetAppContainerInformation"
    )]
    SetAppContainerInformation,
    #[error("verify the sandbox exclusion with AuthzAccessCheck")]
    Check,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, IntoStaticStr, Error)]
#[error("{}", words(self))]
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

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum DaclWin32Cause {
    #[error("{0}")]
    Io(Box<IoCause>),
    #[error("unexpected wait result: {0}")]
    UnexpectedWaitResult(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum SidFailure {
    #[error("the DACL SID is empty")]
    Empty,
    #[error("the DACL SID is {bytes} bytes, over its {limit}-byte limit")]
    TooLong { bytes: Count, limit: Count },
    #[error("cannot parse Windows SID {text:?}: {cause}")]
    Parse { text: String, cause: OsFailure },
    #[error("the Windows SID parser returned an invalid SID for {0:?}")]
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum BudgetFailure {
    #[error(
        "cannot read kern.maxprocperuid: {0}; refusing to start the command without a process budget"
    )]
    ReadCeiling(OsFailure),
    #[error(
        "kern.maxprocperuid returned invalid process ceiling {0}; refusing to start the command without a process budget"
    )]
    InvalidCeiling(i32),
    #[error(
        "cannot set the child's Windows Job Object budget to {limit}: {cause}; refusing to start the command without that budget"
    )]
    SetBudget {
        limit: Count,
        cause: BudgetSetFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum BudgetSetFailure {
    #[error("cannot create the budget's Windows Job Object: {0}")]
    CreateJob(OsFailure),
    #[error("cannot set the Windows Job Object's active-process limit: {0}")]
    SetJobLimit(OsFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum JailFailure {
    #[error(
        "cannot write {file} in cgroup '{cgroup}': {cause}; refusing to run the command without this limit"
    )]
    Limit {
        cgroup: String,
        file: CgroupLimitFile,
        cause: Box<IoCause>,
    },
    #[error("cannot {step} for guest cgroup '{cgroup}': {cause}")]
    Membership {
        cgroup: String,
        step: MembershipStep,
        cause: OsFailure,
    },
}

/// Failure to manage a guest command's process domain.
#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum DomainFailure {
    #[error("could not {step} guest command domain `{domain}`: {cause}")]
    Os {
        domain: String,
        step: DomainStep,
        cause: OsFailure,
    },
    #[error(
        "guest command domain `{domain}` {} {grace_ms} ms after ral killed it", held(.pids)
    )]
    Outlived {
        domain: String,
        grace_ms: Count,
        pids: Vec<u32>,
    },
}

fn held(pids: &[u32]) -> String {
    if pids.is_empty() {
        return "was still populated".into();
    }
    let pids: Vec<_> = pids.iter().map(u32::to_string).collect();
    format!("still held processes {}", pids.join(", "))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum DomainStep {
    #[error("create")]
    Create,
    #[error("open")]
    Open,
    #[error("kill the processes in")]
    Kill,
    #[error("read whether processes remain in")]
    Observe,
    #[error("remove")]
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
#[allow(
    clippy::enum_variant_names,
    reason = "names match cgroupfs control files memory.max, pids.max, cpu.max"
)]
pub enum CgroupLimitFile {
    #[error("memory.max")]
    MemoryMax,
    #[error("pids.max")]
    PidsMax,
    #[error("cpu.max")]
    CpuMax,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum MembershipStep {
    #[error("open cgroup.procs")]
    OpenProcs,
    #[error("write the child PID to cgroup.procs")]
    WritePid,
    #[error("create an isolated network namespace")]
    UnshareNetwork,
    #[error("open the loopback configuration socket")]
    LoopbackSocket,
    #[error("enable loopback")]
    EnableLoopback,
    #[error("drop supplementary groups")]
    DropGroups,
    #[error("set the jail GID")]
    SetGid,
    #[error("set the jail UID")]
    SetUid,
    #[error("enable no_new_privs")]
    NoNewPrivileges,
    #[error("enter the Landlock scope")]
    EnterScope,
    #[error("mark inherited descriptors close-on-exec")]
    MarkDescriptors,
    #[error("install the seccomp filter")]
    InstallFilter,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum LauncherFailure {
    #[error("cannot start {launcher}: {cause}; the command never ran")]
    Exec {
        launcher: LauncherRole,
        cause: OsFailure,
    },
    #[error(
        "{launcher} ended before reporting whether the program started{}",
        stderr.as_deref().map_or_else(
            || "; no startup diagnostic was captured".into(),
            |stderr| format!(": {stderr}"),
        )
    )]
    DiedBeforeReport {
        launcher: LauncherRole,
        stderr: Option<String>,
    },
    #[error("cannot read the trampoline's launch report: {0}")]
    ReportRead(Box<IoCause>),
    #[error("the trampoline's launch report contains unknown tag {0}")]
    ReportUnknownTag(u8),
    #[error("the trampoline reported the program's end before reporting its start")]
    ReportEndedBeforeStarted,
    #[error("cannot decode the trampoline's launch refusal: {0}")]
    ReportDecode(JsonInputFailure),
    #[error(
        "the encoded launch refusal is {actual} bytes, exceeding the report's {limit}-byte limit; the original refusal could not be transmitted"
    )]
    ReportEncodingTooLarge { actual: Count, limit: Count },
    #[error("cannot create the child-setup channel for {subject}: {cause}")]
    ChildPipe {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    #[error("cannot fork {subject}: {cause}")]
    ChildFork {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    #[error("ral's child setup failed before starting {subject}: {cause}")]
    ChildSetup {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    #[error("the child for {0} died without reporting completion of its setup")]
    ChildDiedBeforeSetup(LaunchImageSubject),
    #[error("ral could not spawn {subject} before setup completion was established: {cause}")]
    SpawnBeforeSetup {
        subject: LaunchImageSubject,
        cause: OsFailure,
    },
    #[error("ral could not construct the execution request for {subject}: {cause}")]
    NonNativeExecError {
        subject: LaunchImageSubject,
        cause: Box<IoCause>,
    },
    #[error("{0}")]
    AnchorReadiness(AnchorReadinessFailure),
    #[error("the group handshake failed: {}; {}", .0, consequence(.0))]
    GroupHandshake(GroupHandshakeFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum, Error)]
pub enum LauncherRole {
    #[error("ral's sandbox trampoline")]
    RalTrampoline,
    #[error("bwrap")]
    Bwrap,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum LaunchImageSubject {
    #[error("program '{0}'")]
    File(String),
    #[error("bundled tool '{0}'")]
    Bundled(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum AnchorReadinessFailure {
    #[error("cannot read the pipeline anchor's readiness report: {0}")]
    Read(Box<IoCause>),
    #[error("the pipeline anchor reported readiness byte {0}, expected 0")]
    UnexpectedByte(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum GroupHandshakeFailure {
    #[error("the trampoline's group record carried no descriptor")]
    MissingDescriptor,
    #[error("the trampoline's group record carried more than one descriptor")]
    ExcessDescriptors,
    #[error(
        "the kernel truncated the descriptors attached to the trampoline's report (MSG_CTRUNC)"
    )]
    Truncated,
    #[error(
        "a descriptor arrived on the trampoline's report record {0}, but only the group record carries one"
    )]
    DescriptorOnRecord(u8),
    #[error("the descriptor on the trampoline's group record cannot signal a process group: {0}")]
    NotAGroup(OsFailure),
    #[error(
        "the trampoline reported the program's start before handing over the payload's process group"
    )]
    StartedBeforeGroup,
    #[error("cannot receive the trampoline's group record: {0}")]
    Receive(Box<IoCause>),
    #[error("cannot acknowledge the trampoline's group record: {0}")]
    Acknowledge(Box<IoCause>),
    #[error("the trampoline cannot open a pidfd on its own process group: {0}")]
    Acquire(OsFailure),
    #[error("the trampoline cannot send its group record: {0}")]
    Send(OsFailure),
    #[error(
        "ral closed the report socket, or answered with a byte other than its acknowledgement, instead of acknowledging the trampoline's group record"
    )]
    Unacknowledged,
    #[error(
        "the trampoline handed over a process group where ral awaited none: a detached launch's, or a second"
    )]
    Unawaited,
}

#[derive(Debug, Clone, PartialEq, Eq, Datum, Error)]
pub enum DetachedPidCause {
    #[error("the reaper never reported the intermediate process's exit")]
    ReaperSilent,
    #[error("cannot reap the intermediate process: {0}")]
    Reap(Box<IoCause>),
    #[error("the intermediate process {0}, instead of exiting with status 0")]
    IntermediateEnded(NativeStatus),
    #[error("cannot read the survivor's PID receipt: {0}")]
    ReceiptRead(Box<IoCause>),
    #[error("the receipt contained {0}, which is not a process ID")]
    InvalidPid(i32),
}

const PIN_UNAVAILABLE: &str = "ral could not pin its own program at startup, so it cannot vouch that the sandboxed copy is itself; refusing to launch it";

/// An exclusion that cannot hold says so itself.
fn dacl(cause: &DaclFailure) -> String {
    match cause {
        DaclFailure::Reachable { .. } => cause.to_string(),
        _ => format!("AppContainer confinement failed: {cause}"),
    }
}

/// `: detail`, or nothing.
fn colon(detail: Option<&str>) -> String {
    detail.map_or_else(String::new, |detail| format!(": {detail}"))
}

fn missing_pin(binary: PinnedBinary) -> &'static str {
    match binary {
        PinnedBinary::Bwrap => {
            "ral could not find and pin bwrap at startup; a grant confines every external command under bubblewrap, so nothing can start under this grant without it"
        }
        PinnedBinary::Ral => PIN_UNAVAILABLE,
    }
}

/// A changed or oversized parcel is its own account: neither step nor role adds to it.
fn parcel(role: &ParcelRole, step: ParcelStep, cause: &ParcelCause) -> String {
    let ParcelCause::Io(cause) = cause else {
        return cause.to_string();
    };
    let operation = match step {
        ParcelStep::Lend | ParcelStep::Keep => {
            format!("prepare a descriptor for {role} to hand to the confined child")
        }
        ParcelStep::Lift => {
            format!("copy a descriptor for {role} to fd 98 or above for the confined child")
        }
        ParcelStep::SetSendBuffer => format!("set the send buffer for {role}"),
        ParcelStep::SetReceiveBuffer => format!("set the receive buffer for {role}"),
        ParcelStep::SetNonblocking => format!("make {role} nonblocking"),
        _ => format!("{step} {role}"),
    };
    format!("cannot {operation}: {cause}")
}

/// What a failed handshake left of the program.
fn consequence(failure: &GroupHandshakeFailure) -> &'static str {
    match failure {
        GroupHandshakeFailure::StartedBeforeGroup => {
            "the program started, but ral holds no pidfd through which to signal its process group by identity rather than by number"
        }
        _ => {
            "the program was not started, because ral starts a confined command it keeps (any but `detach`) only once its trampoline has handed ral a pidfd on the payload's process group, through which ral signals that group by identity rather than by number"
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
            Self::Place(cause) => cause.advice(),
            Self::Launcher(cause) => cause.advice(),
            Self::BatchImage(_) => vec!["ral will not synthesize a `cmd /c` wrapper: batch-file argument quoting has no safe general encoding (CVE-2024-24576). Invoke cmd.exe explicitly only if you accept that risk, or run the underlying program directly".into()],
            _ => Vec::new(),
        }
    }
}

impl PrepareFailure {
    fn advice(&self) -> Vec<String> {
        match (&self.step, &self.cause) {
            (PrepareStep::AssignJob, _) => {
                vec!["Is ral already running in a restrictive Windows Job Object?".into()]
            }
            (PrepareStep::JobKillOnClose, _) => vec!["Without this limit the child's processes could outlive ral, so ral did not create the child.".into()],
            (PrepareStep::AppContainerProfileCreate(_), PrepareCause::Invalid(PrepareInvalid::ProfileExists)) => vec!["Retry the launch; ral will use a fresh AppContainer profile name. If the collision recurs, investigate which programs are registering those names.".into()],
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
            Self::MissingBootPin(PinnedBinary::Bwrap) => vec![
                "Is bubblewrap installed on this host and on the PATH ral was started with?".into(),
            ],
            Self::MissingBootPin(PinnedBinary::Ral) => PinFailure::Unavailable.advice(),
            Self::WritableBwrap(_) => vec![
                "Install bubblewrap where the grant does not write, as the system's package does, or take that folder out of the grant's writes. Remove any bwrap there that you did not put.".into(),
            ],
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
            Self::PathSandboxMissing => vec![
                "Run Windows Update; or, where something else is the boundary, start with `--base dangerous`.".into(),
            ],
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
        match self {
            Self::Unavailable => vec!["Is its executable missing or unreadable?".into()],
            Self::ChangedIdentity(_) => vec!["Restart to pick up the new build.".into()],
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
            Self::ClosedFolder { folder, .. } => vec![format!(
                "Open it outside the grant, then make the grant anew, so that it sees what is there: {}",
                crate::text::code(&format!(
                    "chmod u+x {}",
                    crate::syntax::quote::quote_word(folder)
                ))
            )],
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

impl PlaceFailure {
    fn advice(&self) -> Vec<String> {
        match self {
            Self::NotLocal(_) => vec!["Name a folder on a local disk instead.".into()],
            Self::NotUnicode(_) | Self::Unseen { .. } => Vec::new(),
            Self::Redirected { .. } => vec![FROZEN_ALLOWANCE_ADVICE.into()],
            Self::Renamed { found, .. } => vec![format!("Name it '{found}' in the grant.")],
            Self::Moving(_) => vec!["Run it again once that program has let it go.".into()],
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
            Self::NoPermissionList(path) => vec![format!(
                "Give it one (`icacls \"{path}\" /reset` puts there what it inherits from its folder), or leave it out of the grant, as you must on a FAT or exFAT drive, which keeps no permission lists."
            )],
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
    use crate::error::Error;
    use crate::fact::{IoKind, IoLeaf};

    fn os(detail: Option<&str>) -> OsFailure {
        OsFailure {
            kind: IoKind::PermissionDenied,
            raw: detail.is_none().then_some(13),
            detail: detail.map(Into::into),
        }
    }

    fn io(cause: OsFailure) -> IoCause {
        IoCause::new(IoLeaf::Os(cause))
    }

    fn check(failure: &LaunchFailure, description: &str, advice: &[&str]) {
        assert_eq!(failure.to_string(), description);
        assert_eq!(failure.advice(), advice, "{description}");
    }

    #[test]
    fn a_preparation_is_explained_without_schema_labels_or_secret_values() {
        for (cause, description) in [
            (
                PrepareCause::Invalid(PrepareInvalid::Nul),
                "it contains a NUL byte, which cannot cross the process-launch boundary",
            ),
            (
                PrepareCause::Invalid(PrepareInvalid::VariableName),
                "the name of a variable cannot be empty or contain `=`",
            ),
            (
                PrepareCause::Invalid(PrepareInvalid::NoCapabilitySid("files".into())),
                "Windows returned no capability SID for 'files'",
            ),
            (
                PrepareCause::Hresult(-2_147_024_891),
                "Windows returned HRESULT 0x80070005",
            ),
        ] {
            let failure = PrepareFailure {
                step: PrepareStep::EnvironmentValue("\"TOKEN\"".into()),
                cause,
            };
            check(
                &LaunchFailure::Prepare(failure),
                &format!(
                    "ral could not prepare the value of environment key \"TOKEN\": {description}"
                ),
                &[],
            );
        }
        check(
            &LaunchFailure::Prepare(PrepareFailure {
                step: PrepareStep::AppContainerProfileCreate("ral-profile".into()),
                cause: PrepareCause::Invalid(PrepareInvalid::ProfileExists),
            }),
            "ral could not create AppContainer profile 'ral-profile': ral never mints a profile name twice, so another program registered it",
            &[
                "Retry the launch; ral will use a fresh AppContainer profile name. If the collision recurs, investigate which programs are registering those names.",
            ],
        );
    }

    #[test]
    fn a_guest_without_landlock_scopes_is_told_what_its_kernel_needs() {
        check(
            &LaunchFailure::Jail(JailFailure::Membership {
                cgroup: "/guest/command".into(),
                step: MembershipStep::EnterScope,
                cause: os(None),
            }),
            "guest jail: cannot enter the Landlock scope for guest cgroup '/guest/command': permission denied",
            &[
                "Check that the guest kernel has Landlock built in (`CONFIG_SECURITY_LANDLOCK=y`), enables the Landlock LSM at boot, and provides Landlock ABI 6 or later.",
            ],
        );
    }

    #[test]
    fn only_bwraps_own_stderr_can_blame_its_version() {
        const OUTDATED: &str = "Is bubblewrap older than 0.8.0?";
        const UNKNOWN: &str = "Unknown option --ro-bind-fd";
        for (stderr, outdated) in [
            (None, false),
            (Some(UNKNOWN), true),
            (Some("unrecognized option --ro-bind-fd"), true),
            (Some("Unknown option --something-else"), false),
            (Some("--ro-bind-fd: permission denied"), false),
        ] {
            for status in [NativeStatus::Exited(1), NativeStatus::Signaled(9)] {
                let stderr = stderr.map(Into::into);
                let advice = BwrapProbeFailure::Exited { status, stderr }.advice();
                assert_eq!(advice, [OUTDATED][..usize::from(outdated)]);
            }
        }
        let probe = |cause| {
            LaunchFailure::Unavailable(UnavailableFailure::BwrapProbe {
                binary: "/bwrap".into(),
                cause,
            })
        };
        check(
            &probe(BwrapProbeFailure::Exited {
                status: NativeStatus::Exited(1),
                stderr: Some(UNKNOWN.into()),
            }),
            "sandbox confinement unavailable: bwrap at '/bwrap' cannot build an envelope on this host: it exited with status 1: Unknown option --ro-bind-fd",
            &[OUTDATED],
        );
        check(
            &probe(BwrapProbeFailure::Prepare(PrepareFailure {
                step: PrepareStep::ReadinessMark,
                cause: PrepareCause::Io(Box::new(io(os(Some(UNKNOWN))))),
            })),
            "sandbox confinement unavailable: bwrap at '/bwrap' cannot build an envelope on this host: ral could not prepare the bwrap probe: ral could not establish the child's exec-readiness evidence: permission denied",
            &[],
        );
        let local = || Box::new(io(os(Some(UNKNOWN))));
        for cause in [
            BwrapProbeFailure::Spawn(os(Some(UNKNOWN))),
            BwrapProbeFailure::RootOpen(ProjectionOpenFailure::Failed {
                path: "/".into(),
                cause: local(),
            }),
            BwrapProbeFailure::Lend(ParcelFailure {
                role: ParcelRole::Trampoline,
                step: ParcelStep::Lend,
                cause: ParcelCause::Io(local()),
            }),
        ] {
            assert!(cause.advice().iter().all(|advice| advice != OUTDATED));
        }
    }

    #[test]
    fn a_relinked_allowance_keeps_its_advice_in_each_composition() {
        const LINKED: &str =
            "'/grant' was granted by its real path, but it now goes through a symbolic link";
        let open = || ProjectionOpenFailure::Linked("/grant".into());
        for (failure, description) in [
            (
                LaunchFailure::Projection(ProjectionFailure::Open(open())),
                LINKED.to_owned(),
            ),
            (
                LaunchFailure::Ruleset(RulesetFailure::Open(open())),
                LINKED.to_owned(),
            ),
            (
                LaunchFailure::Seatbelt(SeatbeltFailure::Profile(ProjectionFailure::Open(open()))),
                format!("cannot build the Seatbelt profile: {LINKED}"),
            ),
            (
                LaunchFailure::Unavailable(UnavailableFailure::BwrapProbe {
                    binary: "/bwrap".into(),
                    cause: BwrapProbeFailure::RootOpen(open()),
                }),
                format!(
                    "sandbox confinement unavailable: bwrap at '/bwrap' cannot build an envelope on this host: ral cannot open / to lend bwrap a descriptor: {LINKED}"
                ),
            ),
        ] {
            check(&failure, &description, &[FROZEN_ALLOWANCE_ADVICE]);
        }
        check(
            &LaunchFailure::Projection(ProjectionFailure::PinnedDirectoryRedirected {
                granted: "/grant".into(),
                reached: "/new".into(),
            }),
            "the directory '/grant' is pinned for this launch, but now reaches '/new' through a symbolic link, which would be shown at its name",
            &["Make it a directory again, or retry once nothing is relinking it."],
        );
    }

    /// Advice is the reason's own, and printed once; context is the report's.
    #[test]
    fn a_launch_report_adds_context_and_prints_the_reasons_advice() {
        let reason = super::super::Reason::Launch(Box::new(LaunchFailure::Pin(
            PinFailure::ChangedIdentity("/bin/ral".into()),
        )));
        let error = Error::new(reason).with_context("bundled tool 'cat'");
        let description = "ral binary at '/bin/ral' changed since startup";
        assert_eq!(error.describe(), description);
        assert_eq!(
            error.to_string(),
            format!("bundled tool 'cat': {description}")
        );
        assert_eq!(error.hints(), []);
        let report = error.plain();
        let advice = "hint: Restart to pick up the new build.";
        assert_eq!(report.matches(advice).count(), 1, "{report}");
    }
}
