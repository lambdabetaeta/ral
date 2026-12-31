//! A model's message as the log writes it: unlike `genai`'s own serde, its
//! own layers refuse a field they do not know.

use genai::ModelIden;
use genai::adapter::AdapterKind;
use genai::chat::{ChatMessage, ChatRole, ContentPart, CustomPart, MessageOptions};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: ChatRole,
    parts: Vec<Part>,
    options: Option<MessageOptions>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Part {
    Genai(ContentPart),
    Custom {
        model: Option<(AdapterKind, String)>,
        data: serde_json::Value,
    },
}

pub(super) fn serialize<S: Serializer>(message: &ChatMessage, s: S) -> Result<S::Ok, S::Error> {
    let part = |part: &ContentPart| {
        if let ContentPart::Custom(CustomPart { model_iden, data }) = part {
            Part::Custom {
                model: model_iden
                    .as_ref()
                    .map(|model| (model.adapter_kind, model.model_name.to_string())),
                data: data.clone(),
            }
        } else {
            Part::Genai(part.clone())
        }
    };
    Message {
        role: message.role.clone(),
        parts: message.content.iter().map(part).collect(),
        options: message.options.clone(),
    }
    .serialize(s)
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ChatMessage, D::Error> {
    let message = Message::deserialize(d)?;
    let part = |part| match part {
        Part::Genai(part) => part,
        Part::Custom { model, data } => ContentPart::Custom(CustomPart {
            model_iden: model.map(|(adapter, name)| ModelIden::new(adapter, name)),
            data,
        }),
    };
    Ok(ChatMessage {
        role: message.role,
        content: message
            .parts
            .into_iter()
            .map(part)
            .collect::<Vec<_>>()
            .into(),
        options: message.options,
    })
}

/// A message's thoughts, joined; `None` where they are blank.
pub(super) fn thoughts(message: &ChatMessage) -> Option<String> {
    let thoughts: Vec<_> = (message.content.iter())
        .filter_map(|part| {
            let ContentPart::ReasoningContent(text) = part else {
                return None;
            };
            (!text.trim().is_empty()).then_some(text.as_str())
        })
        .collect();
    (!thoughts.is_empty()).then(|| thoughts.join("\n\n"))
}

/// A message's prose, its text parts joined; `None` where it is blank.
#[must_use]
pub fn prose(message: &ChatMessage) -> Option<String> {
    let text: String = (message.content.iter())
        .filter_map(|part| {
            let ContentPart::Text(text) = part else {
                return None;
            };
            Some(text.as_str())
        })
        .collect();
    (!text.trim().is_empty()).then_some(text)
}
