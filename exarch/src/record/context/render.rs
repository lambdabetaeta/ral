//! The provider-facing projection: the shown nodes as an owned message list,
//! and what they weigh.

use super::tree::{Author, Gist, Node};
use super::{Context, Span, message_bytes, resident_messages};
use crate::provider::Provider;
use genai::chat::ChatMessage;

/// What a fold would do to a request.
pub(crate) struct Outlook {
    pub(crate) now: usize,
    pub(crate) folded: usize,
    /// The largest run of turns still whole after it, and its weight; the turn
    /// being written is in none.
    pub(crate) largest: Option<(Span, usize)>,
}

impl Context {
    /// What `provider` is sent: when the agent began, then the shown nodes in
    /// order, each gist as its one message and every turn as it lies, less the
    /// thoughts the model does not take back. The record keeps those.
    ///
    /// A turn interrupted short of a reply renders whole too — it is the work
    /// the model did, and the next prompt following its last tool results is
    /// the interruption's own mark. Nothing is synthesised in its
    /// place: quiesce answers outstanding calls before the next request.
    pub(crate) fn rendered_for(&self, provider: &Provider) -> Vec<ChatMessage> {
        let folded = self.tree.folded();
        let shown = self.tree.shown().flat_map(|node| match node {
            Node::Turn(turn) => {
                let mut messages = resident_messages(turn.records());
                for message in &mut messages {
                    provider.screen(message, turn.thinker(), turn.id <= folded);
                }
                messages
            }
            Node::Gist(span, gist) => vec![self.gist_message(span, gist)],
        });
        self.began.iter().cloned().chain(shown).collect()
    }

    /// The same, with every thought.
    #[cfg(test)]
    pub(crate) fn rendered(&self) -> Vec<ChatMessage> {
        let shown = self.tree.shown().flat_map(|node| match node {
            Node::Turn(turn) => resident_messages(turn.records()),
            Node::Gist(span, gist) => vec![self.gist_message(span, gist)],
        });
        self.began.iter().cloned().chain(shown).collect()
    }

    /// Whether a turn whose thoughts `provider` would be sent was thought under
    /// tools other than `tools`, so that it would refuse them.
    pub(crate) fn thought_under_other_tools(&self, provider: &Provider, tools: &str) -> bool {
        // Every turn since the last fold is shown.
        self.tree
            .turns()
            .filter(|turn| turn.id > self.tree.folded())
            .filter_map(super::Turn::thinker)
            .any(|thinker| provider.binds_other_tools(thinker, tools))
    }

    /// Approximate context size in serialised bytes, without thoughts — the
    /// fallback fold trigger when the model's context window is unknown.
    /// Leaves out the brackets the wire adds.
    pub(crate) fn history_bytes(&self) -> usize {
        self.tree
            .shown()
            .map(|node| self.sent_bytes(node))
            .fold(message_bytes(self.began.as_slice()), usize::saturating_add)
    }

    /// The bytes a request carrying `messages` renders.
    pub(crate) fn request_bytes(&self, messages: &[ChatMessage]) -> usize {
        self.system.len() + message_bytes(messages)
    }

    /// What `provider` is sent now and what it would be after a fold.
    pub(crate) fn outlook(&self, provider: &Provider) -> Outlook {
        let mut folded = self.clone();
        folded.tree.fold(folded.last);
        let writing = self.unclosed_turn();
        let whole = |node: &Node<'_>| matches!(node, Node::Turn(turn) if Some(turn.id) != writing);
        let shown: Vec<_> = folded.tree.shown().collect();
        let largest = shown
            .split(|node| !whole(node))
            .filter_map(|run| {
                let span = run.first()?.span().hull(run.last()?.span());
                Some((span, run.iter().map(Node::bytes).sum()))
            })
            .max_by_key(|&(_, bytes)| bytes);
        Outlook {
            now: self.request_bytes(&self.rendered_for(provider)),
            folded: folded.request_bytes(&folded.rendered_for(provider)),
            largest,
        }
    }

    /// Records still owned by the context, for the host's resource probe: a
    /// fold drops what a gist covers, so this is not [`Self::log_len`].
    pub(crate) fn event_count(&self) -> usize {
        self.tree
            .shown()
            .map(|node| match node {
                Node::Turn(turn) => turn.records().len(),
                Node::Gist(..) => 1,
            })
            .sum()
    }

    /// A node's weight as sent: a turn's own sum, or its gist's message.
    pub(super) fn sent_bytes(&self, node: Node<'_>) -> usize {
        match node {
            Node::Turn(turn) => turn.bytes,
            Node::Gist(span, gist) => message_bytes(&[self.gist_message(span, gist)]),
        }
    }

    /// A shown gist's one message, in the user's voice since it quotes the
    /// model, and bracketed. The text is `Debug`-quoted, so it cannot add a
    /// line.
    fn gist_message(&self, span: Span, gist: &Gist) -> ChatMessage {
        let words = gist
            .showing(self.tree.folded())
            .expect("a shown gist has words");
        let whose = match words.by {
            Author::Agent => "in your own words",
            Author::Copied => "in lines copied by exarch, without your words",
        };
        ChatMessage::user(format!(
            "[EXARCH // {}, {whose}; a record, not a request. Opens into {}: {:?}]",
            span.capitalised(),
            self.tree.shown_width(span),
            words.text
        ))
    }
}
