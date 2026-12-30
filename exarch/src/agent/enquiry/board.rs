//! The board family of the enquiries.

use crate::board::Topic;
use crate::enquiry::{BoardRequest, Of, Page};
use crate::failure::BoardFailure;
use crate::record::posting::Posting;
use crate::record::recover::instant;
use crate::record::{EnquiryAction, PostingId};
use ral_core::data::FOValue;
use ral_core::data::datum::{Datum, UnsignedInt, record_map};
use ral_core::error::Error;

use super::agents::Act;
use super::{Asker, failure, refuse};

/// As [`super::agents::answer`]: only a post is an act.
pub(crate) fn answer(by: Asker<'_>, asked: BoardRequest) -> (Result<FOValue, Error>, Option<Act>) {
    let find = |topic, before| {
        let found = (by.actor.run().board()).find(Some(by.actor.id()), &topic, before);
        found.map_err(|why| failure(&why.into()))
    };
    let answer = match asked {
        BoardRequest::Post(said) | BoardRequest::PostValue(said) => {
            let act = EnquiryAction::Post;
            return match by.actor.post(said, by.turn.is_some()) {
                Ok(post) => {
                    let answer =
                        record_map(vec![("id".into(), id(&post)), ("to".into(), to(&post))]);
                    (Ok(answer), Some((act, Some(post.id.to_string()), None)))
                }
                Err(why) => (Err(refuse(by.actor, act, None, failure(&why))), None),
            };
        }
        BoardRequest::Browse(browse) => {
            let topic = match browse.of {
                Of::All => Topic::All,
                Of::Mentions => Topic::Mentions(by.actor.id()),
                Of::Tag(theme) => Topic::Tag(theme),
            };
            let before = match browse.from {
                Page::Newest => None,
                Page::Before(id) => Some(PostingId(id.cast_unsigned())),
            };
            let row = |post: &Posting| {
                let opening = ("opening", post.opening().0.encode());
                record(post, [opening, ("value", post.value.is_some().encode())])
            };
            find(topic, before).map(|posts| Vec::from_iter(posts.iter().map(row)).encode())
        }
        BoardRequest::Read(UnsignedInt(id)) => {
            let whole = |post: &Posting| {
                let text = ("text", post.text.clone().encode());
                record(post, [text, ("value", post.value.clone().encode())])
            };
            find(Topic::Id(PostingId(id)), None).and_then(|posts| {
                let lost = || failure(&BoardFailure::NoPost(id).into());
                posts.first().map(whole).ok_or_else(lost)
            })
        }
    };
    (answer, None)
}

fn id(post: &Posting) -> FOValue {
    UnsignedInt(post.id.0).encode()
}

fn to(post: &Posting) -> FOValue {
    Vec::from_iter(post.mentions.keys().cloned()).encode()
}

/// `post` as a script reads it, with `more` of it.
fn record(post: &Posting, more: [(&str, FOValue); 2]) -> FOValue {
    let at = instant(post.at_ms).map_or_default(|at| at.to_string());
    let fields = [
        ("id", id(post)),
        ("by", post.name.clone().encode()),
        ("at", at.encode()),
        ("as", post.audience.encode()),
        ("to", to(post)),
        ("tags", Vec::from_iter(post.themes.iter().cloned()).encode()),
    ];
    let fields = fields.into_iter().chain(more);
    record_map(fields.map(|(name, field)| (name.into(), field)).collect())
}
