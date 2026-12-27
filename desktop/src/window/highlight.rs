use crate::page::messages::RalToken;
use ral_core::syntax::highlight::{Class, classify};

/// Async keeps long classifications off the window event loop.
#[tauri::command(async)]
pub(crate) fn highlight_ral(src: String) -> Vec<RalToken> {
    classify(&src)
        .into_iter()
        .map(|(text, class)| RalToken {
            text: text.into(),
            class: class_name(class),
        })
        .collect()
}

fn class_name(class: Class) -> Option<&'static str> {
    match class {
        Class::Keyword => Some("keyword"),
        Class::String => Some("string"),
        Class::Tag => Some("tag"),
        Class::Variable => Some("variable"),
        Class::Punct => Some("punct"),
        Class::Plain => None,
    }
}
