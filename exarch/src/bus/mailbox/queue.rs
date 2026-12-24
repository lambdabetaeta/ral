//! The pending posts as the owner and its user read them.

use super::super::desk::Desk;
use super::super::post::Source;
use super::AgentAddress;
use crate::record::{Mail, Post, PostId, Sender, grouped, listed};

/// The pending posts that no `Hand` holds.
pub(in crate::bus) fn waiting<'a>(
    mail: &'a Mail,
    desk: &'a Desk,
) -> impl Iterator<Item = (PostId, &'a Post)> {
    mail.pending().filter(|(id, _)| !desk.lent.contains(id))
}

impl AgentAddress {
    /// The queued human runs, and with `commands` the queued commands; without,
    /// the runs include those in hand, as `recall` withdraws them.
    pub(super) fn listed(&self, commands: bool) -> Vec<String> {
        self.inspect(|view| {
            if !view.is_live() {
                return Vec::new();
            }
            match view.desk {
                Some(desk) if commands => listed(waiting(view.mail(), desk), true),
                None if commands => Vec::new(),
                _ => listed(view.mail().pending(), false),
            }
        })
        .unwrap_or_default()
    }

    /// Items pending per source; a human run is one.
    pub(crate) fn source_depths(&self) -> Vec<(Source, u64)> {
        self.inspect(|view| {
            let users = grouped(view.mail().pending())
                .filter(|run| matches!(run.first.1.sender, Sender::Human { .. } | Sender::Seed(_)))
                .count();
            let joins = view.desk.map_or(0, |desk| desk.joins.len());
            Source::ALL
                .into_iter()
                .map(|source| {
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
        .unwrap_or_else(|_| Source::ALL.into_iter().map(|source| (source, 0)).collect())
    }
}
