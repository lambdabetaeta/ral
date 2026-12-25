#![deny(clippy::wildcard_enum_match_arm)]

use exarch::card::{Card, Diff, Field, Hunk, Mark, Measure, Span};
use exarch::clock;
use exarch::provider::accounts::{self, Entry};
use exarch::record::AgentState;
use exarch::record::fault::{Datum, Readout, Remedy};
use ral_core::path::{basename, extension};
use serde::Serialize;
use std::path::PathBuf;
use ts_rs::TS;

use crate::assistant::runtime::Proof;
use crate::folder::changes::{Change, JobReport};
use crate::folder::diff::Undiffed;
use crate::product::{Product, RuntimeMode};
use exarch::policy::Profile as PolicyProfile;
use exarch::provider::{self, Selected};
use vm_manager::{StopEvidence, Withdrawn};

#[derive(Serialize, Clone, Copy, PartialEq, Eq, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum Source {
    None,
    SignedIn,
    Keyless,
    Vault,
    /// Environment keys outrank saved keys.
    Environment,
}

impl From<accounts::Source> for Source {
    fn from(source: accounts::Source) -> Self {
        match source {
            accounts::Source::None => Self::None,
            accounts::Source::SignedIn => Self::SignedIn,
            accounts::Source::Keyless => Self::Keyless,
            accounts::Source::Vault => Self::Vault,
            accounts::Source::Environment => Self::Environment,
        }
    }
}

#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Account {
    /// Commands use this id; labels are display-only and need not be unique.
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) source: Source,
    /// At most the last four key characters.
    pub(crate) hint: Option<String>,
    pub(crate) shadowed: Option<String>,
    pub(crate) env_var: Option<String>,
    /// The service a signed-in account signs in to.
    pub(crate) login: Option<SignInService>,
    pub(crate) endpoint: Option<String>,
    pub(crate) protocol: Option<String>,
    pub(crate) withdrawable: bool,
}

impl From<Entry> for Account {
    fn from(entry: Entry) -> Self {
        Self {
            id: entry.id,
            label: entry.label,
            source: entry.source.into(),
            hint: entry.hint,
            shadowed: entry.shadowed,
            env_var: entry.env_var,
            login: entry.login.map(Into::into),
            endpoint: entry.endpoint,
            protocol: entry.protocol,
            withdrawable: entry.withdrawable,
        }
    }
}

#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct AccountList {
    pub(crate) accounts: Vec<Account>,
    pub(crate) vault: String,
    pub(crate) protocols: Vec<String>,
}

/// Unknown model capabilities admit reasoning; gray out only on positive absence.
#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ModelChoice {
    pub(crate) name: String,
    pub(crate) reasoning: bool,
}

#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Models {
    Loading,
    Listed { choices: Vec<ModelChoice> },
    Failed { reason: String },
}

#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ProviderChoice {
    /// Round-trips through Choice by account id, never by display label.
    pub(crate) account: String,
    pub(crate) label: String,
    pub(crate) models: Models,
}

#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ModelMenu {
    pub(crate) providers: Vec<ProviderChoice>,
    pub(crate) efforts: Vec<String>,
    pub(crate) default_effort: String,
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Opening {
    pub(crate) account: String,
    pub(crate) label: String,
    pub(crate) model: String,
    /// The effort actually in force after capability masking.
    pub(crate) effort: String,
}

impl From<&Selected> for Opening {
    fn from(selected: &Selected) -> Self {
        // Every pick a window makes is `Tuning::at`'s, masked: a ladder rung.
        let effort = provider::effort_label(&selected.tuning.effort)
            .expect("Tuning::at yields only efforts the ladder names");
        Self {
            account: selected.account.clone(),
            label: selected.label.clone(),
            model: selected.model.clone(),
            effort: effort.to_string(),
        }
    }
}

/// Absent effort keeps the thinking-on default; explicit "auto" sends no reasoning option.
#[derive(serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Choice {
    pub(crate) account: String,
    pub(crate) model: String,
    pub(crate) effort: Option<String>,
}

/// `exarch::provider::oauth::LoginPhase`; the window words it.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "phase", rename_all = "snake_case")]
pub(crate) enum SignInStep {
    AwaitingBrowser {
        url: String,
    },
    AwaitingDevice {
        code: String,
        url: String,
        expires_in: String,
    },
    ExchangingCode,
}

impl From<exarch::provider::oauth::LoginPhase> for SignInStep {
    fn from(phase: exarch::provider::oauth::LoginPhase) -> Self {
        use exarch::provider::oauth::LoginPhase;
        match phase {
            LoginPhase::AwaitingBrowser { url } => Self::AwaitingBrowser { url },
            LoginPhase::AwaitingDevice {
                user_code,
                url,
                expires_in,
            } => Self::AwaitingDevice {
                code: user_code,
                url,
                expires_in,
            },
            LoginPhase::ExchangingCode => Self::ExchangingCode,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "kebab-case")]
pub(crate) enum SignInService {
    OpenaiChatgpt,
    OpenaiCodex,
    XaiGrok,
}

impl From<SignInService> for exarch::provider::identity::Login {
    fn from(service: SignInService) -> Self {
        match service {
            SignInService::OpenaiChatgpt => Self::Chatgpt,
            SignInService::OpenaiCodex => Self::Codex,
            SignInService::XaiGrok => Self::Grok,
        }
    }
}

impl From<exarch::provider::identity::Login> for SignInService {
    fn from(login: exarch::provider::identity::Login) -> Self {
        match login {
            exarch::provider::identity::Login::Chatgpt => Self::OpenaiChatgpt,
            exarch::provider::identity::Login::Codex => Self::OpenaiCodex,
            exarch::provider::identity::Login::Grok => Self::XaiGrok,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum SignInMethod {
    Browser,
    Device,
}

impl From<SignInMethod> for exarch::provider::oauth::Method {
    fn from(method: SignInMethod) -> Self {
        match method {
            SignInMethod::Browser => Self::Browser,
            SignInMethod::Device => Self::Device,
        }
    }
}

impl From<exarch::provider::oauth::Method> for SignInMethod {
    fn from(method: exarch::provider::oauth::Method) -> Self {
        match method {
            exarch::provider::oauth::Method::Browser => Self::Browser,
            exarch::provider::oauth::Method::Device => Self::Device,
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent product capabilities"
)]
pub(crate) struct ProductCapabilities {
    pub(crate) live_pages: bool,
    pub(crate) diff_review: bool,
    pub(crate) mid_session_model_switch: bool,
    pub(crate) runtime_choice: bool,
}

/// `exarch::policy::Profile` as the window spells it: declared here, never constructed.
#[derive(TS)]
#[ts(
    export,
    export_to = "../ui/js/bindings/",
    rename = "Base",
    type = r#""dangerous" | "reasonable" | "edit-only" | "read-only" | "minimal" | "confined""#
)]
pub(crate) enum ProfileId {}

/// A capability profile as the window offers it.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Profile {
    #[ts(as = "ProfileId")]
    pub(crate) id: PolicyProfile,
    pub(crate) label: &'static str,
    pub(crate) summary: &'static str,
    /// Whether it forces every shared folder read-only.
    pub(crate) read_only: bool,
}

impl From<PolicyProfile> for Profile {
    fn from(profile: PolicyProfile) -> Self {
        let (label, summary) = match profile {
            PolicyProfile::Reasonable => (
                "Reasonable",
                "Standard workspace capabilities with git, toolchains, and package caches \
                 confined to the workspace and scratch.",
            ),
            PolicyProfile::EditOnly => (
                "Edit Only",
                "Workspace edits permitted without spawning external tools outside bundled \
                 utilities.",
            ),
            PolicyProfile::ReadOnly => (
                "Read Only",
                "Inspection only; all workspace folders remain read-only.",
            ),
            PolicyProfile::Minimal => (
                "Minimal",
                "Tightly restricted workspace read/write and bare execution surface.",
            ),
            PolicyProfile::Confined => (
                "Confined",
                "Workspace-only access with outbound networking disabled.",
            ),
            PolicyProfile::Dangerous => (
                "Dangerous",
                "Ambient host authority without capability confinement.",
            ),
        };
        Self {
            id: profile,
            label,
            summary,
            read_only: profile.confines_writes(),
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct SignInServiceInfo {
    pub(crate) id: SignInService,
    pub(crate) label: String,
    pub(crate) methods: Vec<SignInMethod>,
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ProductBootstrap {
    pub(crate) product: String,
    pub(crate) name: String,
    pub(crate) tagline: String,
    pub(crate) default_runtime: RuntimeMode,
    /// The first is the default.
    pub(crate) profiles: Vec<Profile>,
    pub(crate) logins: Vec<SignInServiceInfo>,
    /// Why this computer cannot run the machine; `None` when it can.
    pub(crate) vm_unavailable: Option<String>,
    pub(crate) capabilities: ProductCapabilities,
}

/// Open records preserve readable payloads and a checked tag; Measure uses unknown to keep its tag.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "mark", rename_all = "snake_case")]
pub(crate) enum MarkDto {
    Text {
        #[ts(type = "Record<string, any>[]")]
        spans: Vec<Span>,
    },
    Measure(#[ts(type = "Record<string, unknown>")] Measure),
    Fields {
        #[ts(type = "Record<string, any>[]")]
        rows: Vec<Field>,
    },
    /// `added` and `removed` count every changed line, including those past the rows kept.
    Diff {
        path: String,
        #[ts(type = "Record<string, any>[]")]
        hunks: Vec<Hunk>,
        added: u32,
        removed: u32,
    },
    Raw {
        text: String,
    },
}

pub(crate) fn marks_dto(card: Card) -> Vec<MarkDto> {
    card.0
        .into_iter()
        .map(|mark| match mark {
            Mark::Text { spans } => MarkDto::Text { spans },
            Mark::Measure(m) => MarkDto::Measure(m),
            Mark::Fields { rows } => MarkDto::Fields { rows },
            Mark::Diff {
                path,
                diff:
                    Diff {
                        hunks,
                        added,
                        removed,
                    },
            } => MarkDto::Diff {
                path,
                hunks,
                added,
                removed,
            },
            Mark::Raw { bytes } => MarkDto::Raw {
                text: String::from_utf8_lossy(&bytes).into_owned(),
            },
        })
        .collect()
}

#[derive(Clone, Copy, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum Severity {
    Warn,
    Bad,
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ReadoutDto {
    pub(crate) headline: String,
    pub(crate) fields: Vec<RowDto>,
    pub(crate) hints: Vec<String>,
    pub(crate) severity: Severity,
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct RowDto {
    pub(crate) label: String,
    pub(crate) value: String,
}

impl ReadoutDto {
    pub(crate) fn new(r: Readout, severity: Severity) -> Self {
        Self {
            headline: r.headline,
            fields: r
                .fields
                .into_iter()
                .map(|f| RowDto {
                    label: f.label,
                    value: match f.datum {
                        Datum::Text(text) => text,
                        Datum::Seconds(secs) => clock::hms(secs),
                    },
                })
                .collect(),
            hints: r.remedies.into_iter().filter_map(hint).collect(),
            severity,
        }
    }
}

fn hint(remedy: Remedy) -> Option<String> {
    match remedy {
        Remedy::Reroute => Some("start again with a model that has a larger window"),
        Remedy::SignIn => Some("replace the key or sign in again under Accounts"),
        Remedy::RaiseMaxTokens => None,
    }
    .map(str::to_string)
}

#[derive(Clone, Copy, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum AgentStateDto {
    Ready,
    AwaitingModel,
    Evaluating,
    WaitingOnAgents,
}

impl From<AgentState> for AgentStateDto {
    fn from(state: AgentState) -> Self {
        match state {
            AgentState::Ready => Self::Ready,
            AgentState::AwaitingModel => Self::AwaitingModel,
            AgentState::Evaluating => Self::Evaluating,
            AgentState::WaitingOnAgents => Self::WaitingOnAgents,
        }
    }
}

/// What the window does before any agent exists to have a state.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Preparation {
    FinishingPrevious,
    /// The machine is booting; never said of a conversation on this computer.
    Booting,
    /// One chosen folder's opening walk; walks of several folders interleave.
    ReadingFolder {
        name: String,
        #[ts(type = "number")]
        files: u64,
    },
    /// The rest of a start.
    Readying,
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum DesktopEvent {
    /// What the user said, drawn where the trunk took it up; `turn` is the one a prompt opened.
    Human {
        text: String,
        #[ts(type = "number | null")]
        turn: Option<u64>,
    },
    /// Turn `turn` and every turn after it left the agent's context.
    Rewound {
        #[ts(type = "number")]
        turn: u64,
    },
    /// Recorded prose of the answer. It empties the page's copy of the unfinished answer, which
    /// the next `Open` says whole.
    Token {
        text: String,
    },
    /// The unfinished answer, after the tokens. The page's copy, empty at first and after each
    /// `Token`, keeps its first `keep` UTF-16 units and then has `text`.
    Open {
        keep: u32,
        text: String,
    },
    /// Closes the last markdown block without waiting for a following one.
    Boundary,
    /// The status bar holds this state until replaced.
    State {
        state: AgentStateDto,
    },
    /// Pre-agent progress; the next state or preparation replaces it.
    Preparing {
        stage: Preparation,
    },
    ToolCall {
        tool: String,
        cmd: String,
        summary: Option<String>,
    },
    HarnessCall {
        verb: String,
        subject: Option<String>,
        payload: String,
        failed: bool,
    },
    Card {
        marks: Vec<MarkDto>,
    },
    /// Process cards belong in the dial, never the transcript.
    ProcessCard {
        marks: Vec<MarkDto>,
    },
    /// Busy helpers counted by identity; emitted only when the count changes.
    Helpers {
        busy: u32,
    },
    HelperDone {
        name: String,
        ok: bool,
        elapsed_secs: f64,
    },
    Usage {
        input: u64,
        output: u64,
        /// What the turn cost; `None` on a plan, and where no price is known.
        dollars: Option<f64>,
    },
    StopReason {
        reason: String,
    },
    Warning {
        message: String,
    },
    Error {
        message: String,
    },
    ProviderError(ReadoutDto),
    /// Always Warn: the job survived and its partial reply stands.
    Stalled(ReadoutDto),
    /// Invalidates the cumulative account and explains the failure.
    Failure {
        message: String,
    },
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ConversationEvent {
    pub(crate) attempt: String,
    pub(crate) update: ConversationUpdate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct JobId(#[ts(type = "number")] u64);

impl From<exarch::record::JobId> for JobId {
    fn from(id: exarch::record::JobId) -> Self {
        Self(id.get())
    }
}

impl From<JobId> for exarch::record::JobId {
    fn from(id: JobId) -> Self {
        Self::from(id.0)
    }
}

#[derive(Clone, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) enum ConversationUpdate {
    Opening {
        opening: Opening,
    },
    ModelChanged {
        opening: Opening,
    },
    Events {
        events: Vec<DesktopEvent>,
    },
    JobBegan {
        job: JobId,
    },
    /// Words that are the composer's again, and why where nobody asked for it.
    Back {
        texts: Vec<String>,
        why: Option<String>,
    },
    /// The prompts still waiting, oldest first; replaces the previous snapshot.
    Queue {
        messages: Vec<String>,
    },
    /// Follows the `Folders` that carry the job's accounts.
    JobDone {
        job: JobId,
        stopped: bool,
    },
    /// Every folder this conversation has shared, in the order shared; replaces the last list.
    Folders {
        tenures: Vec<TenureDto>,
    },
    /// The outcome of the change the window numbered `request`, after the `Folders` it made;
    /// `None` for a folder the conversation began with, whose refusal ends the start.
    FolderChanged {
        request: Option<RequestId>,
        outcome: FolderOutcome,
    },
    Ended {
        /// Whether a failure event already explained the end.
        explained: bool,
    },
}

#[derive(Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct PickedFolder {
    /// Native path returned in a `ChosenFolder` unchanged, never shown.
    pub(crate) path: PathBuf,
    pub(crate) label: String,
}

/// A folder to share, and whether the assistant may change it.
#[derive(Clone, Debug, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ChosenFolder {
    /// As `PickedFolder` or `TenureDto` gave it.
    pub(crate) path: PathBuf,
    pub(crate) read_only: bool,
}

/// One sharing of a folder, from its addition to its withdrawal; never reused in a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct TenureId(#[ts(type = "number")] usize);

impl From<usize> for TenureId {
    fn from(index: usize) -> Self {
        Self(index)
    }
}

impl From<TenureId> for usize {
    fn from(id: TenureId) -> Self {
        id.0
    }
}

/// The largest integer a JavaScript number holds exactly.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// The window's number for one folder change, echoed with its outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct RequestId(#[ts(type = "number")] u64);

impl std::fmt::Display for RequestId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A number the window could not have held exactly would correlate with the wrong request.
impl<'de> serde::Deserialize<'de> for RequestId {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let id = u64::deserialize(input)?;
        if id <= MAX_SAFE_INTEGER {
            Ok(Self(id))
        } else {
            Err(serde::de::Error::custom(format!(
                "folder request number {id} is beyond 2^53 - 1, so the window cannot have held it \
                 exactly; number requests with safe integers"
            )))
        }
    }
}

/// What a human asked of the shared folders; the agent has no way to ask.
#[derive(Clone, Debug, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "change", rename_all = "snake_case")]
pub(crate) enum FolderChange {
    Add {
        folder: ChosenFolder,
    },
    Withdraw {
        tenure: TenureId,
        survivors: Survivors,
    },
}

/// What withdrawing a folder does to the commands the assistant left running.
#[derive(Clone, Copy, Debug, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum Survivors {
    /// Leave them running; if any may hold the folder, the outcome is `busy`.
    Spare,
    /// Stop every one of them, whether it holds the folder or not.
    Stop,
}

impl From<Survivors> for guest_abi::mounts::Survivors {
    fn from(survivors: Survivors) -> Self {
        match survivors {
            Survivors::Spare => Self::Spare,
            Survivors::Stop => Self::Stop,
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct TenureDto {
    pub(crate) id: TenureId,
    /// The folder's name to the assistant (e.g. `/work/<name>` in VM mode).
    pub(crate) name: String,
    /// The host folder as the user knows it.
    pub(crate) label: String,
    /// Returned in a `ChosenFolder` to start again with this folder, never shown.
    pub(crate) path: PathBuf,
    pub(crate) read_only: bool,
    /// `None` while shared.
    pub(crate) withdrawn: Option<Withdrawal>,
    /// The changes since sharing began; `None` for a read-only folder, or before its first walk.
    pub(crate) account: Option<FolderAccount>,
}

/// What a withdrawal proves; `say` never claims more.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "proof", rename_all = "snake_case")]
pub(crate) enum Withdrawal {
    /// Nothing in the runtime, the machine's own system included, can reach the folder.
    Revoked { say: String },
    /// No program in the machine holds the folder and the machine cannot reach it afresh; macOS
    /// gives no confirmation that the machine's own system has let go of it.
    Vacated { say: String },
    /// The folder is no longer listed as shared, but the session's profile still lets it read it.
    Reachable { say: String },
}

impl Withdrawal {
    /// `stopped` once the runtime is confirmed stopped, which completes any withdrawal.
    pub(crate) fn of(proof: Proof, name: &str, stopped: bool) -> Self {
        let gone = format!("\u{201c}{name}\u{201d} is no longer shared");
        match (proof, stopped) {
            (Proof::Vm(Withdrawn::Removed), _) => Self::Revoked {
                say: format!("{gone}: the machine can no longer reach it."),
            },
            (Proof::Host { readable: false }, _) => Self::Revoked {
                say: format!("{gone}: this session can no longer reach it."),
            },
            (Proof::Vm(Withdrawn::Vacated), true) => Self::Revoked {
                say: format!(
                    "{gone}, and the machine has since been confirmed stopped, so nothing in it \
                     can reach the folder."
                ),
            },
            (Proof::Host { readable: true }, true) => Self::Revoked {
                say: format!(
                    "{gone}, and this session has since been confirmed stopped, so nothing in it \
                     can reach the folder."
                ),
            },
            (Proof::Vm(Withdrawn::Vacated), false) => Self::Vacated {
                say: format!(
                    "{gone}: no program in the machine holds it, and the machine cannot reach it \
                     afresh. While the machine runs, macOS gives no confirmation that it has let \
                     go of the folder completely."
                ),
            },
            (Proof::Host { readable: true }, false) => Self::Reachable {
                say: format!(
                    "{gone}, but this session's capability profile still lets it read the \
                     folder, so it can still reach it."
                ),
            },
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "account", rename_all = "snake_case")]
pub(crate) enum FolderAccount {
    Kept {
        report: WindowReport,
    },
    /// The folder could not be walked: never an empty account.
    Unavailable {
        why: String,
    },
}

impl FolderAccount {
    pub(crate) fn of(walked: &Result<JobReport, String>) -> Self {
        match walked {
            Ok(report) => Self::Kept {
                report: WindowReport::of(report),
            },
            Err(why) => Self::Unavailable { why: why.clone() },
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(crate) enum FolderOutcome {
    Added {
        tenure: TenureId,
    },
    /// Its `TenureDto` says what the withdrawal proves.
    Withdrawn {
        tenure: TenureId,
    },
    /// Nothing changed.
    Refused {
        message: String,
    },
    /// Commands the assistant left running may hold the folder; nothing changed. Withdrawing
    /// again with `stop` stops every one of them, not only those named.
    Busy {
        tenure: TenureId,
        message: String,
    },
    /// The change could not be confirmed, so the machine was ended, and the conversation with it.
    Ended {
        /// Whether the machine was seen to stop.
        confirmed: bool,
        message: String,
    },
}

impl FolderOutcome {
    /// `survivors`, from the guest, lists the commands left running and what each holds.
    pub(crate) fn busy(
        tenure: TenureId,
        name: &str,
        survivors: &str,
        product: &Product,
        runtime: RuntimeMode,
    ) -> Self {
        let (noun, product_name) = (runtime.noun(), product.name);
        let message = format!(
            "\u{201c}{name}\u{201d} is in use, and any of the commands running in {noun} may hold it: {survivors}. To stop sharing it, {product_name} must stop every command running in {noun}, not only these. Nothing has changed, and nothing will until you confirm."
        );
        Self::Busy { tenure, message }
    }

    /// `adding` is the folder, as the user knows it, whose sharing ended the machine.
    pub(crate) fn ended(
        why: &str,
        stop: &StopEvidence,
        adding: Option<&str>,
        product: &Product,
        runtime: RuntimeMode,
    ) -> Self {
        let product_name = product.name;
        let adding =
            adding.map_or_default(|label| format!(", including `{label}`, which it was adding"));
        let noun = runtime.noun();
        let subject = runtime.subject();
        let message = match stop {
            StopEvidence::Confirmed => format!(
                "{product_name} could not confirm a change to the shared folders ({why}), so it \
                 stopped {noun}. {subject} is confirmed stopped: nothing in it can reach your \
                 folders{adding}. Start again to continue."
            ),
            StopEvidence::Unconfirmed { why: unseen } => format!(
                "{product_name} could not confirm a change to the shared folders ({why}), so it \
                 tried to stop {noun}, but could not confirm that it stopped ({unseen}). Until it \
                 has, treat every folder it shared as still within its reach{adding}. Quitting \
                 {product_name} ends {noun}."
            ),
        };
        Self::Ended {
            confirmed: matches!(stop, StopEvidence::Confirmed),
            message,
        }
    }

    /// Whether the conversation ends with this outcome.
    pub(crate) fn ends(&self) -> bool {
        matches!(self, Self::Ended { .. })
    }
}

/// Offsets are UTF-16 code units for JavaScript slicing, never lexer byte offsets.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct RalToken {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) class: String,
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(crate) enum SignInDone {
    /// The refreshed menu precedes completion; label is display-only.
    SignedIn {
        label: String,
        replaced: bool,
    },
    Failed {
        reason: String,
    },
}

#[derive(Clone, Copy, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChangeKind {
    Created,
    Modified,
    /// Timestamp-only evidence cannot prove changed contents.
    Touched,
    Deleted,
    Renamed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum OpenAs {
    Open,
    Reveal,
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ChangeFile {
    /// Relative current name, including after a rename; the window's row key.
    pub(crate) path: String,
    pub(crate) rename_from: Option<String>,
    pub(crate) kind: ChangeKind,
    /// Present only for a surviving plain file; the window sends its index and shown name.
    pub(crate) open: Option<OpenAs>,
    /// Under diff review, for a file before or after: its contents from sharing to now.
    pub(crate) diff: Option<FileDiff>,
}

/// A changed file's contents from when sharing began to now.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "diff", rename_all = "snake_case")]
pub(crate) enum FileDiff {
    /// No hunks when the text is unchanged; `added` and `removed` count every changed line,
    /// including those past the rows kept.
    Text {
        #[ts(type = "Record<string, any>[]")]
        hunks: Vec<Hunk>,
        added: u32,
        removed: u32,
    },
    Withheld {
        why: Undiffed,
    },
}

impl FileDiff {
    fn of(diff: &Result<Diff, Undiffed>) -> Self {
        match diff {
            Ok(diff) => Self::Text {
                hunks: diff.hunks.clone(),
                added: diff.added,
                removed: diff.removed,
            },
            Err(why) => Self::Withheld { why: *why },
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct WindowReport {
    pub(crate) files: Vec<ChangeFile>,
    pub(crate) unreadable: Vec<String>,
}

/// HTML is excluded: a browser runs scripts and can reach other host files.
const OPENABLE: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "md",
    "csv", "tsv", "json", "png", "jpg", "jpeg", "gif", "webp", "svg",
];

/// Judge the final extension; refuse colons on every host because Windows treats them as streams.
pub(crate) fn open_as(rel: &str) -> OpenAs {
    let openable = !basename(rel).contains(':')
        && extension(rel).is_some_and(|ext| OPENABLE.iter().any(|ok| ok.eq_ignore_ascii_case(ext)));
    if openable {
        OpenAs::Open
    } else {
        OpenAs::Reveal
    }
}

impl WindowReport {
    pub(crate) fn of(report: &JobReport) -> Self {
        let files = report
            .changes
            .iter()
            .map(|change| {
                let (kind, rename_from) = match change {
                    Change::Created { .. } => (ChangeKind::Created, None),
                    Change::Modified { .. } => (ChangeKind::Modified, None),
                    Change::Touched { .. } => (ChangeKind::Touched, None),
                    Change::Deleted { .. } => (ChangeKind::Deleted, None),
                    Change::Renamed { from, .. } => (ChangeKind::Renamed, Some(from.clone())),
                };
                let path = change.shown();
                ChangeFile {
                    open: change.leaves_file().then(|| open_as(path)),
                    diff: report.diffs.get(path).map(|(_, diff)| FileDiff::of(diff)),
                    path: path.to_owned(),
                    rename_from,
                    kind,
                }
            })
            .collect();

        Self {
            files,
            unreadable: report.unreadable.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_shows_where_its_file_now_is_and_opens_only_a_plain_one() {
        use crate::folder::manifest::EntryKind;

        let plain = EntryKind::File {
            size: 1,
            mtime_ns: 1,
            mode: 0o644,
        };
        let link = EntryKind::Link {
            target: "elsewhere".into(),
        };
        let path = || "at.pdf".into();
        let open = Some(OpenAs::Open);
        for (change, from, kind, opens) in [
            (
                Change::Created {
                    path: path(),
                    now: plain,
                },
                None,
                "created",
                open,
            ),
            (
                Change::Created {
                    path: path(),
                    now: link,
                },
                None,
                "created",
                None,
            ),
            (
                Change::Modified {
                    path: path(),
                    now: EntryKind::Folder,
                },
                None,
                "modified",
                None,
            ),
            (Change::Touched { path: path() }, None, "touched", open),
            (
                Change::Deleted {
                    path: path(),
                    folder: false,
                },
                None,
                "deleted",
                None,
            ),
            (
                Change::Renamed {
                    from: "old".into(),
                    to: path(),
                },
                Some("old"),
                "renamed",
                open,
            ),
        ] {
            let withheld = [("at.pdf".to_owned(), (None, Err(Undiffed::Binary)))];
            let report = JobReport {
                changes: vec![change],
                unreadable: Vec::new(),
                diffs: withheld.into(),
            };
            let file = &WindowReport::of(&report).files[0];
            assert_eq!((&*file.path, file.rename_from.as_deref()), ("at.pdf", from));
            assert_eq!(file.open, opens, "{kind}");
            let wire = serde_json::to_value(file).unwrap();
            assert_eq!(wire["kind"], kind);
            assert_eq!(wire["diff"]["why"], "binary");
        }
    }

    #[test]
    fn a_readout_renders_seconds_as_a_span_and_keeps_only_actionable_hints() {
        use exarch::record::fault::Field;

        let readout = Readout {
            headline: "error: rate limited".into(),
            fields: vec![
                Field {
                    label: "retry in".into(),
                    datum: Datum::Seconds(3725),
                },
                Field {
                    label: "model".into(),
                    datum: Datum::Text("m".into()),
                },
            ],
            remedies: vec![Remedy::Reroute, Remedy::RaiseMaxTokens, Remedy::SignIn],
        };
        let dto = serde_json::to_value(ReadoutDto::new(readout, Severity::Bad)).unwrap();
        assert_eq!(dto["fields"][0]["value"], clock::hms(3725));
        assert_eq!(dto["fields"][1]["value"], "m");
        assert_eq!(dto["hints"].as_array().map(Vec::len), Some(2));
        assert_eq!(dto["severity"], "bad");
    }

    /// The window reads a number exactly only below 2^53.
    #[test]
    fn a_request_number_the_window_cannot_hold_exactly_is_refused() {
        let largest: RequestId = serde_json::from_str("9007199254740991").unwrap();
        assert_eq!(serde_json::to_string(&largest).unwrap(), "9007199254740991");
        let refused = serde_json::from_str::<RequestId>("9007199254740992");
        let why = refused.unwrap_err().to_string();
        assert!(why.contains("9007199254740992"), "{why}");
        let job = JobId::from(exarch::record::JobId::from(u64::MAX));
        let json = serde_json::to_string(&job).unwrap();
        assert_eq!(json, u64::MAX.to_string());
        let decoded: JobId = serde_json::from_str(&json).unwrap();
        assert_eq!(exarch::record::JobId::from(decoded).get(), u64::MAX);
    }

    #[test]
    fn a_withdrawal_never_says_more_than_it_proves() {
        let say = |proof, stopped| match Withdrawal::of(proof, "Letters", stopped) {
            Withdrawal::Revoked { say } => ("revoked", say),
            Withdrawal::Vacated { say } => ("vacated", say),
            Withdrawal::Reachable { say } => ("reachable", say),
        };
        let (proved, vacated) = say(Proof::Vm(Withdrawn::Vacated), false);
        assert!(
            proved == "vacated"
                && vacated.contains("gives no confirmation")
                && !vacated.contains("ends"),
            "{vacated}"
        );
        assert_eq!(say(Proof::Vm(Withdrawn::Vacated), true).0, "revoked");
        assert_eq!(say(Proof::Vm(Withdrawn::Removed), false).0, "revoked");

        let (proved, gone) = say(Proof::Host { readable: false }, false);
        assert!(
            proved == "revoked" && gone.contains("this session can no longer reach it"),
            "{gone}"
        );
        let (proved, kept) = say(Proof::Host { readable: true }, false);
        assert!(
            proved == "reachable" && kept.contains("still lets it read the folder"),
            "{kept}"
        );
        assert_eq!(say(Proof::Host { readable: true }, true).0, "revoked");
    }

    #[test]
    fn a_profile_says_whether_it_forces_folders_read_only_and_the_window_names_every_profile() {
        let every = [
            PolicyProfile::Dangerous,
            PolicyProfile::Reasonable,
            PolicyProfile::EditOnly,
            PolicyProfile::ReadOnly,
            PolicyProfile::Minimal,
            PolicyProfile::Confined,
        ];
        let read_only: Vec<_> = (every.into_iter())
            .filter(|&profile| Profile::from(profile).read_only)
            .collect();
        assert_eq!(read_only, [PolicyProfile::ReadOnly]);
        let spelled: Vec<_> = every.iter().map(|b| format!("\"{b}\"")).collect();
        assert_eq!(
            <ProfileId as TS>::inline(&ts_rs::Config::default()),
            spelled.join(" | ")
        );
    }

    #[test]
    fn an_ending_says_whether_the_machine_was_seen_to_stop() {
        let ended = |stop| {
            let FolderOutcome::Ended { confirmed, message } = FolderOutcome::ended(
                "no answer",
                &stop,
                Some("/u/Letters"),
                &crate::test_fixture::OFFICE,
                RuntimeMode::Vm,
            ) else {
                panic!("an ending")
            };
            (confirmed, message)
        };
        let (confirmed, message) = ended(StopEvidence::Confirmed);
        assert!(
            confirmed && message.contains("confirmed stopped"),
            "{message}"
        );
        let (confirmed, message) = ended(StopEvidence::Unconfirmed {
            why: "no reply".into(),
        });
        assert!(!confirmed && message.contains("no reply") && message.contains("Quitting Synod"));
        assert!(
            message.contains("including `/u/Letters`, which it was adding"),
            "{message}"
        );
    }

    #[test]
    fn documents_open_and_everything_else_is_shown_in_its_folder() {
        for name in [
            "report.pdf",
            "notes/Minutes.DOCX",
            "a/b/chart.Png",
            "data.csv",
            "README.md",
            "diagram.svg",
        ] {
            assert_eq!(open_as(name), OpenAs::Open, "{name}");
        }
        for name in [
            "summary.bat",
            "Invoice.pdf.lnk",
            "report.url",
            "page.html",
            "page.HTM",
            "setup.exe",
            "script.ps1",
            "Makefile",
            "trailing.pdf.",
            "spaced.pdf ",
            "tool.exe:notes.txt",
            "sub.pdf/inner.cmd",
        ] {
            assert_eq!(open_as(name), OpenAs::Reveal, "{name}");
        }
    }
}
