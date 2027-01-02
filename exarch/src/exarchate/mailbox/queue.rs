//! The pending posts, as the owner takes them.

use super::super::live_agent::LiveAgent;
use crate::record::{Mail, Post, PostId, Sender};

/// The pending posts that the owner may be offered: of a dismissed agent, none.
pub(in crate::exarchate) fn waiting<'a>(
    mail: &'a Mail,
    live: &'a LiveAgent,
) -> impl Iterator<Item = (PostId, &'a Post)> {
    mail.pending().filter(|(id, post)| {
        !mail.is_dismissed()
            && !live.offered_posts.contains(id)
            && !live.is_spared(&post.sender)
            && post.sender != Sender::Answer { done: false }
    })
}
