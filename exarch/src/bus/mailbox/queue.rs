//! The pending posts, as the owner takes and counts them.

use super::super::live_agent::LiveAgent;
use super::super::post::Source;
use super::AgentAddress;
use crate::record::{Mail, Post, PostId, Sender, grouped};
use strum::VariantArray as _;

/// The pending posts that the owner may be offered.
pub(in crate::bus) fn waiting<'a>(
    mail: &'a Mail,
    live: &'a LiveAgent,
) -> impl Iterator<Item = (PostId, &'a Post)> {
    mail.pending().filter(|(id, post)| {
        !live.offered_posts.contains(id)
            && !live.is_spared(&post.sender)
            && post.sender != Sender::Answer { done: false }
    })
}

impl AgentAddress {
    /// Items pending per source; a human run is one.
    pub(crate) fn source_depths(&self) -> Vec<(Source, u64)> {
        self.inspect(|view| {
            let users = grouped(view.mail().pending())
                .filter(|run| matches!(run.first.1.sender, Sender::Human | Sender::Seed(_)))
                .count();
            let joins = view.live_agent.map_or(0, |live| live.joins.len());
            Source::VARIANTS
                .iter()
                .map(|&source| {
                    let posts = || {
                        view.mail()
                            .pending()
                            .filter(|(_, post)| Source::of(&post.sender) == source)
                            .count()
                    };
                    let depth = match source {
                        Source::User => users,
                        Source::Agent => posts() + joins,
                        _ => posts(),
                    };
                    (source, u64::try_from(depth).unwrap_or(u64::MAX))
                })
                .collect()
        })
        .unwrap_or_else(|_| Source::VARIANTS.iter().map(|&source| (source, 0)).collect())
    }
}
