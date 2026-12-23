//! Wire requests: the one place owned `genai` request values are made.
//!
//! In genai 0.7.3, Anthropic's `into_anthropic_request_parts` consumes
//! message cache controls by value. Its dedicated system field loses the
//! mark; an in-sequence system message preserves it. Explicit message marks
//! suppress request-level auto-placement.

use super::identity::HostedSearch;
use super::tools::Toolset;
use genai::adapter::AdapterKind;
use genai::chat::{
    CacheControl, ChatMessage, ChatRequest, ChatRole, MessageOptions, Tool, ToolConfig,
};

const REMINDER_OPEN: &str = "[EXARCH_REMINDER // Do not mention to user.] ";
const REMINDER_CLOSE: &str = " [/EXARCH_REMINDER]";

/// `message` as it is sent where it stands. A system message goes as a
/// bracketed user one, because genai lifts system messages to the top.
fn in_place(message: &ChatMessage) -> ChatMessage {
    if message.role != ChatRole::System {
        return message.clone();
    }
    let text = message.content.first_text().unwrap_or_default();
    ChatMessage::user(format!("{REMINDER_OPEN}{text}{REMINDER_CLOSE}"))
}

/// A wire request: one manufacture, one send.
pub(super) struct Sealed(ChatRequest); // deliberately not Clone

impl Sealed {
    pub(super) fn into_request(self) -> ChatRequest {
        self.0
    }
}

/// The one whole-history deep copy: the shared transcript → genai's owned
/// request. Call inside the attempt, so a retry re-manufactures and no
/// pre-made template is ever cloned.
///
/// Shapes the transcript for prompt caching. Breakpoints are
/// Anthropic-only: on `OpenAI` the same `CacheControl` selects the
/// metered explicit cache, which the `ChatGPT` plan route rejects
/// outright; a Claude behind `OpenRouter` is marked by the request's options,
/// and elsewhere the prompt-cache key carries the intent alone.
/// Marking the system prompt and the last two messages leaves two anchors
/// of different depths: the shallower is free (it writes the same
/// tokens), and it saves the rewrite whenever the next tail diverges
/// rather than extends — a retry, a fork, a fold.
pub(super) fn manufacture(
    adapter: AdapterKind,
    system: &str,
    transcript: &[ChatMessage],
    tools: &[Tool],
    mark: Option<&CacheControl>,
) -> Sealed {
    let mut owned: Vec<ChatMessage> = transcript.iter().map(in_place).collect();
    let mark = mark.filter(|_| adapter == AdapterKind::Anthropic);
    let mut request = if let Some(mark) = mark {
        for message in owned.iter_mut().rev().take(2) {
            message.options = Some(MessageOptions::from(mark.clone()));
        }
        let mut all = Vec::with_capacity(owned.len() + 1);
        all.push(
            ChatMessage::system(system.to_string())
                .with_options(MessageOptions::from(mark.clone())),
        );
        all.extend(owned);
        ChatRequest::new(all)
    } else {
        ChatRequest::new(owned).with_system(system)
    };
    request.tools = (!tools.is_empty()).then(|| tools.to_vec());
    Sealed(request)
}

/// The tools a request carries: the agent's own set, and the provider's
/// built-in web search under `search`.
///
/// Service policy grants search; the adapter whitelist only constrains its
/// encoding. Plain `OpenAI` would encode it as a function name.
pub(super) fn tool_defs(
    adapter: AdapterKind,
    hosted_search: HostedSearch,
    offered: Toolset,
    search: bool,
) -> Vec<Tool> {
    let mut tools: Vec<Tool> = offered.wire().collect();
    if search
        && matches!(
            adapter,
            AdapterKind::OpenAIResp | AdapterKind::Anthropic | AdapterKind::Gemini
        )
    {
        let search = match hosted_search {
            HostedSearch::None => return tools,
            HostedSearch::ExternalAccess if adapter == AdapterKind::OpenAIResp => {
                Tool::new_web_search().with_config(ToolConfig::Custom(
                    serde_json::json!({"external_web_access": true}),
                ))
            }
            HostedSearch::Native | HostedSearch::ExternalAccess => Tool::new_web_search(),
        };
        tools.push(search);
    }
    tools
}

/// What tells two requests' tools apart.
pub(super) fn digest(tools: &[Tool]) -> String {
    let bytes = serde_json::to_vec(tools).expect("a tool definition serialises");
    blake3::hash(&bytes).to_hex()[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Account, Login, scripted_service};
    use genai::chat::ToolName;

    #[test]
    fn anthropic_marks_the_system_prompt_and_the_last_two_messages() {
        for (messages, marks) in [
            (&["one", "two", "three"][..], &[true, false, true, true][..]),
            (&["one"], &[true, true]),
        ] {
            let transcript: Vec<_> = messages.iter().map(|m| ChatMessage::user(*m)).collect();
            let request = manufacture(
                AdapterKind::Anthropic,
                "SYS",
                &transcript,
                &[],
                Some(&CacheControl::Ephemeral),
            );
            let request = request.into_request();
            assert!(request.system.is_none());
            assert_eq!(request.messages[0].role, ChatRole::System);
            let marked = |message: &ChatMessage| {
                let options = message.options.as_ref()?;
                options.cache_control.clone()
            };
            let ephemeral = |mark: &bool| mark.then_some(CacheControl::Ephemeral);
            let expected: Vec<_> = marks.iter().map(ephemeral).collect();
            let marked: Vec<_> = request.messages.iter().map(marked).collect();
            assert_eq!(marked, expected);
        }
    }

    #[test]
    fn openai_gets_a_bare_system_prompt_and_no_breakpoints() {
        let transcript = vec![ChatMessage::user("hi")];
        let request = manufacture(
            AdapterKind::OpenAIResp,
            "SYS",
            &transcript,
            &[],
            Some(&CacheControl::Ephemeral),
        )
        .into_request();
        assert_eq!(request.system.as_deref(), Some("SYS"));
        assert!(request.messages[0].options.is_none());
    }

    #[test]
    fn a_system_message_is_sent_in_place_as_a_bracketed_user_one() {
        let transcript = [
            ChatMessage::user("one"),
            ChatMessage::system("notice"),
            ChatMessage::assistant("two"),
            ChatMessage::user("three"),
        ];
        let noticed = format!("{REMINDER_OPEN}notice{REMINDER_CLOSE}");
        let expected = [
            (ChatRole::User, "one"),
            (ChatRole::User, noticed.as_str()),
            (ChatRole::Assistant, "two"),
            (ChatRole::User, "three"),
        ];
        for adapter in [
            AdapterKind::Anthropic,
            AdapterKind::Gemini,
            AdapterKind::OpenAI,
            AdapterKind::OpenAIResp,
        ] {
            let request = manufacture(
                adapter,
                "SYS",
                &transcript,
                &[],
                Some(&CacheControl::Ephemeral),
            )
            .into_request();
            let anthropic = adapter == AdapterKind::Anthropic;
            let messages = &request.messages[usize::from(anthropic)..];
            assert_eq!(request.system.is_some(), !anthropic, "{adapter:?}");
            let sent: Vec<_> = (messages.iter())
                .map(|m| (m.role.clone(), m.content.first_text().unwrap()))
                .collect();
            assert_eq!(sent, expected, "{adapter:?}");
            let marked: Vec<_> = (messages.iter()).map(|m| m.options.is_some()).collect();
            assert_eq!(marked, [false, false, anthropic, anthropic], "{adapter:?}");
        }
    }

    #[test]
    fn manufacture_leaves_the_source_messages_untouched() {
        let transcript = vec![ChatMessage::user("one"), ChatMessage::user("two")];
        let _ = manufacture(
            AdapterKind::Anthropic,
            "SYS",
            &transcript,
            &[],
            Some(&CacheControl::Ephemeral),
        );
        assert!(transcript.iter().all(|message| message.options.is_none()));
    }

    #[test]
    fn hosted_search_follows_the_service_and_the_adapter() {
        use AdapterKind as A;
        enum Offer {
            Nothing,
            Search,
            External,
        }
        use Offer::{External, Nothing, Search};
        let named = |name| Account::built_in(name).service;
        for (service, adapter, offered) in [
            (named("openai"), A::OpenAIResp, Search),
            (named("openai"), A::OpenAI, Nothing),
            (named("anthropic"), A::Anthropic, Search),
            (named("gemini"), A::Gemini, Search),
            (Login::Chatgpt.service(), A::OpenAIResp, Search),
            (Login::Codex.service(), A::OpenAIResp, External),
            (Login::Codex.service(), A::Anthropic, Search),
            (Login::Codex.service(), A::Xai, Nothing),
            (Login::Grok.service(), A::Xai, Nothing),
            (named("openrouter"), A::OpenAIResp, Nothing),
            (named("opencode-zen"), A::Anthropic, Nothing),
            (named("opencode-go"), A::OpenAIResp, Nothing),
            (named("deepseek"), A::Anthropic, Nothing),
            (named("xai"), A::OpenAIResp, Nothing),
            (named("qwen"), A::OpenAIResp, Nothing),
            (Account::declared("local").service, A::Anthropic, Nothing),
            (scripted_service(), A::OpenAIResp, Nothing),
        ] {
            let tools =
                |search| tool_defs(adapter, service.hosted_search, Toolset::default(), search);
            let external = serde_json::json!({ "external_web_access": true });
            let expected = match offered {
                Nothing => vec![],
                Search => vec![(ToolName::WebSearch, None)],
                External => vec![(ToolName::WebSearch, Some(ToolConfig::Custom(external)))],
            };
            let found: Vec<_> = (tools(true).into_iter())
                .map(|tool| (tool.name, tool.config))
                .collect();
            assert_eq!(found, expected, "{:?} {adapter:?}", service.name);
            assert!(tools(false).is_empty());
        }
    }
}
