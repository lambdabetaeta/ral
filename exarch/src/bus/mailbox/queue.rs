//! The pending posts as the owner and its user read them: human runs are one item.

use super::super::desk::Desk;
use super::super::post::Source;
use super::AgentAddress;
use crate::record::{Mail, NonEmpty, Post, PostId, Sender};

/// A preface opens a run.
enum Part<T> {
    Human { item: T, prefaced: bool },
    Post(T),
}

pub(super) enum Group<T> {
    Run(NonEmpty<T>),
    One(T),
}

impl Group<(PostId, &Post)> {
    pub(super) fn ids(self) -> Group<PostId> {
        match self {
            Self::Run(run) => Group::Run(run.map(|(id, _)| id)),
            Self::One((id, _)) => Group::One(id),
        }
    }
}

fn runs<T>(parts: impl Iterator<Item = Part<T>>) -> impl Iterator<Item = Group<T>> {
    let mut parts = parts.peekable();
    std::iter::from_fn(move || {
        let first = match parts.next()? {
            Part::Human { item, .. } => item,
            Part::Post(item) => return Some(Group::One(item)),
        };
        let mut rest = Vec::new();
        while let Some(Part::Human { item, .. }) = parts.next_if(|part| {
            matches!(
                part,
                Part::Human {
                    prefaced: false,
                    ..
                }
            )
        }) {
            rest.push(item);
        }
        Some(Group::Run(NonEmpty { first, rest }))
    })
}

fn part(item @ (_, post): (PostId, &Post)) -> Part<(PostId, &Post)> {
    if let Sender::Human { preface } = &post.sender {
        Part::Human {
            item,
            prefaced: preface.is_some(),
        }
    } else {
        Part::Post(item)
    }
}

/// Every pending post, in hand or waiting.
pub(super) fn pending(mail: &Mail) -> impl Iterator<Item = Group<(PostId, &Post)>> {
    grouped(mail.pending())
}

pub(super) fn grouped<'a>(
    posts: impl Iterator<Item = (PostId, &'a Post)>,
) -> impl Iterator<Item = Group<(PostId, &'a Post)>> {
    runs(posts.map(part))
}

/// The pending posts that no `Hand` holds.
pub(super) fn waiting<'a>(
    mail: &'a Mail,
    desk: &'a Desk,
) -> impl Iterator<Item = (PostId, &'a Post)> {
    mail.pending()
        .filter(|(id, _)| desk.payloads.contains_key(id))
}

pub(super) fn joined(run: &NonEmpty<(PostId, &Post)>) -> String {
    run.iter()
        .map(|(_, post)| post.text.as_str())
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
            let groups: Vec<_> = match view.desk {
                Some(desk) if commands => grouped(waiting(view.mail(), desk)).collect(),
                _ if commands => Vec::new(),
                _ => pending(view.mail()).collect(),
            };
            groups
                .into_iter()
                .filter_map(|group| match group {
                    Group::Run(run) => Some(joined(&run)),
                    Group::One((_, post)) => (commands
                        && matches!(post.sender, Sender::Command(_)))
                    .then(|| post.text.clone()),
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// Items pending per source; a human run is one.
    pub(crate) fn source_depths(&self) -> Vec<(Source, u64)> {
        self.inspect(|view| {
            let users = pending(view.mail())
                .filter(|group| match group {
                    Group::Run(_) => true,
                    Group::One((_, post)) => matches!(post.sender, Sender::Seed(_)),
                })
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
