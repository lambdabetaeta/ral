//! Provider, transport, and upstream routing failure facts.

use super::credential::{
    CredentialFailure, RefreshResponseBody, RefreshResponseDetail, RefreshServiceResponse,
};
use super::recording::RecordingFailure;
use ral_core::data::Bytes;
use ral_core::fact::{Count, IoCause, IoKind, Utf8Failure};
use ral_core::text::plural;
use ral_core::{label, record, variant};
use std::fmt::Write as _;
use strum::{IntoStaticStr, VariantArray};

/// Context is outermost first; no link contains an enclosing failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailure {
    pub context: Vec<ProviderContext>,
    pub leaf: ProviderLeaf,
}
record!(ProviderFailure {
    context: "context",
    leaf: "leaf"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProviderContext {
    Truncated,
}
label!(ProviderContext);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderLeaf {
    Unavailable(RecordingFailure),
    Cancelled(ProviderCancelSite),
    Transient {
        cause: RetryableProviderCause,
        attempts: Count,
    },
    Refused(ProviderRefusal),
    Api {
        model: String,
        cause: ServiceFailure,
    },
    Overflow {
        model: String,
        provider: Option<String>,
        sent: Option<Count>,
        limit: Option<Count>,
        listed: Option<Count>,
        cause: ServiceFailure,
    },
    OutputCap(String),
    Terminal(ServiceFailure),
    Credential(CredentialFailure),
}
variant!(ProviderLeaf {
    Unavailable(RecordingFailure): "unavailable",
    Cancelled(ProviderCancelSite): "cancelled",
    Transient { cause: "cause", attempts: "attempts" }: "transient",
    Refused(ProviderRefusal): "refused",
    Api { model: "model", cause: "cause" }: "api",
    Overflow {
        model: "model",
        provider: "provider",
        sent: "sent",
        limit: "limit",
        listed: "listed",
        cause: "cause",
    }: "overflow",
    OutputCap(String): "output-cap",
    Terminal(ServiceFailure): "terminal",
    Credential(CredentialFailure): "credential",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProviderCancelSite {
    BeforeRequest,
    MidStream,
    Backoff,
}
label!(ProviderCancelSite);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryableProviderCause {
    Service(ServiceFailure),
    StreamEndedWithoutEnd { service: String, model: String },
}
variant!(RetryableProviderCause {
    Service(ServiceFailure): "service",
    StreamEndedWithoutEnd { service: "service", model: "model" }: "stream-ended-without-end",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRefusal {
    pub limit: ProviderLimit,
    pub resets_at: Option<ProviderInstant>,
    pub received: ProviderInstant,
    pub cause: ProviderRefusalCause,
}
record!(ProviderRefusal {
    limit: "limit",
    resets_at: "resets-at",
    received: "received",
    cause: "cause"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProviderLimit {
    Rate,
    Allowance,
}
label!(ProviderLimit);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderRefusalCause {
    Service(ServiceFailure),
    Held { service: String, model: String },
}
variant!(ProviderRefusalCause {
    Service(ServiceFailure): "service",
    Held { service: "service", model: "model" }: "held",
});

/// Numeric meaning is seconds × `1_000_000_000` + `subsec_nanoseconds`, in i128.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInstant {
    pub seconds: i64,
    pub subsec_nanoseconds: i32,
}
record!(ProviderInstant {
    seconds: "seconds",
    subsec_nanoseconds: "subsec-nanoseconds"
});

/// Payloads are raw provider stop codes, never host prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderStop {
    Completed(String),
    MaxTokens(String),
    ToolCall(String),
    ContentFilter(String),
    StopSequence(String),
    Unclassified(String),
}
variant!(ProviderStop {
    Completed(String): "completed",
    MaxTokens(String): "max-tokens",
    ToolCall(String): "tool-call",
    ContentFilter(String): "content-filter",
    StopSequence(String): "stop-sequence",
    Unclassified(String): "unclassified",
});

/// Context is outermost first; the service owns the operation name and cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceFailure {
    pub service: String,
    pub operation: ServiceOperation,
    pub context: Vec<ServiceContext>,
    pub cause: Box<ServiceCause>,
}
record!(ServiceFailure {
    service: "service",
    operation: "operation",
    context: "context",
    cause: "cause"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ServiceOperation {
    Chat,
    BuildRefreshClient,
    RefreshRequest,
    RefreshResponse,
}
label!(ServiceOperation);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceContext {
    GenaiWebAdapterCall(ProviderAdapter),
    GenaiWebModelCall(ProviderModel),
    GenaiWebStream(ProviderModel),
    /// Only an unknown foreign `WebStream` wrapper with a further source.
    UnknownWebStreamSource(String),
}
variant!(ServiceContext {
    GenaiWebAdapterCall(ProviderAdapter): "genai-web-adapter-call",
    GenaiWebModelCall(ProviderModel): "genai-web-model-call",
    GenaiWebStream(ProviderModel): "genai-web-stream",
    UnknownWebStreamSource(String): "unknown-web-stream-source",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceCause {
    Genai(GenaiFailure),
    Webc(WebcFailure),
    Reqwest(ReqwestFailure),
    StreamTimeout(StreamTimeoutKind),
    Utf8(Utf8Failure),
    Io(IoCause),
    Url(ProviderUrlFailure),
    ValueExt(ValueExtFailure),
    Json(ForeignJsonFailure),
    /// Only an unknown terminal foreign `WebStream` source.
    UnknownWebStreamSource(String),
    RefreshResponse(RefreshServiceResponse),
}
variant!(ServiceCause {
    Genai(GenaiFailure): "genai",
    Webc(WebcFailure): "webc",
    Reqwest(ReqwestFailure): "reqwest",
    StreamTimeout(StreamTimeoutKind): "stream-timeout",
    Utf8(Utf8Failure): "utf8",
    Io(IoCause): "io",
    Url(ProviderUrlFailure): "url",
    ValueExt(ValueExtFailure): "value-ext",
    Json(ForeignJsonFailure): "json",
    UnknownWebStreamSource(String): "unknown-web-stream-source",
    RefreshResponse(RefreshServiceResponse): "refresh-response",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderModel {
    pub adapter: ProviderAdapter,
    pub name: String,
}
record!(ProviderModel {
    adapter: "adapter",
    name: "name"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ProviderMessageRole {
    System,
    User,
    Assistant,
    Tool,
}
label!(ProviderMessageRole);

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum StreamTimeoutKind {
    Headers,
    Read,
}
label!(StreamTimeoutKind);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenaiFailure {
    ChatReqHasNoMessages(ProviderModel),
    LastChatMessageIsNotUser {
        model: ProviderModel,
        actual_role: ProviderMessageRole,
    },
    MessageRoleNotSupported {
        model: ProviderModel,
        role: ProviderMessageRole,
    },
    MessageContentTypeNotSupported {
        model: ProviderModel,
        detail: String,
    },
    JsonModeWithoutInstruction,
    VerbosityParsing(String),
    ReasoningParsing(String),
    ServiceTierParsing(String),
    PromptCacheRetentionParsing(String),
    NoChatResponse(ProviderModel),
    InvalidJsonResponseElement(String),
    RequiresApiKey(ProviderModel),
    NoAuthResolver(ProviderModel),
    NoAuthData(ProviderModel),
    ModelMapperFailed {
        model: ProviderModel,
        cause: ResolverFailure,
    },
    /// Retains the foreign response and intrinsic cause, never the request payload.
    ChatResponseGeneration {
        model: ProviderModel,
        response_body: String,
        detail: String,
    },
    ChatResponse {
        model: ProviderModel,
        body: String,
    },
    StreamParse {
        model: ProviderModel,
        cause: ForeignJsonFailure,
    },
    HttpError {
        status: u32,
        canonical_reason: String,
        body: String,
        headers: Vec<ProviderResponseHeader>,
    },
    Resolver {
        model: ProviderModel,
        cause: ResolverFailure,
    },
    AdapterNotSupported {
        adapter: ProviderAdapter,
        feature: String,
    },
    CacheBreakpointNoEligibleContent {
        model: ProviderModel,
        scope: String,
    },
    AdapterKindMismatch {
        bound: ProviderAdapter,
        requested: ProviderAdapter,
        model: String,
    },
    /// The intrinsic genai diagnostic is verbatim, including endpoint text.
    Internal(String),
    ClientBuildFail(String),
    JsonValueExt(ValueExtFailure),
    SerdeJson(ForeignJsonFailure),
}
variant!(GenaiFailure {
    ChatReqHasNoMessages(ProviderModel): "chat-req-has-no-messages",
    LastChatMessageIsNotUser { model: "model", actual_role: "actual-role" }: "last-chat-message-is-not-user",
    MessageRoleNotSupported { model: "model", role: "role" }: "message-role-not-supported",
    MessageContentTypeNotSupported { model: "model", detail: "detail" }: "message-content-type-not-supported",
    JsonModeWithoutInstruction: "json-mode-without-instruction",
    VerbosityParsing(String): "verbosity-parsing",
    ReasoningParsing(String): "reasoning-parsing",
    ServiceTierParsing(String): "service-tier-parsing",
    PromptCacheRetentionParsing(String): "prompt-cache-retention-parsing",
    NoChatResponse(ProviderModel): "no-chat-response",
    InvalidJsonResponseElement(String): "invalid-json-response-element",
    RequiresApiKey(ProviderModel): "requires-api-key",
    NoAuthResolver(ProviderModel): "no-auth-resolver",
    NoAuthData(ProviderModel): "no-auth-data",
    ModelMapperFailed { model: "model", cause: "cause" }: "model-mapper-failed",
    ChatResponseGeneration { model: "model", response_body: "response-body", detail: "detail" }: "chat-response-generation",
    ChatResponse { model: "model", body: "body" }: "chat-response",
    StreamParse { model: "model", cause: "cause" }: "stream-parse",
    HttpError { status: "status", canonical_reason: "canonical-reason", body: "body", headers: "headers" }: "http-error",
    Resolver { model: "model", cause: "cause" }: "resolver",
    AdapterNotSupported { adapter: "adapter", feature: "feature" }: "adapter-not-supported",
    CacheBreakpointNoEligibleContent { model: "model", scope: "scope" }: "cache-breakpoint-no-eligible-content",
    AdapterKindMismatch { bound: "bound", requested: "requested", model: "model" }: "adapter-kind-mismatch",
    Internal(String): "internal",
    ClientBuildFail(String): "client-build-fail",
    JsonValueExt(ValueExtFailure): "json-value-ext",
    SerdeJson(ForeignJsonFailure): "serde-json",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderResponseHeader {
    pub name: String,
    pub value: Bytes,
}
record!(ProviderResponseHeader {
    name: "name",
    value: "value"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderAdapter {
    OpenAi,
    OpenAiResp,
    Gemini,
    GeminiIx,
    Anthropic,
    Fireworks,
    Together,
    Groq,
    Aihubmix,
    Kimi,
    Mimo,
    Moonshot,
    Nebius,
    Xai,
    DeepSeek,
    Mistral,
    Zai,
    BigModel,
    Aliyun,
    QwenCloud,
    Baidu,
    Cohere,
    Ollama,
    OllamaCloud,
    Omlx,
    Vertex,
    GithubCopilot,
    OpenCodeGo,
    BedrockApi,
    OpenRouter,
    AtlasCloud,
    Requesty,
    ApiRoute,
    Heabsy,
    Runcrate,
    CloudGpu,
    Cheapaimodel,
    MiniMax,
    Custom(u8),
}
variant!(ProviderAdapter {
    OpenAi: "open-ai",
    OpenAiResp: "open-ai-resp",
    Gemini: "gemini",
    GeminiIx: "gemini-ix",
    Anthropic: "anthropic",
    Fireworks: "fireworks",
    Together: "together",
    Groq: "groq",
    Aihubmix: "aihubmix",
    Kimi: "kimi",
    Mimo: "mimo",
    Moonshot: "moonshot",
    Nebius: "nebius",
    Xai: "xai",
    DeepSeek: "deep-seek",
    Mistral: "mistral",
    Zai: "zai",
    BigModel: "big-model",
    Aliyun: "aliyun",
    QwenCloud: "qwen-cloud",
    Baidu: "baidu",
    Cohere: "cohere",
    Ollama: "ollama",
    OllamaCloud: "ollama-cloud",
    Omlx: "omlx",
    Vertex: "vertex",
    GithubCopilot: "github-copilot",
    OpenCodeGo: "open-code-go",
    BedrockApi: "bedrock-api",
    OpenRouter: "open-router",
    AtlasCloud: "atlas-cloud",
    Requesty: "requesty",
    ApiRoute: "api-route",
    Heabsy: "heabsy",
    Runcrate: "runcrate",
    CloudGpu: "cloud-gpu",
    Cheapaimodel: "cheapaimodel",
    MiniMax: "mini-max",
    Custom(u8): "custom",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebcFailure {
    ResponseFailedNotJson {
        content_type: String,
        body: String,
    },
    ResponseFailedInvalidJson {
        body: String,
        detail: String,
    },
    ResponseFailedStatus {
        status: u32,
        body: String,
        headers: Vec<ProviderResponseHeader>,
    },
    JsonValueExt(ValueExtFailure),
}
variant!(WebcFailure {
    ResponseFailedNotJson { content_type: "content-type", body: "body" }: "response-failed-not-json",
    ResponseFailedInvalidJson { body: "body", detail: "detail" }: "response-failed-invalid-json",
    ResponseFailedStatus { status: "status", body: "body", headers: "headers" }: "response-failed-status",
    JsonValueExt(ValueExtFailure): "json-value-ext",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolverFailure {
    ApiKeyEnvNotFound(String),
    AuthDataNotSingleValue,
    /// Only the foreign resolver diagnostic, not a locally authored refusal.
    Custom(String),
}
variant!(ResolverFailure {
    ApiKeyEnvNotFound(String): "api-key-env-not-found",
    AuthDataNotSingleValue: "auth-data-not-single-value",
    Custom(String): "custom",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueExtFailure {
    /// Only the foreign value-ext diagnostic, not a local validator message.
    Custom(String),
    PropertyNotFound(String),
    PropertyValueNotOfType {
        name: String,
        required_library_type: String,
    },
    ValueNotOfType(String),
    SerdeJson(ForeignJsonFailure),
}
variant!(ValueExtFailure {
    Custom(String): "custom",
    PropertyNotFound(String): "property-not-found",
    PropertyValueNotOfType { name: "name", required_library_type: "required-library-type" }: "property-value-not-of-type",
    ValueNotOfType(String): "value-not-of-type",
    SerdeJson(ForeignJsonFailure): "serde-json",
});

/// Only genai/value-ext decoding diagnostics; local schemas use `JsonInputFailure`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignJsonFailure {
    pub category: ForeignJsonCategory,
    pub line: Count,
    pub column: Count,
    pub io_kind: Option<IoKind>,
    pub detail: String,
}
record!(ForeignJsonFailure {
    category: "category",
    line: "line",
    column: "column",
    io_kind: "io-kind",
    detail: "detail"
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "kebab-case")]
pub enum ForeignJsonCategory {
    Io,
    Syntax,
    Data,
    Eof,
}
label!(ForeignJsonCategory);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReqwestFailure {
    pub summary: ReqwestSummary,
    pub sources: Vec<ReqwestSource>,
}
record!(ReqwestFailure {
    summary: "summary",
    sources: "sources"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReqwestSummary {
    pub class: ReqwestClass,
    pub timeout: bool,
    pub connect: bool,
    pub dns: bool,
    pub url: Option<String>,
}
record!(ReqwestSummary {
    class: "class",
    timeout: "timeout",
    connect: "connect",
    dns: "dns",
    url: "url"
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReqwestClass {
    Builder,
    Redirect,
    Status(u32),
    Request,
    Body,
    Decode,
    Upgrade,
    Unclassified(String),
}
variant!(ReqwestClass {
    Builder: "builder",
    Redirect: "redirect",
    Status(u32): "status",
    Request: "request",
    Body: "body",
    Decode: "decode",
    Upgrade: "upgrade",
    Unclassified(String): "unclassified",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReqwestSource {
    Reqwest(ReqwestSummary),
    Io(IoCause),
    Json(ForeignJsonFailure),
    Url(ProviderUrlFailure),
    Utf8(Utf8Failure),
    /// Only an unknown object in the exposed reqwest source chain.
    Foreign(String),
}
variant!(ReqwestSource {
    Reqwest(ReqwestSummary): "reqwest",
    Io(IoCause): "io",
    Json(ForeignJsonFailure): "json",
    Url(ProviderUrlFailure): "url",
    Utf8(Utf8Failure): "utf8",
    Foreign(String): "foreign",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderUrlFailure {
    EmptyHost,
    Idna,
    InvalidPort,
    InvalidIpv4Address,
    InvalidIpv6Address,
    InvalidDomainCharacter,
    RelativeWithoutBase,
    RelativeWithCannotBeABaseBase,
    SetHostOnCannotBeABaseUrl,
    Overflow,
    Unclassified(String),
}
variant!(ProviderUrlFailure {
    EmptyHost: "empty-host",
    Idna: "idna",
    InvalidPort: "invalid-port",
    InvalidIpv4Address: "invalid-ipv4-address",
    InvalidIpv6Address: "invalid-ipv6-address",
    InvalidDomainCharacter: "invalid-domain-character",
    RelativeWithoutBase: "relative-without-base",
    RelativeWithCannotBeABaseBase: "relative-with-cannot-be-a-base-base",
    SetHostOnCannotBeABaseUrl: "set-host-on-cannot-be-a-base-url",
    Overflow: "overflow",
    Unclassified(String): "unclassified",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ViaFailure {
    Empty,
    EmptyTag,
    DuplicateTag(String),
}

impl ProviderFailure {
    pub(super) fn describe(&self) -> String {
        self.context
            .iter()
            .rev()
            .fold(self.leaf.describe(), |inner, context| match context {
                ProviderContext::Truncated => format!("reply truncated: {inner}"),
            })
    }

    pub(super) fn advice(&self) -> Vec<String> {
        match &self.leaf {
            ProviderLeaf::Credential(credential) => credential.advice(),
            ProviderLeaf::Unavailable(recording) => recording.advice(),
            ProviderLeaf::Cancelled(_)
            | ProviderLeaf::Transient { .. }
            | ProviderLeaf::Refused(_)
            | ProviderLeaf::Api { .. }
            | ProviderLeaf::Overflow { .. }
            | ProviderLeaf::OutputCap(_)
            | ProviderLeaf::Terminal(_) => Vec::new(),
        }
    }
}

impl ProviderLeaf {
    fn describe(&self) -> String {
        match self {
            Self::Unavailable(value) => format!("unavailable: {}", value.describe()),
            Self::Cancelled(value) => format!("cancelled: {}", value.describe()),
            Self::Transient { cause, attempts } => format!(
                "provider request failed after {}: {}",
                plural(attempts.to_u64(), "attempt"),
                cause.describe()
            ),
            Self::Refused(value) => value.describe(),
            Self::Api { model, cause } => {
                format!(
                    "API request for model {model:?} failed: {}",
                    cause.describe()
                )
            }
            Self::Overflow {
                model,
                provider,
                sent,
                limit,
                listed,
                cause,
            } => {
                let mut message = format!("context too long for model {model:?}");
                if let Some(provider) = provider {
                    let _ = write!(message, " on {provider:?}");
                }
                if let Some(sent) = sent {
                    let _ = write!(message, "; {sent} tokens sent");
                }
                if let Some(limit) = limit {
                    let _ = write!(message, "; {limit} tokens allowed");
                }
                if let Some(listed) = listed
                    && Some(*listed) != *limit
                {
                    let _ = write!(
                        message,
                        "; previously listed context window: {listed} tokens"
                    );
                }
                format!("{message}: {}", cause.describe())
            }
            Self::OutputCap(stop_reason) => {
                format!(
                    "output cap ({})",
                    ServiceFailure::response_summary(stop_reason)
                )
            }
            Self::Terminal(value) => value.describe(),
            Self::Credential(value) => value.describe(),
        }
    }
}

impl ProviderCancelSite {
    fn describe(self) -> String {
        <&str>::from(self).replace('-', " ")
    }
}

impl RetryableProviderCause {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Service(value) => value.describe(),
            Self::StreamEndedWithoutEnd { service, model } => format!(
                "service {service:?} ended the stream for model {model:?} without a completion event"
            ),
        }
    }
}

impl ProviderRefusal {
    fn describe(&self) -> String {
        let reset = self.resets_at.as_ref().map_or_else(
            || "no reset time was supplied".to_owned(),
            |at| {
                let nanos = |at: &ProviderInstant| {
                    i128::from(at.seconds) * 1_000_000_000 + i128::from(at.subsec_nanoseconds)
                };
                let wait = (nanos(at) - nanos(&self.received)).max(0);
                format!(
                    "retry after {}.{:09} seconds",
                    wait / 1_000_000_000,
                    wait % 1_000_000_000
                )
            },
        );
        format!(
            "{}; {reset}: {}",
            self.limit.describe(),
            self.cause.describe()
        )
    }
}

impl ProviderLimit {
    fn describe(self) -> &'static str {
        match self {
            Self::Rate => "rate limit reached",
            Self::Allowance => "usage allowance exhausted",
        }
    }
}

impl ProviderRefusalCause {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Service(value) => value.describe(),
            Self::Held { service, model } => format!(
                "request to service {service:?} for model {model:?} was not sent because of an earlier limit"
            ),
        }
    }
}

impl ProviderStop {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Completed(value) => {
                format!("completed: {}", ServiceFailure::response_summary(value))
            }
            Self::MaxTokens(value) => {
                format!("max tokens: {}", ServiceFailure::response_summary(value))
            }
            Self::ToolCall(value) => {
                format!("tool call: {}", ServiceFailure::response_summary(value))
            }
            Self::ContentFilter(value) => {
                format!(
                    "content filter: {}",
                    ServiceFailure::response_summary(value)
                )
            }
            Self::StopSequence(value) => {
                format!("stop sequence: {}", ServiceFailure::response_summary(value))
            }
            Self::Unclassified(value) => {
                format!("unclassified: {}", ServiceFailure::response_summary(value))
            }
        }
    }
}

impl ServiceFailure {
    pub(crate) fn describe(&self) -> String {
        let cause = self
            .context
            .iter()
            .rev()
            .fold(self.cause.describe(), |inner, context| {
                format!("{}: {inner}", context.describe())
            });
        format!(
            "service {:?} could not {}: {cause}",
            self.service,
            self.operation.describe()
        )
    }

    pub(crate) fn status(&self) -> Option<u32> {
        self.cause.status()
    }

    pub(crate) fn body(&self) -> Option<&str> {
        self.cause.body()
    }

    pub(crate) fn endpoint(&self) -> Option<&str> {
        match self.cause.as_ref() {
            ServiceCause::Reqwest(cause) => cause.summary.url.as_deref(),
            ServiceCause::RefreshResponse(response) => match &response.body {
                RefreshResponseBody::ReadFailed(cause) => cause.summary.url.as_deref(),
                RefreshResponseBody::Detail { .. } => None,
            },
            ServiceCause::Genai(_)
            | ServiceCause::Webc(_)
            | ServiceCause::StreamTimeout(_)
            | ServiceCause::Utf8(_)
            | ServiceCause::Io(_)
            | ServiceCause::Url(_)
            | ServiceCause::ValueExt(_)
            | ServiceCause::Json(_)
            | ServiceCause::UnknownWebStreamSource(_) => None,
        }
    }
}

impl ServiceOperation {
    fn describe(self) -> &'static str {
        match self {
            Self::Chat => "complete the chat request",
            Self::BuildRefreshClient => "build the credential refresh client",
            Self::RefreshRequest => "send the credential refresh request",
            Self::RefreshResponse => "read the credential refresh response",
        }
    }
}

impl ServiceContext {
    fn describe(&self) -> String {
        match self {
            Self::GenaiWebAdapterCall(value) => {
                format!("calling the {} adapter", value.describe())
            }
            Self::GenaiWebModelCall(value) => format!("calling {}", value.describe()),
            Self::GenaiWebStream(value) => format!("streaming from {}", value.describe()),
            Self::UnknownWebStreamSource(detail) => format!(
                "unknown web stream source: {}",
                ServiceFailure::response_summary(detail)
            ),
        }
    }
}

impl ServiceCause {
    fn describe(&self) -> String {
        match self {
            Self::Genai(value) => value.describe(),
            Self::Webc(value) => value.describe(),
            Self::Reqwest(value) => value.describe(),
            Self::StreamTimeout(value) => format!("timed out {}", value.describe()),
            Self::Utf8(value) => format!("the response is not UTF-8: {}", value.describe()),
            Self::Io(value) => value.describe(),
            Self::Url(value) => format!("invalid provider URL: {}", value.describe()),
            Self::ValueExt(value) => value.describe(),
            Self::Json(value) => format!("invalid provider JSON: {}", value.describe()),
            Self::UnknownWebStreamSource(detail) => format!(
                "unknown web stream source: {}",
                ServiceFailure::response_summary(detail)
            ),
            Self::RefreshResponse(value) => value.describe(),
        }
    }

    pub(crate) fn status(&self) -> Option<u32> {
        match self {
            Self::Genai(GenaiFailure::HttpError { status, .. })
            | Self::Webc(WebcFailure::ResponseFailedStatus { status, .. }) => Some(*status),
            Self::Reqwest(cause) => match cause.summary.class {
                ReqwestClass::Status(status) => Some(status),
                _ => None,
            },
            Self::RefreshResponse(response) => Some(response.status),
            Self::Genai(_)
            | Self::Webc(_)
            | Self::StreamTimeout(_)
            | Self::Utf8(_)
            | Self::Io(_)
            | Self::Url(_)
            | Self::ValueExt(_)
            | Self::Json(_)
            | Self::UnknownWebStreamSource(_) => None,
        }
    }

    fn body(&self) -> Option<&str> {
        match self {
            Self::Genai(cause) => match cause {
                GenaiFailure::ChatResponseGeneration { response_body, .. } => {
                    Some(response_body.as_str())
                }
                GenaiFailure::ChatResponse { body, .. } | GenaiFailure::HttpError { body, .. } => {
                    Some(body.as_str())
                }
                _ => None,
            },
            Self::Webc(cause) => match cause {
                WebcFailure::ResponseFailedNotJson { body, .. }
                | WebcFailure::ResponseFailedInvalidJson { body, .. }
                | WebcFailure::ResponseFailedStatus { body, .. } => Some(body.as_str()),
                WebcFailure::JsonValueExt(_) => None,
            },
            Self::RefreshResponse(response) => match &response.body {
                RefreshResponseBody::Detail { detail, .. } => match detail {
                    RefreshResponseDetail::Text { preview, .. } => Some(preview.as_str()),
                    RefreshResponseDetail::Html | RefreshResponseDetail::Empty => None,
                },
                RefreshResponseBody::ReadFailed(_) => None,
            },
            Self::Reqwest(_)
            | Self::StreamTimeout(_)
            | Self::Utf8(_)
            | Self::Io(_)
            | Self::Url(_)
            | Self::ValueExt(_)
            | Self::Json(_)
            | Self::UnknownWebStreamSource(_) => None,
        }
    }
}

impl ProviderModel {
    fn describe(&self) -> String {
        format!("{} model {:?}", self.adapter.describe(), self.name)
    }
}

impl ProviderMessageRole {
    pub(super) fn describe(self) -> &'static str {
        <&str>::from(self)
    }
}

impl StreamTimeoutKind {
    fn describe(self) -> &'static str {
        match self {
            Self::Headers => "waiting for response headers",
            Self::Read => "waiting for stream data",
        }
    }
}

impl GenaiFailure {
    fn describe(&self) -> String {
        match self {
            Self::ChatReqHasNoMessages(value) => {
                format!("the chat request for {} has no messages", value.describe())
            }
            Self::LastChatMessageIsNotUser { model, actual_role } => format!(
                "{} requires a final user message, but the final message has role {}",
                model.describe(),
                actual_role.describe()
            ),
            Self::MessageRoleNotSupported { model, role } => format!(
                "{} does not support the {} message role",
                model.describe(),
                role.describe()
            ),
            Self::MessageContentTypeNotSupported { model, detail } => {
                format!(
                    "{} does not support this message content: {detail}",
                    model.describe()
                )
            }
            Self::JsonModeWithoutInstruction => {
                "JSON response mode requires an instruction or prompt".to_owned()
            }
            Self::VerbosityParsing(actual) => {
                format!("invalid verbosity {actual:?}; expected low, medium, or high")
            }
            Self::ReasoningParsing(actual) => format!(
                "invalid reasoning setting {actual:?}; expected zero, none, low, medium, high, xhigh, max, minimal, or a token budget from 0 to 4294967295"
            ),
            Self::ServiceTierParsing(actual) => {
                format!("invalid service tier {actual:?}; expected flex, auto, or default")
            }
            Self::PromptCacheRetentionParsing(actual) => {
                format!("invalid prompt-cache retention {actual:?}")
            }
            Self::NoChatResponse(value) => {
                format!("{} returned no chat response", value.describe())
            }
            Self::InvalidJsonResponseElement(detail) => {
                format!("invalid JSON response element: {detail}")
            }
            Self::RequiresApiKey(value) => format!("{} requires an API key", value.describe()),
            Self::NoAuthResolver(value) => format!(
                "no authentication resolver is configured for {}",
                value.describe()
            ),
            Self::NoAuthData(value) => {
                format!(
                    "no authentication data is available for {}",
                    value.describe()
                )
            }
            Self::ModelMapperFailed { model, cause } => {
                format!("could not map {}: {}", model.describe(), cause.describe())
            }
            Self::ChatResponseGeneration {
                model,
                response_body,
                detail,
            } => format!(
                "could not generate a chat response for {}: {}; {}",
                model.describe(),
                ServiceFailure::response_summary(detail),
                ServiceFailure::response_detail(response_body)
            ),
            Self::ChatResponse { model, body } => format!(
                "{} returned an error: {}",
                model.describe(),
                ServiceFailure::response_detail(body)
            ),
            Self::StreamParse { model, cause } => format!(
                "could not parse the stream from {}: {}",
                model.describe(),
                cause.describe()
            ),
            Self::HttpError {
                status,
                canonical_reason: _,
                body,
                headers,
            } => describe_http_response(*status, body, headers),
            Self::Resolver { model, cause } => format!(
                "could not resolve authentication for {}: {}",
                model.describe(),
                cause.describe()
            ),
            Self::AdapterNotSupported { adapter, feature } => {
                format!(
                    "the {} adapter does not support {feature:?}",
                    adapter.describe()
                )
            }
            Self::CacheBreakpointNoEligibleContent { model, scope } => format!(
                "{} has no eligible content for a cache breakpoint in {scope:?}",
                model.describe()
            ),
            Self::AdapterKindMismatch {
                bound,
                requested,
                model,
            } => format!(
                "the client is bound to {}, but model {model:?} resolved to {}; remove the model's adapter namespace or use a client without a fixed adapter",
                bound.describe(),
                requested.describe()
            ),
            Self::Internal(detail) => format!("provider library failed: {detail}"),
            Self::ClientBuildFail(detail) => {
                format!("could not build the provider client: {detail}")
            }
            Self::JsonValueExt(value) => value.describe(),
            Self::SerdeJson(value) => format!("invalid JSON: {}", value.describe()),
        }
    }
}

impl ProviderResponseHeader {
    fn describe(&self) -> String {
        let bytes: String = self
            .value
            .as_slice()
            .iter()
            .flat_map(|byte| std::ascii::escape_default(*byte))
            .map(char::from)
            .collect();
        format!("{}: \"{bytes}\"", self.name.escape_debug())
    }
}

impl ProviderAdapter {
    fn describe(&self) -> String {
        match self {
            Self::OpenAi => "open ai".to_owned(),
            Self::OpenAiResp => "open ai resp".to_owned(),
            Self::Gemini => "gemini".to_owned(),
            Self::GeminiIx => "gemini ix".to_owned(),
            Self::Anthropic => "anthropic".to_owned(),
            Self::Fireworks => "fireworks".to_owned(),
            Self::Together => "together".to_owned(),
            Self::Groq => "groq".to_owned(),
            Self::Aihubmix => "aihubmix".to_owned(),
            Self::Kimi => "kimi".to_owned(),
            Self::Mimo => "mimo".to_owned(),
            Self::Moonshot => "moonshot".to_owned(),
            Self::Nebius => "nebius".to_owned(),
            Self::Xai => "xai".to_owned(),
            Self::DeepSeek => "deep seek".to_owned(),
            Self::Mistral => "mistral".to_owned(),
            Self::Zai => "zai".to_owned(),
            Self::BigModel => "big model".to_owned(),
            Self::Aliyun => "aliyun".to_owned(),
            Self::QwenCloud => "qwen cloud".to_owned(),
            Self::Baidu => "baidu".to_owned(),
            Self::Cohere => "cohere".to_owned(),
            Self::Ollama => "ollama".to_owned(),
            Self::OllamaCloud => "ollama cloud".to_owned(),
            Self::Omlx => "omlx".to_owned(),
            Self::Vertex => "vertex".to_owned(),
            Self::GithubCopilot => "github copilot".to_owned(),
            Self::OpenCodeGo => "open code go".to_owned(),
            Self::BedrockApi => "bedrock api".to_owned(),
            Self::OpenRouter => "open router".to_owned(),
            Self::AtlasCloud => "atlas cloud".to_owned(),
            Self::Requesty => "requesty".to_owned(),
            Self::ApiRoute => "api route".to_owned(),
            Self::Heabsy => "heabsy".to_owned(),
            Self::Runcrate => "runcrate".to_owned(),
            Self::CloudGpu => "cloud gpu".to_owned(),
            Self::Cheapaimodel => "cheapaimodel".to_owned(),
            Self::MiniMax => "mini max".to_owned(),
            Self::Custom(value) => format!("custom: {value}"),
        }
    }
}

impl WebcFailure {
    fn describe(&self) -> String {
        match self {
            Self::ResponseFailedNotJson { content_type, body } => format!(
                "expected a JSON response, got content type {content_type:?}: {}",
                ServiceFailure::response_detail(body)
            ),
            Self::ResponseFailedInvalidJson { body, detail } => format!(
                "the response is not valid JSON: {}; {}",
                ServiceFailure::response_summary(detail),
                ServiceFailure::response_detail(body)
            ),
            Self::ResponseFailedStatus {
                status,
                body,
                headers,
            } => describe_http_response(*status, body, headers),
            Self::JsonValueExt(value) => value.describe(),
        }
    }
}

fn describe_http_response(status: u32, body: &str, headers: &[ProviderResponseHeader]) -> String {
    let headers = if headers.is_empty() {
        String::new()
    } else {
        format!(
            "; response headers: {}",
            headers
                .iter()
                .map(ProviderResponseHeader::describe)
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    format!(
        "HTTP {status}: {}{headers}",
        ServiceFailure::response_detail(body)
    )
}

impl ResolverFailure {
    fn describe(&self) -> String {
        match self {
            Self::ApiKeyEnvNotFound(env_name) => {
                format!("API key environment variable {env_name:?} is not set")
            }
            Self::AuthDataNotSingleValue => "authentication data must be a single value".to_owned(),
            Self::Custom(detail) => detail.clone(),
        }
    }
}

impl ValueExtFailure {
    fn describe(&self) -> String {
        match self {
            Self::Custom(detail) => detail.clone(),
            Self::PropertyNotFound(name) => format!("JSON property {name:?} was not found"),
            Self::PropertyValueNotOfType {
                name,
                required_library_type,
            } => format!("JSON property {name:?} must be {required_library_type}"),
            Self::ValueNotOfType(required_library_type) => {
                format!("JSON value must be {required_library_type}")
            }
            Self::SerdeJson(value) => format!("invalid JSON: {}", value.describe()),
        }
    }
}

impl ForeignJsonFailure {
    fn describe(&self) -> String {
        self.detail.clone()
    }
}

impl ReqwestFailure {
    pub(super) fn describe(&self) -> String {
        std::iter::once(self.summary.describe())
            .chain(self.sources.iter().map(ReqwestSource::describe))
            .collect::<Vec<_>>()
            .join(": ")
    }
}

impl ReqwestSummary {
    fn describe(&self) -> String {
        let url = self
            .url
            .as_ref()
            .map_or_else(String::new, |url| format!(" for {url:?}"));
        let observations = [
            (self.timeout, "timed out"),
            (self.connect, "connection failed"),
            (self.dns, "DNS lookup failed"),
        ]
        .into_iter()
        .filter_map(|(present, text)| present.then_some(text))
        .collect::<Vec<_>>();
        let detail = if observations.is_empty() {
            String::new()
        } else {
            format!(" ({})", observations.join(", "))
        };
        format!("{}{url}{detail}", self.class.describe())
    }
}

impl ReqwestClass {
    fn describe(&self) -> String {
        match self {
            Self::Builder => "could not build the HTTP request".to_owned(),
            Self::Redirect => "HTTP redirect failed".to_owned(),
            Self::Status(value) => format!("HTTP request failed with status {value}"),
            Self::Request => "HTTP request failed".to_owned(),
            Self::Body => "could not read the HTTP body".to_owned(),
            Self::Decode => "could not decode the HTTP response".to_owned(),
            Self::Upgrade => "HTTP connection upgrade failed".to_owned(),
            Self::Unclassified(detail) => format!("unclassified: {detail}"),
        }
    }
}

impl ReqwestSource {
    fn describe(&self) -> String {
        match self {
            Self::Reqwest(value) => value.describe(),
            Self::Io(value) => value.describe(),
            Self::Json(value) => format!("invalid JSON: {}", value.describe()),
            Self::Url(value) => value.describe(),
            Self::Utf8(value) => value.describe(),
            Self::Foreign(detail) => detail.clone(),
        }
    }
}

impl ProviderUrlFailure {
    fn describe(&self) -> String {
        match self {
            Self::EmptyHost => "URL host is empty".to_owned(),
            Self::Idna => "invalid international domain name".to_owned(),
            Self::InvalidPort => "invalid URL port: expected an integer from 0 to 65535".to_owned(),
            Self::InvalidIpv4Address => "invalid IPv4 address".to_owned(),
            Self::InvalidIpv6Address => "invalid IPv6 address".to_owned(),
            Self::InvalidDomainCharacter => "URL domain contains an invalid character".to_owned(),
            Self::RelativeWithoutBase => "a relative URL requires a base URL".to_owned(),
            Self::RelativeWithCannotBeABaseBase => {
                "cannot resolve a relative URL against this base".to_owned()
            }
            Self::SetHostOnCannotBeABaseUrl => {
                "cannot set a host on a URL that cannot be a base".to_owned()
            }
            Self::Overflow => "URLs larger than 4 GB are not supported".to_owned(),
            Self::Unclassified(detail) => format!("unclassified: {detail}"),
        }
    }
}

impl ViaFailure {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Empty => "a via names at least one upstream".into(),
            Self::EmptyTag => "an upstream tag is empty".into(),
            Self::DuplicateTag(tag) => format!("upstream {tag:?} is given twice"),
        }
    }
}
