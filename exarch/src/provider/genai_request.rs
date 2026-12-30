//! The one place owned `genai` requests are built.
//!
//! In genai 0.7.7, Anthropic's `into_anthropic_request_parts` consumes
//! message cache controls by value. Its dedicated system field loses the
//! mark; an in-sequence system message preserves it. Explicit message marks
//! suppress request-level auto-placement.

use super::identity::HostedSearch;
use super::tools::Toolset;
use genai::adapter::AdapterKind;
use genai::chat::{
    CacheControl, ChatMessage, ChatRequest, ChatRole, MessageOptions, Tool, ToolConfig,
    WebSearchConfig,
};

const REMINDER_OPEN: &str = "[EXARCH_REMINDER // Do not mention to user.] ";
const REMINDER_CLOSE: &str = " [/EXARCH_REMINDER]";

/// `message` as it is sent where it stands. A system message goes as a
/// bracketed user one, because genai lifts system messages to the top.
fn in_place(message: ChatMessage) -> ChatMessage {
    if message.role != ChatRole::System {
        return message;
    }
    let text = message.content.first_text().unwrap_or_default();
    ChatMessage::user(format!("{REMINDER_OPEN}{text}{REMINDER_CLOSE}"))
}

/// The request that sends `messages`, marked for prompt caching.
///
/// Breakpoints are Anthropic-only: on `OpenAI` the same `CacheControl` selects
/// the metered explicit cache, which the `ChatGPT` plan route rejects; a Claude
/// behind `OpenRouter` is marked by the request's options, and elsewhere the
/// prompt-cache key carries the intent alone. Marked are the system prompt, the
/// last message, and the one before the newest reply (with no reply, before the
/// last): the last request ended there, so it is free, and the next begins with it
/// even if the newest turn goes.
pub(super) fn manufacture(
    adapter: AdapterKind,
    system: &str,
    messages: Vec<ChatMessage>,
    tools: &[Tool],
    mark: Option<&CacheControl>,
) -> ChatRequest {
    let mut owned: Vec<ChatMessage> = messages.into_iter().map(in_place).collect();
    let mark = mark.filter(|_| adapter == AdapterKind::Anthropic);
    let mut request = if let Some(mark) = mark {
        let last = owned.len().saturating_sub(1);
        let reply = owned.iter().rposition(|m| m.role == ChatRole::Assistant);
        for at in [reply.unwrap_or(last).saturating_sub(1), last] {
            if let Some(message) = owned.get_mut(at) {
                message.options = Some(MessageOptions::from(mark.clone()));
            }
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
    request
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
    let mut tools: Vec<Tool> = offered.tools().collect();
    if search
        && matches!(
            adapter,
            AdapterKind::OpenAIResp | AdapterKind::Anthropic | AdapterKind::Gemini
        )
    {
        let config = match hosted_search {
            HostedSearch::None => return tools,
            HostedSearch::ExternalAccess if adapter == AdapterKind::OpenAIResp => {
                ToolConfig::Custom(serde_json::json!({"external_web_access": true}))
            }
            // Without one genai sends Google `null`, which it reads as not given.
            HostedSearch::Native | HostedSearch::ExternalAccess => {
                ToolConfig::WebSearch(WebSearchConfig::default())
            }
        };
        tools.push(Tool::new_web_search().with_config(config));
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
    fn anthropic_marks_the_system_prompt_the_end_and_where_the_last_request_ended() {
        use ChatRole::{Assistant, Tool, User};
        for (roles, marks) in [
            (&[User, User, User][..], &[true, false, true, true][..]),
            (&[User], &[true, true]),
            (&[], &[true]),
            (&[User, Assistant, User], &[true, true, false, true]),
            // The results of two calls.
            (
                &[User, Assistant, Tool, Assistant, Tool, Tool],
                &[true, false, false, true, false, false, true],
            ),
        ] {
            let message = |role: &ChatRole| ChatMessage::new(role.clone(), "said");
            let transcript = roles.iter().map(message).collect();
            let request = manufacture(
                AdapterKind::Anthropic,
                "SYS",
                transcript,
                &[],
                Some(&CacheControl::Ephemeral),
            );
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
                transcript.to_vec(),
                &[],
                Some(&CacheControl::Ephemeral),
            );
            let anthropic = adapter == AdapterKind::Anthropic;
            let messages = &request.messages[usize::from(anthropic)..];
            assert_eq!(
                request.system.as_deref(),
                (!anthropic).then_some("SYS"),
                "{adapter:?}"
            );
            let sent: Vec<_> = (messages.iter())
                .map(|m| (m.role.clone(), m.content.first_text().unwrap()))
                .collect();
            assert_eq!(sent, expected, "{adapter:?}");
            let marked: Vec<_> = (messages.iter()).map(|m| m.options.is_some()).collect();
            assert_eq!(marked, [false, anthropic, false, anthropic], "{adapter:?}");
        }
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
                Search => vec![(
                    ToolName::WebSearch,
                    Some(ToolConfig::WebSearch(WebSearchConfig::default())),
                )],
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
