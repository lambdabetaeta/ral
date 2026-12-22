//! A model's message as the log writes it. `genai` writes the model name of a
//! custom part as an enum and reads it as a string.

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
