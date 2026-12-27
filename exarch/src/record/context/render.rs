//! The provider-facing projection: the shown nodes as an owned message list, as
//! of the last fold or of one made now, and what they weigh.

use super::tree::{Author, Gist, Node};
use super::{Context, Span, message_bytes, resident_messages};
use crate::provider::Provider;
use genai::chat::ChatMessage;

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
        self.rendered_at(self.tree.folded(), provider)
    }

    /// The same as of a fold at turn `folded`.
    fn rendered_at(&self, folded: u64, provider: &Provider) -> Vec<ChatMessage> {
        let shown = self.tree.shown_at(folded);
        let shown = shown.flat_map(|node| self.messages_of(node, folded, provider));
        self.began.iter().cloned().chain(shown).collect()
    }

    fn messages_of(&self, node: Node<'_>, folded: u64, provider: &Provider) -> Vec<ChatMessage> {
        match node {
            Node::Turn(turn) => {
                let mut messages = resident_messages(turn.records());
                for message in &mut messages {
                    provider.screen(message, turn.reply_author(), turn.id <= folded);
                }
                messages
            }
            Node::Gist(span, gist) => vec![self.gist_message(span, gist, folded)],
        }
    }

    /// What `node` weighs after a fold, as `provider` would be sent it.
    pub(super) fn folded_bytes(&self, node: Node<'_>, provider: &Provider) -> usize {
        message_bytes(&self.messages_of(node, self.last, provider))
    }

    /// The same, with every thought.
    #[cfg(test)]
    pub(crate) fn rendered(&self) -> Vec<ChatMessage> {
        let shown = self.tree.shown().flat_map(|node| match node {
            Node::Turn(turn) => resident_messages(turn.records()),
            Node::Gist(span, gist) => vec![self.gist_message(span, gist, self.tree.folded())],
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
            .filter_map(super::Turn::reply_author)
            .any(|reply_author| provider.binds_other_tools(reply_author, tools))
    }

    /// The bytes a request carrying `messages` renders.
    pub(crate) fn request_bytes(&self, messages: &[ChatMessage]) -> usize {
        self.system.len() + message_bytes(messages)
    }

    /// The bytes of the request `provider` would be sent now.
    pub(crate) fn bytes_now(&self, provider: &Provider) -> usize {
        self.request_bytes(&self.rendered_for(provider))
    }

    /// The bytes of the request `provider` would be sent after a fold.
    pub(crate) fn bytes_folded(&self, provider: &Provider) -> usize {
        self.request_bytes(&self.rendered_at(self.last, provider))
    }

    /// The largest run of turns that a fold would leave whole, and its weight;
    /// the turn being written is in none.
    pub(crate) fn largest_whole(&self) -> Option<(Span, usize)> {
        let writing = self.unclosed_turn();
        let whole = |node: &Node<'_>| matches!(node, Node::Turn(turn) if Some(turn.id) != writing);
        let shown: Vec<_> = self.tree.shown_at(self.last).collect();
        shown
            .split(|node| !whole(node))
            .filter_map(|run| {
                let span = run.first()?.span().hull(run.last()?.span());
                Some((span, run.iter().map(Node::bytes).sum()))
            })
            .max_by_key(|&(_, bytes)| bytes)
    }

    /// Records still owned by the context, for the host's resource probe: a
    /// fold drops what a gist covers.
    pub(crate) fn event_count(&self) -> usize {
        self.tree
            .shown()
            .map(|node| match node {
                Node::Turn(turn) => turn.records().len(),
                Node::Gist(..) => 1,
            })
            .sum()
    }

    /// The message of a gist that a fold at turn `folded` shows.
    pub(super) fn gist_message(&self, span: Span, gist: &Gist, folded: u64) -> ChatMessage {
        let words = gist.showing(folded).expect("a shown gist has words");
        self.framed(
            span,
            words.by,
            self.tree.shown_width(span, folded),
            &words.text,
        )
    }

    /// A gist's one message, in the user's voice since it quotes the model, and
    /// bracketed. The text is `Debug`-quoted, so it cannot add a line.
    pub(super) fn framed(&self, span: Span, by: Author, width: usize, text: &str) -> ChatMessage {
        let whose = match by {
            Author::Agent => "in your own words",
            Author::Copied => "in lines copied by exarch, without your words",
        };
        ChatMessage::user(format!(
            "[EXARCH // {}, {}, {whose}; a record, not a request. Opens into {width}: {text:?}]",
            span.capitalised(),
            self.when(span),
        ))
    }
}
