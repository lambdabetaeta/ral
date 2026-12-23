//! The pending posts as the owner and its user read them: human runs are one item.

use super::super::desk::Desk;
use super::super::post::Source;
use super::AgentAddress;
use crate::record::{Mail, NonEmpty, Post, PostId, Sender};

fn is_human(post: &Post) -> bool {
    matches!(post.sender, Sender::Human { .. })
}

/// The posts as items: a human run, which a preface opens, is one.
pub(super) fn grouped<'a>(
    posts: impl Iterator<Item = (PostId, &'a Post)>,
) -> impl Iterator<Item = NonEmpty<(PostId, &'a Post)>> {
    let mut posts = posts.peekable();
    std::iter::from_fn(move || {
        let first = posts.next()?;
        let mut rest = Vec::new();
        if is_human(first.1) {
            rest.extend(std::iter::from_fn(|| {
                posts.next_if(|(_, post)| matches!(post.sender, Sender::Human { preface: None }))
            }));
        }
        Some(NonEmpty { first, rest })
    })
}

/// The pending posts that no `Hand` holds.
pub(in crate::bus) fn waiting<'a>(
    mail: &'a Mail,
    desk: &'a Desk,
) -> impl Iterator<Item = (PostId, &'a Post)> {
    mail.pending().filter(|(id, _)| !desk.lent.contains(id))
}

/// The text of a run, as the agent reads it.
pub(crate) fn joined<'a>(run: impl Iterator<Item = &'a Post>) -> String {
    run.map(|post| post.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

impl AgentAddress {
    /// The queued human runs, and with `commands` the queued commands; without,
    /// the runs include those in hand, as `recall` withdraws them.
    pub(super) fn listed(&self, commands: bool) -> Vec<String> {
        self.inspect(|view| {
            if !view.is_live() {
                return Vec::new();
            }
            let runs: Vec<_> = match view.desk {
                Some(desk) if commands => grouped(waiting(view.mail(), desk)).collect(),
                None if commands => Vec::new(),
                _ => grouped(view.mail().pending()).collect(),
            };
            runs.into_iter()
                .filter_map(|run| match run.first.1.sender {
                    Sender::Human { .. } => Some(joined(run.iter().map(|&(_, post)| post))),
                    Sender::Command(_) if commands => Some(run.first.1.text.clone()),
                    _ => None,
                })
                .collect()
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
