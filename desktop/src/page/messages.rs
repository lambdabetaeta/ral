#![deny(clippy::wildcard_enum_match_arm)]

use exarch::card::{
    Diff, Effect, Field, FileDiff, Hunk, Mark, Measure, Role, Span, observation_spans,
};
use exarch::provider::accounts::{self, AccountRow};
use exarch::record::fault::Remedy;
use exarch::record::{
    AgentState, Brief, Event, FolderOutcome as Outcome, Picture, Proof, UserMessage,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use ts_rs::TS;

use crate::desktop_app::{DesktopApp, RuntimeMode, StartOptions};
use exarch::exarchates;
use exarch::policy::Profile as PolicyProfile;
use exarch::provider::{self, ModelSelection, UpstreamList};
use exarch::window::LiveExarchate;
use ral_core::path::{shown, shown_at_home};

#[derive(Serialize, Clone, Copy, PartialEq, Eq, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum CredentialSource {
    None,
    SignedIn,
    Keyless,
    Vault,
    /// Environment keys outrank saved keys.
    Environment,
}

impl From<accounts::CredentialSource> for CredentialSource {
    fn from(source: accounts::CredentialSource) -> Self {
        match source {
            accounts::CredentialSource::None => Self::None,
            accounts::CredentialSource::SignedIn => Self::SignedIn,
            accounts::CredentialSource::Keyless => Self::Keyless,
            accounts::CredentialSource::Vault => Self::Vault,
            accounts::CredentialSource::Environment => Self::Environment,
        }
    }
}

#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Account {
    /// Commands use this id; labels are display-only and need not be unique.
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) source: CredentialSource,
    /// At most the last four key characters.
    pub(crate) hint: Option<String>,
    pub(crate) shadowed: Option<String>,
    /// Says which variable's key is in force, when the environment's is.
    pub(crate) environment_note: Option<String>,
    /// The service a signed-in account signs in to.
    pub(crate) login: Option<SignInService>,
    pub(crate) endpoint: String,
    pub(crate) protocol: Option<String>,
    pub(crate) withdrawable: bool,
}

impl From<AccountRow> for Account {
    fn from(entry: AccountRow) -> Self {
        let environment_note = entry.environment_note();
        Self {
            id: entry.id,
            label: entry.label,
            source: entry.source.into(),
            hint: entry.hint,
            shadowed: entry.shadowed,
            environment_note,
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
    /// Why any store did not say what it holds, where it was just read.
    pub(crate) unread: Vec<String>,
}

/// Unknown model capabilities admit reasoning; gray out only on positive absence.
#[derive(Serialize, Clone, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ModelChoice {
    pub(crate) name: String,
    pub(crate) reasoning: bool,
    pub(crate) sees: bool,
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
    #[ts(as = "Option<Vec<String>>")]
    pub(crate) via: Option<UpstreamList>,
}

impl From<&ModelSelection> for Opening {
    fn from(selected: &ModelSelection) -> Self {
        // Every pick a window makes is `Tuning::at`'s, masked: a ladder rung.
        let effort = provider::effort_label(&selected.tuning.effort)
            .expect("Tuning::at yields only efforts the ladder names");
        Self {
            account: selected.account.clone(),
            label: selected.label.clone(),
            model: selected.model.clone(),
            effort: effort.to_string(),
            via: selected.via.clone(),
        }
    }
}

/// Absent effort keeps the thinking-on default; explicit "auto" sends no reasoning option.
#[derive(serde::Deserialize, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Choice {
    pub(crate) account: String,
    pub(crate) model: String,
    pub(crate) effort: Option<String>,
    /// The upstreams a saved choice names; no window offers to pick them.
    #[ts(as = "Option<Vec<String>>", optional = nullable)]
    pub(crate) via: Option<UpstreamList>,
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
    /// Whether a folder marked read-only is held so on the host.
    pub(crate) holds_read_only: bool,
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
                "Edits the shared folders and runs installed programs, sh, Python and curl \
                 among them, with network access; git and bash are refused.",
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
            holds_read_only: profile.holds_read_only(false),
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
    /// The first is the default.
    pub(crate) profiles: Vec<Profile>,
    pub(crate) logins: Vec<SignInServiceInfo>,
    /// Why this computer cannot run the machine; `None` when it can.
    pub(crate) vm_unavailable: Option<String>,
    pub(crate) capabilities: ProductCapabilities,
    /// The names of the places whose exarchates can be listed and opened.
    pub(crate) places: Vec<String>,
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

pub(crate) fn marks_dto(marks: impl IntoIterator<Item = Mark>) -> Vec<MarkDto> {
    marks
        .into_iter()
        .map(|mark| match mark {
            Mark::Text { spans } => MarkDto::Text { spans },
            Mark::Measure(m) => MarkDto::Measure(m),
            Mark::Fields { rows } => MarkDto::Fields { rows },
            Mark::Diff(FileDiff {
                path,
                diff:
                    Diff {
                        hunks,
                        added,
                        removed,
                    },
            }) => MarkDto::Diff {
                path,
                hunks,
                added,
                removed,
            },
            Mark::Raw { bytes } => MarkDto::Raw {
                text: String::from_utf8_lossy(&bytes.0).into_owned(),
            },
        })
        .collect()
}

fn hint(remedy: Remedy) -> Option<&'static str> {
    match remedy {
        Remedy::Reroute => Some("begin a new conversation with a model that has a larger window"),
        Remedy::SignIn => Some("replace the key or sign in again under Accounts"),
        Remedy::AskAgain => Some("once the service answers, send a message to go on"),
        Remedy::RaiseMaxTokens => None,
    }
}

#[derive(Clone, Copy, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum AgentStateDto {
    Ready,
    AwaitingModel,
    WaitingToRetry,
    Evaluating,
    WaitingOnAgents,
}

impl From<AgentState> for AgentStateDto {
    fn from(state: AgentState) -> Self {
        match state {
            AgentState::Ready => Self::Ready,
            AgentState::AwaitingModel => Self::AwaitingModel,
            AgentState::WaitingToRetry => Self::WaitingToRetry,
            AgentState::Evaluating => Self::Evaluating,
            AgentState::WaitingOnAgents => Self::WaitingOnAgents,
        }
    }
}

/// One block of the conversation, as `exarch::record::Blocks` has it. Steps in a row are one dial.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PageBlock {
    /// A person's words; `turn` is the one they opened.
    Prompt {
        text: String,
        #[ts(type = "number | null")]
        turn: Option<u64>,
    },
    /// It came with the words above it.
    Picture {
        #[ts(type = "import('../pictures.js').Picture")]
        picture: Picture,
    },
    Answer {
        text: String,
    },
    /// The first `keep` entries stand, and then come these.
    Step {
        #[ts(as = "u32")]
        keep: usize,
        entries: Vec<Entry>,
    },
    /// What a request cost, read at the foot of the step before it.
    Cost {
        text: String,
    },
    Card {
        marks: Vec<MarkDto>,
    },
    /// A file that the assistant gave, kept in the folder `run` of its exarchate.
    File {
        run: String,
        name: String,
    },
}

/// A line of a step: its head, and what is seen where the step is open or the entry `urgent`.
#[derive(Clone, Default, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Entry {
    #[ts(type = "Record<string, any>[]")]
    head: Vec<Span>,
    /// Of a call.
    script: Option<String>,
    beneath: Vec<MarkDto>,
    urgent: bool,
}

impl Entry {
    pub(crate) fn event(event: Event, urgent: bool) -> Self {
        let ink = event.head.first().map_or(Role::Muted, |verb| verb.role);
        let glyph = Span::new(ink, format!("{} ", event.sign.glyph()));
        let head = std::iter::once(glyph).chain(event.head).collect();
        let hint = event.remedy.and_then(hint).map(|hint| Mark::Text {
            spans: vec![Span::new(Role::Muted, format!("↳ {hint}"))],
        });
        Self {
            head,
            beneath: marks_dto(event.beneath.into_iter().chain(hint)),
            urgent,
            ..Self::default()
        }
    }

    pub(crate) fn call(intent: &str, script: &str, effects: &[Effect]) -> Self {
        let seen = effects.iter().map(|effect| Mark::Text {
            spans: observation_spans(effect),
        });
        Self {
            head: vec![Span::new(Role::Plain, intent)],
            script: Some(script.to_owned()),
            beneath: marks_dto(seen),
            ..Self::default()
        }
    }

    /// An effect that no call owns.
    pub(crate) fn effect(effect: &Effect) -> Self {
        Self {
            head: observation_spans(effect),
            ..Self::default()
        }
    }

    /// A step of this entry alone.
    pub(crate) fn alone(self) -> PageBlock {
        PageBlock::Step {
            keep: 0,
            entries: vec![self],
        }
    }
}

/// What no line of the log says, whole each time but for the unfinished answer.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct Live {
    pub(crate) state: AgentStateDto,
    /// The helpers at work.
    pub(crate) helpers: u32,
    /// Whether `text` goes on from what the page has of the unfinished answer.
    pub(crate) more: bool,
    pub(crate) text: String,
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
        /// The exarchate's folder, as `ConversationRow` names it; of one elsewhere, a path there.
        run: String,
    },
    ModelChanged {
        opening: Opening,
    },
    /// The first `keep` blocks stand and no other; then each of these goes to its place.
    Blocks {
        #[ts(as = "u32")]
        keep: usize,
        #[ts(as = "Vec<(u32, PageBlock)>")]
        blocks: Vec<(usize, PageBlock)>,
    },
    Live {
        now: Live,
    },
    /// Why the conversation ends.
    Failure {
        message: String,
    },
    JobBegan {
        job: JobId,
    },
    /// Messages that are the composer's again, and why where nobody asked for it.
    Back {
        #[ts(type = "import('../pictures.js').UserMessage[]")]
        messages: Vec<UserMessage>,
        why: Option<String>,
    },
    /// The prompts still waiting, oldest first; replaces the previous snapshot.
    Queue {
        messages: Vec<String>,
    },
    JobDone {
        job: JobId,
        stopped: bool,
    },
    /// Every folder this conversation has shared, in the order shared; replaces the last list.
    Folders {
        folders: Vec<SharedFolderDto>,
    },
    /// The outcome of the change the window numbered `request`, after the `Folders` it made;
    /// `None` for one that this window did not ask for: another window's, or a folder the
    /// conversation began with, whose refusal ends the start.
    FolderChanged {
        request: Option<FolderRequestId>,
        outcome: FolderOutcome,
    },
    /// Why there is no link to the place, or that there is one again.
    Link {
        away: Option<String>,
    },
    /// What the accounts of one elsewhere offer.
    Models {
        menu: ModelMenu,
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

/// One exarchate of the list.
#[derive(Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ConversationRow {
    /// Its folder, by which the commands name it.
    pub(crate) run: String,
    /// The whole of the first message.
    pub(crate) words: Option<String>,
    /// The names of the folders it began with.
    pub(crate) folders: Vec<String>,
    /// How many seconds ago it was last written to.
    #[ts(type = "number")]
    pub(crate) age: u64,
    pub(crate) open: bool,
    /// Why it cannot be opened.
    pub(crate) unfit: Option<String>,
    /// The options for reopening the conversation.
    pub(crate) options: StartOptions,
}

impl From<exarchates::Summary> for ConversationRow {
    fn from(entry: exarchates::Summary) -> Self {
        let folders = entry.folders.into_iter().flatten();
        let runtime = if entry.machine {
            RuntimeMode::Vm
        } else {
            RuntimeMode::Host
        };
        Self {
            run: entry.run,
            words: entry.words,
            folders: folders.map(|folder| folder.name).collect(),
            age: entry.used.elapsed().unwrap_or_default().as_secs(),
            open: entry.lives,
            unfit: entry.unfit,
            options: StartOptions {
                runtime,
                profile: entry.profile,
            },
        }
    }
}

/// One exarchate of a place's list.
#[derive(Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ElsewhereRow {
    /// Its name there.
    pub(crate) run: String,
    /// Empty where `unfit`.
    pub(crate) folder: String,
    pub(crate) model: Option<String>,
    pub(crate) works: bool,
    /// Why nothing is known of it.
    pub(crate) unfit: Option<String>,
}

impl From<LiveExarchate> for ElsewhereRow {
    fn from(exarchate: LiveExarchate) -> Self {
        let (folder, model, works, unfit) = match exarchate.told() {
            Ok((folder, model, works)) => (folder, model, works, None),
            Err(why) => ("", None, false, Some(why.to_owned())),
        };
        Self {
            folder: folder.to_owned(),
            model: model.map(str::to_owned),
            works,
            unfit,
            run: exarchate.name,
        }
    }
}

/// A folder to share, and whether the assistant may change it.
#[derive(Clone, Debug, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct ChosenFolder {
    /// As `PickedFolder` or `SharedFolderDto` gave it.
    pub(crate) path: String,
    pub(crate) read_only: bool,
}

/// One sharing of a folder, from its addition to its withdrawal; never reused in a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct SharedFolderId(#[ts(type = "number")] usize);

/// The largest integer a JavaScript number holds exactly.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// The window's number for one folder change, echoed with its outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct FolderRequestId(#[ts(type = "number")] u64);

/// A number the window could not have held exactly would correlate with the wrong request.
impl<'de> serde::Deserialize<'de> for FolderRequestId {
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

/// A human request to change the shared folders; agents cannot make these requests.
#[derive(Clone, Debug, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "change", rename_all = "snake_case")]
pub(crate) enum FolderChange {
    Add {
        folder: ChosenFolder,
    },
    Withdraw {
        folder: SharedFolderId,
        survivors: Survivors,
    },
}

impl FolderChange {
    /// The folder it is about, as `brief` knows the one to be taken back.
    pub(crate) fn folder<'a>(&'a self, brief: &'a Brief) -> Option<&'a str> {
        match self {
            Self::Add { folder } => Some(&folder.path),
            Self::Withdraw { folder, .. } => brief.folders.get(folder.0).map(|f| &*f.folder),
        }
    }
}

/// How a withdrawal handles the assistant's running commands.
#[derive(Clone, Copy, Debug, serde::Deserialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(rename_all = "snake_case")]
pub(crate) enum Survivors {
    /// Leave them running; if any may hold the folder, the outcome is `busy`.
    Spare,
    /// Stop every one of them, whether it holds the folder or not.
    Stop,
}

impl From<FolderChange> for exarch::record::FolderChange {
    fn from(change: FolderChange) -> Self {
        match change {
            FolderChange::Add { folder } => Self::Share {
                folder: folder.path,
                read_only: folder.read_only,
            },
            FolderChange::Withdraw { folder, survivors } => Self::Withdraw {
                folder: folder.0,
                survivors: match survivors {
                    Survivors::Spare => exarch::record::Survivors::Spare,
                    Survivors::Stop => exarch::record::Survivors::Stop,
                },
            },
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct SharedFolderDto {
    pub(crate) id: SharedFolderId,
    /// The folder's name to the assistant (e.g. `/work/<name>` in VM mode).
    pub(crate) name: String,
    /// The host folder as the user knows it.
    pub(crate) label: String,
    /// Tells whether two sharings are of one folder, never shown.
    pub(crate) path: String,
    pub(crate) read_only: bool,
    /// `None` while shared.
    pub(crate) withdrawn: Option<Withdrawal>,
}

/// A folder of this computer as the user knows it, the home by its name: a chip shows the last one.
pub(crate) fn folder_label(path: impl AsRef<Path>) -> String {
    let label = shown_at_home(&path);
    if label == "~" { shown(path) } else { label }
}

pub(crate) fn shared_folders(brief: &Brief, runtime: RuntimeMode) -> Vec<SharedFolderDto> {
    let stopped = matches!(&brief.outcome, Some(Outcome::Ended { unseen: None, .. }));
    (brief.folders.iter().enumerate())
        .map(|(at, folder)| SharedFolderDto {
            id: SharedFolderId(at),
            name: folder.name.clone(),
            label: folder_label(&folder.folder),
            path: folder.folder.clone(),
            read_only: folder.read_only,
            withdrawn: (folder.withdrawn)
                .map(|proof| Withdrawal::of(proof, &folder.name, runtime, stopped)),
        })
        .collect()
}

/// The evidence for a withdrawal and how it is displayed.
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
    fn of(proof: Proof, name: &str, runtime: RuntimeMode, stopped: bool) -> Self {
        let gone = format!("\u{201c}{name}\u{201d} is no longer shared");
        let noun = runtime.noun();
        match (proof, stopped) {
            (Proof::Gone, _) => Self::Revoked {
                say: format!("{gone}: {noun} can no longer reach it."),
            },
            (Proof::Vacated | Proof::Readable, true) => Self::Revoked {
                say: format!(
                    "{gone}, and {noun} has since been confirmed stopped, so nothing in it can \
                     reach the folder."
                ),
            },
            (Proof::Vacated, false) => Self::Vacated {
                say: format!(
                    "{gone}: no program in the machine holds it, and the machine cannot reach it \
                     afresh. While the machine runs, macOS gives no confirmation that it has let \
                     go of the folder completely."
                ),
            },
            (Proof::Readable, false) => Self::Reachable {
                say: format!(
                    "{gone}, but this session's capability profile still lets it read the \
                     folder or something in it, so it can still reach that."
                ),
            },
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(crate) enum FolderOutcome {
    Added {
        folder: SharedFolderId,
    },
    /// Its `SharedFolderDto` says what the withdrawal proves.
    Withdrawn {
        folder: SharedFolderId,
    },
    /// Nothing changed.
    Refused {
        message: String,
    },
    /// Commands the assistant left running may hold the folder; nothing changed. Withdrawing
    /// again with `stop` stops every one of them, not only those named.
    Busy {
        folder: SharedFolderId,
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
    pub(crate) fn of(
        outcome: &Outcome,
        brief: &Brief,
        desktop: &DesktopApp,
        runtime: RuntimeMode,
    ) -> Self {
        match outcome {
            Outcome::Shared(at) => Self::Added {
                folder: SharedFolderId(*at),
            },
            Outcome::Withdrawn(at) => Self::Withdrawn {
                folder: SharedFolderId(*at),
            },
            Outcome::Refused(why) => Self::Refused {
                message: why.clone(),
            },
            Outcome::Busy { folder, by } => {
                let name = brief.folders.get(*folder).map_or("", |folder| &folder.name);
                Self::busy(SharedFolderId(*folder), name, by, desktop, runtime)
            }
            Outcome::Ended {
                why,
                unseen,
                adding,
            } => Self::ended(why, unseen.as_deref(), adding.as_deref(), desktop, runtime),
        }
    }

    /// `survivors`, from the guest, lists the commands left running and what each holds.
    fn busy(
        folder: SharedFolderId,
        name: &str,
        survivors: &str,
        desktop: &DesktopApp,
        runtime: RuntimeMode,
    ) -> Self {
        let (noun, product_name) = (runtime.noun(), desktop.product.name);
        let message = format!(
            "\u{201c}{name}\u{201d} is in use, and any of the commands running in {noun} may hold it: {survivors}. To stop sharing it, {product_name} must stop every command running in {noun}, not only these. Nothing has changed, and nothing will until you confirm."
        );
        Self::Busy { folder, message }
    }

    fn ended(
        why: &str,
        unseen: Option<&str>,
        adding: Option<&str>,
        desktop: &DesktopApp,
        runtime: RuntimeMode,
    ) -> Self {
        let product_name = desktop.product.name;
        let adding =
            adding.map_or_default(|label| format!(", including `{label}`, which it was adding"));
        let noun = runtime.noun();
        let subject = runtime.subject();
        let message = match unseen {
            None => format!(
                "{product_name} could not confirm a change to the shared folders ({why}), so it \
                 stopped {noun}. {subject} is confirmed stopped: nothing in it can reach your \
                 folders{adding}. Open it again from the list, or begin a new one."
            ),
            Some(unseen) => format!(
                "{product_name} could not confirm a change to the shared folders ({why}), so it \
                 tried to stop {noun}, but could not confirm that it stopped ({unseen}). Until it \
                 has, treat every folder it shared as still within its reach{adding}. Ending this \
                 conversation ends {noun}."
            ),
        };
        Self::Ended {
            confirmed: unseen.is_none(),
            message,
        }
    }

    /// Whether the conversation ends with this outcome.
    pub(crate) fn ends(&self) -> bool {
        matches!(self, Self::Ended { .. })
    }
}

/// A slice of ral source, `class` naming how it is coloured, if it is.
#[derive(Clone, Serialize, TS)]
#[ts(export, export_to = "../ui/js/bindings/")]
pub(crate) struct RalToken {
    pub(crate) text: String,
    pub(crate) class: Option<&'static str>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_itself_keeps_its_name_in_a_label() {
        let home = PathBuf::from(ral_core::environ::EnvVars::new().home().unwrap());
        assert_eq!(folder_label(home.join("letters")), "~/letters");
        assert_eq!(folder_label(&home), shown(&home));
    }

    #[test]
    fn a_row_is_opened_with_what_it_had() {
        let folder = exarch::record::RecordedFolder {
            name: "letters".into(),
            folder: "/home/letters".into(),
            read_only: true,
            withdrawn: None,
        };
        let entry = exarchates::Summary {
            name: "a-run".into(),
            run: "/state/a-run".into(),
            machine: true,
            profile: Some(PolicyProfile::ReadOnly),
            words: Some("hello".into()),
            used: std::time::SystemTime::now() - std::time::Duration::from_secs(90),
            folders: Some(vec![folder]),
            lives: false,
            unfit: None,
        };
        let mut row = serde_json::to_value(ConversationRow::from(entry)).unwrap();
        assert!(row["age"].take().as_u64().unwrap() >= 90);
        let expected = serde_json::json!({
            "run": "/state/a-run", "words": "hello", "folders": ["letters"], "age": null,
            "open": false, "unfit": null,
            "options": {"runtime": "vm", "profile": "read-only"},
        });
        assert_eq!(row, expected);
        let options: StartOptions = serde_json::from_value(row["options"].take()).unwrap();
        assert_eq!(options.profile, Some(PolicyProfile::ReadOnly));
    }

    /// The page prints `exarch login <this>`.
    #[test]
    fn a_sign_in_service_is_sent_as_its_service_name() {
        for login in exarch::provider::identity::Login::ALL {
            let sent = serde_json::to_value(SignInService::from(login)).unwrap();
            assert_eq!(sent, login.service().name.as_str());
        }
    }

    /// The window reads a number exactly only below 2^53.
    #[test]
    fn a_request_number_the_window_cannot_hold_exactly_is_refused() {
        let largest: FolderRequestId = serde_json::from_str("9007199254740991").unwrap();
        assert_eq!(serde_json::to_string(&largest).unwrap(), "9007199254740991");
        let refused = serde_json::from_str::<FolderRequestId>("9007199254740992");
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
        let (vm, host) = (RuntimeMode::Vm, RuntimeMode::Host);
        let say = |proof, runtime, stopped| match Withdrawal::of(proof, "Letters", runtime, stopped)
        {
            Withdrawal::Revoked { say } => ("revoked", say),
            Withdrawal::Vacated { say } => ("vacated", say),
            Withdrawal::Reachable { say } => ("reachable", say),
        };
        let (proved, vacated) = say(Proof::Vacated, vm, false);
        assert!(
            proved == "vacated"
                && vacated.contains("gives no confirmation")
                && !vacated.contains("ends"),
            "{vacated}"
        );
        assert_eq!(say(Proof::Vacated, vm, true).0, "revoked");
        assert_eq!(say(Proof::Gone, vm, false).0, "revoked");

        let (proved, gone) = say(Proof::Gone, host, false);
        assert!(
            proved == "revoked" && gone.contains("this session can no longer reach it"),
            "{gone}"
        );
        let (proved, kept) = say(Proof::Readable, host, false);
        assert!(
            proved == "reachable"
                && kept.contains("still lets it read the folder or something in it"),
            "{kept}"
        );
        assert_eq!(say(Proof::Readable, host, true).0, "revoked");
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
        let ended = |unseen| {
            let FolderOutcome::Ended { confirmed, message } = FolderOutcome::ended(
                "no answer",
                unseen,
                Some("/u/Letters"),
                &crate::test_fixture::WORKSPACE,
                RuntimeMode::Vm,
            ) else {
                panic!("an ending")
            };
            (confirmed, message)
        };
        let (confirmed, message) = ended(None);
        assert!(
            confirmed && message.contains("confirmed stopped"),
            "{message}"
        );
        let (confirmed, message) = ended(Some("no reply"));
        assert!(!confirmed && message.contains("no reply") && message.contains("Ending this"));
        assert!(
            message.contains("including `/u/Letters`, which it was adding"),
            "{message}"
        );
    }
}
