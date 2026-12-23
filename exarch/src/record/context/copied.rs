//! Lines `exarch` copies over old turns when no gist of the agent's waits.

use super::tree::{Author, Node, Stretch, Tree, WIDEST};
use super::{Context, Kind, Span, opening_line};
use crate::record::NonEmpty;

/// A node a copied gist opens into, and its opening line.
struct Line {
    span: Span,
    line: String,
}

impl Context {
    /// The copied lines that leave no more than `keep` bytes beside them: gists
    /// over the oldest shown nodes, by twenties until one stands over all, and
    /// never over the newest turn. `None` when that would take nothing, or a
    /// lone gist. Call only while no gist waits.
    pub(crate) fn copied(&self, keep: usize) -> Option<NonEmpty<Stretch>> {
        let shown: Vec<_> = self.tree.shown().collect();
        let (newest, older) = shown.split_last()?;
        let mut spent = self.sent_bytes(*newest);
        let through = older.iter().rposition(|&node| {
            spent = spent.saturating_add(self.sent_bytes(node));
            spent > keep
        })?;
        let taken = &older[..=through];
        if matches!(taken, [Node::Gist(..)]) {
            return None;
        }
        NonEmpty::collect(self.tree.grouped(taken, 1))
    }
}

impl Tree {
    /// Copied gists over `nodes`, by twenties and level by level, until at
    /// most `most` things stand.
    pub(super) fn grouped(&self, nodes: &[Node<'_>], most: usize) -> Vec<Stretch> {
        let mut nodes: Vec<_> = nodes.iter().map(|&node| line(node)).collect();
        let mut list = Vec::new();
        loop {
            let alone = nodes.len() == 1;
            nodes = nodes
                .chunks(WIDEST)
                .map(|chunk| match chunk {
                    // A lone node passes up: a gist over it would replace its words.
                    [node] if !alone => Line {
                        span: node.span,
                        line: node.line.clone(),
                    },
                    _ => {
                        let gist = self.copy(chunk);
                        let line = Line {
                            span: gist.span,
                            line: opening_line(&gist.text),
                        };
                        list.push(gist);
                        line
                    }
                })
                .collect();
            if nodes.len() <= most {
                return list;
            }
        }
    }

    /// One gist over `chunk`: its newest prompt by a person, else by another,
    /// then the opening lines of the other nodes, oldest first.
    fn copy(&self, chunk: &[Line]) -> Stretch {
        let span = chunk[0].span.hull(chunk[chunk.len() - 1].span);
        let newest = |kind| {
            self.within(span)
                .filter(move |turn| turn.kind == kind)
                .last()
        };
        let prompt = newest(Kind::Person).or_else(|| newest(Kind::Message));
        let lines = chunk
            .iter()
            .filter(|node| prompt.is_none_or(|turn| node.span != Span::single(turn.id)))
            .map(|node| node.line.as_str());
        let text: Vec<_> = prompt
            .map(|turn| turn.opening.as_str())
            .into_iter()
            .chain(lines)
            .filter(|line| !line.is_empty())
            .collect();
        let text = text.join("\n");
        let by = Author::Copied;
        Stretch { span, text, by }
    }
}

fn line(node: Node<'_>) -> Line {
    let text = match node {
        Node::Turn(turn) => &turn.opening,
        Node::Gist(_, gist) => &gist.words().text,
    };
    Line {
        span: node.span(),
        line: opening_line(text),
    }
}
