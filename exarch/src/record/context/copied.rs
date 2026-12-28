//! Lines `exarch` copies over old turns when no gist of the agent's waits.

use super::tree::{Author, Node, RecordedGist, Tree, WIDEST};
use super::{Context, Kind, Span, message_bytes, opening_line};
use crate::provider::Provider;
use crate::record::NonEmpty;

/// A node a copied gist opens into, and its opening line.
struct Line {
    span: Span,
    line: String,
}

impl Context {
    /// The copied lines that leave no more than `keep` bytes beside them, and no
    /// more than half: gists over the oldest nodes a fold would show, by twenties
    /// until one stands over all, and never over the newest turn. `None` when
    /// that would take nothing, or a lone gist, or not make the request to
    /// `provider` smaller than it is, and than the fold alone would.
    pub(crate) fn copied(
        &self,
        keep: usize,
        provider: &Provider,
    ) -> Option<NonEmpty<RecordedGist>> {
        let shown: Vec<_> = self.tree.shown_at(self.last).collect();
        let weights = shown.iter().map(|&node| self.folded_bytes(node, provider));
        let weights: Vec<usize> = weights.collect();
        let keep = keep.min(weights.iter().sum::<usize>() / 2);
        let (newest, older) = weights.split_last()?;
        let mut spent = *newest;
        let through = older.iter().rposition(|weight| {
            spent += weight;
            spent > keep
        })?;
        let taken = &shown[..=through];
        if matches!(taken, [Node::Gist(..)]) {
            return None;
        }
        let list = self.tree.grouped(taken, 1);
        let RecordedGist { span, text, by } = list.last()?;
        // It opens into no more than `WIDEST`, so it weighs no more than this.
        let copy = message_bytes(&[self.framed(*span, *by, WIDEST, text)]);
        let folded = self.bytes_folded(provider);
        let left = folded - weights[..=through].iter().sum::<usize>() + copy;
        let saves = left < folded.min(self.bytes_now(provider));
        NonEmpty::collect(list).filter(|_| saves)
    }
}

impl Tree {
    /// Copied gists over `nodes`, by twenties and level by level, until at
    /// most `most` things stand.
    pub(super) fn grouped(&self, nodes: &[Node<'_>], most: usize) -> Vec<RecordedGist> {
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
    fn copy(&self, chunk: &[Line]) -> RecordedGist {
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
        RecordedGist { span, text, by }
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
